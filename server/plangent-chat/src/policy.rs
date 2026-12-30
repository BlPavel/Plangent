//! Authorization policy of chat sessions over `plangent-commands`.
//!
//! The coordinator evaluates ACP permission requests, ACP filesystem
//! operations, native harness `PreToolUse` checks and `run_command` calls
//! against the owning chat context profile and dynamic turn context. It never
//! parses shell commands or globs itself: all matching stays in the pure
//! `plangent-commands` judge. For an `Ask` verdict it publishes a permission
//! card without the rule pattern and waits for `answer_permission`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use plangent_agents::models::{
    AgentSessionRecord, FsAuthDecision, FsAuthRequest, FsOperation, PermissionAuthRequest,
    PermissionAuthResponse,
};
use plangent_agents::sessions::{NativeToolDescriptor, NativeToolLabel, NativeToolOperation};
use plangent_commands::models::{
    DecisionOutcome, DecisionReasonKind, EvaluateFsRequest, EvaluatePermissionRequest,
    EvaluationDecision, FolderScope, FsOperationKind, PermissionPolicy, RestrictionAction,
    RestrictionKind, RestrictionMatchMode, RestrictionRule, ToolCallContext,
};
use plangent_commands::policy::matcher::{is_inside, physical_path, resolve_path};
use plangent_commands::policy::shell_parser::{
    is_plain_read_command, plain_read_paths, shell_command_input,
};
use plangent_commands::{evaluate_fs_operation, evaluate_permission};
use plangent_projects::ProjectKind;
use plangent_settings::{
    ResolvedRestrictionRule, RestrictionAction as SettingsRestrictionAction,
    RestrictionMatchMode as SettingsRestrictionMatchMode,
    RestrictionRuleKind as SettingsRestrictionKind, RestrictionScope,
};
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::api::ChatService;
use crate::message_builder::{command_redirect_reason, git_tool_guidance};
use crate::models::{
    DynamicTurnContext, FileAccessMode, PendingPermission, PolicyMode, RestrictionRuleSummary,
};
use crate::recovery::{failure_for_decision, DecisionFailureInput, ToolFailure, ToolFailureKind};
use crate::turn_state::PermissionResolution as StatePermissionResolution;

const RENDERED_POLICY_READ_ONLY: &str = "read-only";
const RENDERED_POLICY_ASK: &str = "ask";
const RENDERED_POLICY_ALLOW_EDITS: &str = "allow-edits";
const RENDERED_POLICY_ALLOW_ALL: &str = "allow-all";

/// Human-readable denial reason after the developer rejected an `ask` rule in
/// the current turn.
pub(crate) fn restriction_rejected_reason(title: &str) -> String {
    format!(
        "Operation denied by restriction rule «{title}». The developer did not allow this operation for the current turn; do not retry it or try to access the same resource through another tool."
    )
}

/// Parses a stored permission policy string.
pub(crate) fn parse_policy(value: &str) -> Option<PermissionPolicy> {
    match value.trim().to_ascii_lowercase().as_str() {
        "read-only" | "read_only" | "readonly" => Some(PermissionPolicy::ReadOnly),
        "ask" => Some(PermissionPolicy::Ask),
        "allow-edits" | "allow_edits" => Some(PermissionPolicy::AllowEdits),
        "allow-all" | "allow_all" => Some(PermissionPolicy::AllowAll),
        _ => None,
    }
}

/// Stable string representation of a permission policy.
pub(crate) fn policy_string(policy: PermissionPolicy) -> &'static str {
    match policy {
        PermissionPolicy::ReadOnly => RENDERED_POLICY_READ_ONLY,
        PermissionPolicy::Ask => RENDERED_POLICY_ASK,
        PermissionPolicy::AllowEdits => RENDERED_POLICY_ALLOW_EDITS,
        PermissionPolicy::AllowAll => RENDERED_POLICY_ALLOW_ALL,
    }
}

/// Effective permission policy: a fixed read-only profile always wins over the
/// stored session policy; configurable profiles fall back to their default.
pub(crate) fn effective_policy(
    session: &AgentSessionRecord,
    profile: &crate::models::ChatProfile,
) -> PermissionPolicy {
    match &profile.policy_mode {
        PolicyMode::FixedReadOnly => PermissionPolicy::ReadOnly,
        PolicyMode::Configurable { default_policy } => {
            parse_policy(&session.policy).unwrap_or(*default_policy)
        }
    }
}

fn allow_policy() -> EvaluationDecision {
    EvaluationDecision {
        outcome: DecisionOutcome::Allow,
        reason_kind: DecisionReasonKind::Policy,
        matched_rule: None,
    }
}

fn deny_policy() -> EvaluationDecision {
    EvaluationDecision {
        outcome: DecisionOutcome::Deny,
        reason_kind: DecisionReasonKind::Policy,
        matched_rule: None,
    }
}

fn deny_outside() -> EvaluationDecision {
    EvaluationDecision {
        outcome: DecisionOutcome::Deny,
        reason_kind: DecisionReasonKind::OutsideScope,
        matched_rule: None,
    }
}

fn rule_summary(rule: &plangent_commands::MatchedRuleInfo) -> RestrictionRuleSummary {
    RestrictionRuleSummary {
        id: rule.id.clone(),
        title: rule.title.clone(),
        kind: rule.kind,
        action: rule.action,
    }
}

fn decision_rank(decision: &EvaluationDecision) -> (u8, u8) {
    let outcome = match decision.outcome {
        DecisionOutcome::Allow => 1,
        DecisionOutcome::Ask => 2,
        DecisionOutcome::Deny => 3,
    };
    let reason = match decision.reason_kind {
        DecisionReasonKind::RestrictionRule => 3,
        DecisionReasonKind::OutsideScope => 2,
        _ => 1,
    };
    (outcome, reason)
}

fn combine_decisions(decisions: Vec<EvaluationDecision>) -> EvaluationDecision {
    decisions
        .into_iter()
        .max_by_key(decision_rank)
        .unwrap_or_else(allow_policy)
}

fn convert_rule(entry: &ResolvedRestrictionRule) -> RestrictionRule {
    let rule = &entry.rule;
    RestrictionRule {
        id: rule.id.clone(),
        kind: match rule.kind {
            SettingsRestrictionKind::Command => RestrictionKind::Command,
            SettingsRestrictionKind::ReadFile => RestrictionKind::ReadFile,
            SettingsRestrictionKind::WriteFile => RestrictionKind::WriteFile,
        },
        pattern: rule.pattern.clone(),
        match_mode: match rule.match_mode {
            SettingsRestrictionMatchMode::Glob => RestrictionMatchMode::Glob,
            SettingsRestrictionMatchMode::Substring => RestrictionMatchMode::Substring,
            SettingsRestrictionMatchMode::Regex => RestrictionMatchMode::Regex,
        },
        action: match rule.action {
            SettingsRestrictionAction::Ask => RestrictionAction::Ask,
            SettingsRestrictionAction::Deny => RestrictionAction::Deny,
        },
        title: rule.title.clone(),
    }
}

/// Active effective restriction rules of one project mapped to the pure judge
/// contract.
pub(crate) fn effective_rules_for_project(
    service: &ChatService,
    project_id: &str,
) -> crate::models::ChatResult<Vec<RestrictionRule>> {
    let resolved = service
        .inner
        .settings
        .effective_restriction_rules(project_id)?;
    Ok(resolved.iter().map(convert_rule).collect())
}

fn project_rules_enabled(
    service: &ChatService,
    scope: RestrictionScope,
    target_id: Option<&str>,
) -> crate::models::ChatResult<Vec<ResolvedRestrictionRule>> {
    let resolved = service
        .inner
        .settings
        .list_restriction_rules(scope, target_id)?;
    Ok(resolved
        .into_iter()
        .filter(|entry| entry.rule.enabled)
        .collect())
}

/// Effective restriction rules for a session and optional concrete targets.
/// Group sessions resolve member projects that own the targets and fall back
/// to inherited global/group rules for paths outside member projects.
pub(crate) fn rules_for_session_targets(
    service: &ChatService,
    session: &AgentSessionRecord,
    targets: Option<&[PathBuf]>,
) -> crate::models::ChatResult<Vec<RestrictionRule>> {
    let Some(project_id) = session.project_id.as_deref() else {
        return Ok(Vec::new());
    };
    let Some(project) = service.inner.projects.get_project(project_id)? else {
        return Ok(Vec::new());
    };
    if project.kind != ProjectKind::Group {
        return effective_rules_for_project(service, project_id);
    }
    let mut rules = Vec::new();
    let mut seen = HashSet::new();
    let owners: Vec<_> = if let Some(targets) = targets.filter(|targets| !targets.is_empty()) {
        service
            .inner
            .projects
            .group_members(project_id)?
            .into_iter()
            .filter(|member| {
                member.kind == ProjectKind::Project
                    && targets
                        .iter()
                        .any(|target| path_owned_by(&member.repo_path, target))
            })
            .collect()
    } else {
        Vec::new()
    };
    if owners.is_empty() {
        let rules_global = project_rules_enabled(service, RestrictionScope::Global, None)?;
        let rules_group =
            project_rules_enabled(service, RestrictionScope::Group, Some(project_id))?;
        for entry in rules_global.into_iter().chain(rules_group) {
            let id = entry.rule.id.clone();
            if seen.insert(id) {
                rules.push(convert_rule(&entry));
            }
        }
    } else {
        for owner in owners {
            for rule in effective_rules_for_project(service, &owner.id)? {
                if seen.insert(rule.id.clone()) {
                    rules.push(rule);
                }
            }
        }
    }
    Ok(rules)
}

/// Whether a path lies inside a root lexically or after resolving links.
pub(crate) fn path_owned_by(root: &str, target: &Path) -> bool {
    if root.trim().is_empty() {
        return false;
    }
    let root_path = Path::new(root);
    is_inside(root_path, target) || is_inside(&physical_path(root_path), &physical_path(target))
}

/// Deny-file globs forwarded to the adapter for the session.
pub(crate) fn deny_file_globs(
    service: &ChatService,
    session: &AgentSessionRecord,
) -> crate::models::ChatResult<Vec<String>> {
    let rules = if session.project_id.is_some() {
        rules_for_session_targets(service, session, None)?
    } else {
        project_rules_enabled(service, RestrictionScope::Global, None)?
            .iter()
            .map(convert_rule)
            .collect()
    };
    let mut globs = Vec::new();
    for rule in rules {
        if rule.action == RestrictionAction::Deny
            && matches!(
                rule.kind,
                RestrictionKind::ReadFile | RestrictionKind::WriteFile
            )
            && !globs.contains(&rule.pattern)
        {
            globs.push(rule.pattern);
        }
    }
    Ok(globs)
}

fn build_workspace_scope(dynamic: &DynamicTurnContext) -> FolderScope {
    if let Some(scope) = &dynamic.folder_scope_override {
        return scope.clone();
    }
    FolderScope {
        root: Some(dynamic.cwd.to_string_lossy().into_owned()),
        writable: dynamic
            .writable_roots
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
        read_only: dynamic
            .extra_read_only_roots
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
        restrict_writes: false,
        restrict_reads: false,
    }
}

fn physicalize_scope(scope: &FolderScope) -> FolderScope {
    let physical_string = |value: &String| {
        physical_path(Path::new(value))
            .to_string_lossy()
            .into_owned()
    };
    FolderScope {
        root: scope
            .root
            .as_ref()
            .filter(|value| !value.trim().is_empty())
            .map(&physical_string),
        writable: scope
            .writable
            .iter()
            .filter(|value| !value.trim().is_empty())
            .map(physical_string)
            .collect(),
        read_only: scope
            .read_only
            .iter()
            .filter(|value| !value.trim().is_empty())
            .map(physical_string)
            .collect(),
        restrict_writes: scope.restrict_writes,
        restrict_reads: scope.restrict_reads,
    }
}

fn tool_call_context_from_value(tool_call: &Value) -> ToolCallContext {
    let kind = tool_call
        .get("kind")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let title = tool_call
        .get("title")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let raw_input = tool_call.get("rawInput").cloned().unwrap_or(Value::Null);
    let mut locations = Vec::new();
    if let Some(items) = tool_call.get("locations").and_then(Value::as_array) {
        for item in items {
            let path = item
                .as_str()
                .or_else(|| item.get("path").and_then(Value::as_str));
            if let Some(path) = path.map(str::trim).filter(|path| !path.is_empty()) {
                locations.push(path.to_string());
            }
        }
    }
    let mut diff_paths = Vec::new();
    if let Some(items) = tool_call.get("content").and_then(Value::as_array) {
        for item in items {
            if item.get("type").and_then(Value::as_str) == Some("diff") {
                if let Some(path) = item
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|path| !path.is_empty())
                {
                    diff_paths.push(path.to_string());
                }
            }
        }
    }
    if let Some(items) = tool_call.get("diffPaths").and_then(Value::as_array) {
        for item in items {
            if let Some(path) = item.as_str().map(str::trim).filter(|path| !path.is_empty()) {
                if !diff_paths.iter().any(|existing| existing == path) {
                    diff_paths.push(path.to_string());
                }
            }
        }
    }
    ToolCallContext {
        kind,
        title,
        raw_input,
        locations,
        diff_paths,
    }
}

fn raw_input_working_dir(raw_input: &Value, root: Option<&Path>) -> Option<String> {
    let object = raw_input.as_object()?;
    for key in [
        "workdir",
        "WorkingDir",
        "working_directory",
        "working_dir",
        "workingDirectory",
        "WorkingDirectory",
        "cwd",
        "Cwd",
        "directory",
        "Directory",
    ] {
        let Some(value) = object.get(key).and_then(Value::as_str) else {
            continue;
        };
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        if Path::new(trimmed).is_absolute() || root.is_none() {
            return Some(trimmed.to_string());
        }
        if let Some(root) = root {
            return Some(resolve_path(root, trimmed).to_string_lossy().into_owned());
        }
    }
    None
}

fn is_replacement_key(key: &str) -> bool {
    matches!(
        key,
        "replacement"
            | "replacement_content"
            | "replacementcontent"
            | "new_string"
            | "newstring"
            | "new_text"
            | "newtext"
            | "new_content"
            | "newcontent"
    )
}

fn is_path_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("path")
        || matches!(
            lower.as_str(),
            "file" | "files" | "dir" | "directory" | "target" | "folder" | "location" | "locations"
        )
}

fn is_skipped_path_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    is_replacement_key(&lower)
        || matches!(
            lower.as_str(),
            "command"
                | "commandline"
                | "cmd"
                | "content"
                | "contents"
                | "text"
                | "oldtext"
                | "old_string"
                | "oldstring"
                | "old_text"
                | "old_content"
                | "oldcontent"
                | "target_content"
                | "targetcontent"
                | "patch"
                | "diff"
                | "pattern"
                | "query"
                | "prompt"
                | "description"
                | "instruction"
                | "explanation"
                | "message"
                | "title"
                | "summary"
                | "value"
                | "body"
                | "code"
                | "glob"
                | "include"
                | "exclude"
                | "filter"
                | "regex"
                | "regexp"
        )
}

fn collect_raw_input_paths(
    value: &Value,
    key: Option<&str>,
    has_replacement_sibling: bool,
    output: &mut Vec<String>,
) {
    match value {
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed.contains(['\n', '\r']) {
                return;
            }
            let key_text = key.unwrap_or("");
            let key_lower = key_text.to_ascii_lowercase();
            if key_lower == "target" && has_replacement_sibling {
                return;
            }
            if is_skipped_path_key(&key_lower) {
                return;
            }
            if key.is_some()
                && (is_path_key(key_text)
                    || (!trimmed.chars().any(char::is_whitespace)
                        && (trimmed.contains('/')
                            || trimmed.contains('\\')
                            || trimmed.contains('.'))))
            {
                output.push(trimmed.to_string());
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_raw_input_paths(item, key, false, output);
            }
        }
        Value::Object(map) => {
            let object_has_replacement = map
                .keys()
                .any(|entry| is_replacement_key(&entry.to_ascii_lowercase()));
            for (entry_key, entry_value) in map {
                collect_raw_input_paths(
                    entry_value,
                    Some(entry_key),
                    object_has_replacement,
                    output,
                );
            }
        }
        _ => {}
    }
}

fn raw_input_path_strings(raw_input: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    collect_raw_input_paths(raw_input, None, false, &mut paths);
    paths
}

fn absolutize_raw_input(
    value: &Value,
    key: Option<&str>,
    has_replacement_sibling: bool,
    base: &Path,
) -> Value {
    match value {
        Value::String(text) => {
            let trimmed = text.trim();
            let key_text = key.unwrap_or("");
            let key_lower = key_text.to_ascii_lowercase();
            let is_candidate = key.is_some()
                && !trimmed.is_empty()
                && !trimmed.contains(['\n', '\r'])
                && !(key_lower == "target" && has_replacement_sibling)
                && !is_skipped_path_key(&key_lower)
                && (is_path_key(key_text)
                    || (!trimmed.chars().any(char::is_whitespace)
                        && (trimmed.contains('/')
                            || trimmed.contains('\\')
                            || trimmed.contains('.'))));
            if is_candidate {
                Value::String(resolve_path(base, trimmed).to_string_lossy().into_owned())
            } else {
                value.clone()
            }
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| absolutize_raw_input(item, key, false, base))
                .collect(),
        ),
        Value::Object(map) => {
            let object_has_replacement = map
                .keys()
                .any(|entry| is_replacement_key(&entry.to_ascii_lowercase()));
            let mut result = Map::new();
            for (entry_key, entry_value) in map {
                let transformed = absolutize_raw_input(
                    entry_value,
                    Some(entry_key),
                    object_has_replacement,
                    base,
                );
                result.insert(entry_key.clone(), transformed);
            }
            Value::Object(result)
        }
        other => other.clone(),
    }
}

fn absolutize_tool_call(tool_call: &ToolCallContext, base: &Path) -> ToolCallContext {
    let resolve_string = |value: &str| {
        resolve_path(base, value.trim())
            .to_string_lossy()
            .into_owned()
    };
    ToolCallContext {
        kind: tool_call.kind.clone(),
        title: tool_call.title.clone(),
        raw_input: absolutize_raw_input(&tool_call.raw_input, None, false, base),
        locations: tool_call
            .locations
            .iter()
            .filter(|value| !value.trim().is_empty())
            .map(|value| resolve_string(value))
            .collect(),
        diff_paths: tool_call
            .diff_paths
            .iter()
            .filter(|value| !value.trim().is_empty())
            .map(|value| resolve_string(value))
            .collect(),
    }
}

fn tool_call_paths(tool_call: &ToolCallContext, base: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut add = |raw: &str| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let resolved = resolve_path(base, trimmed);
        if !paths.contains(&resolved) {
            paths.push(resolved);
        }
    };
    for value in tool_call
        .locations
        .iter()
        .chain(tool_call.diff_paths.iter())
    {
        add(value);
    }
    for value in raw_input_path_strings(&tool_call.raw_input) {
        add(&value);
    }
    paths
}

fn is_application_tool_named(service: &ChatService, tool_name: &str, tool_call: &Value) -> bool {
    let recognizer = service
        .inner
        .recognizer
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    recognizer.is_some_and(|recognizer| recognizer.is_application_tool(tool_name, tool_call))
}

fn tool_call_title(tool_call: &Value) -> &str {
    tool_call.get("title").and_then(Value::as_str).unwrap_or("")
}

fn evaluate_all_projects_permission(
    service: &ChatService,
    _session: &AgentSessionRecord,
    profile: &crate::models::ChatProfile,
    tool_call_value: &Value,
    dynamic: &DynamicTurnContext,
    base_cwd: Option<&Path>,
    is_application: bool,
) -> crate::models::ChatResult<EvaluationDecision> {
    if is_application {
        return Ok(allow_policy());
    }
    let base = base_cwd.unwrap_or(&dynamic.cwd);
    let context = absolutize_tool_call(&tool_call_context_from_value(tool_call_value), base);
    let kind = context.kind.as_deref().unwrap_or("other");
    let is_write = matches!(kind, "edit" | "delete" | "move") || !context.diff_paths.is_empty();
    if is_write {
        return Ok(deny_policy());
    }
    if kind == "think" {
        return Ok(allow_policy());
    }
    if kind == "execute" || (kind == "other" && shell_command_input(&context.raw_input).is_some()) {
        let Some(command) = shell_command_input(&context.raw_input) else {
            return Ok(deny_policy());
        };
        if !is_plain_read_command(&command) {
            return Ok(deny_policy());
        }
        let projects = service
            .inner
            .projects
            .list_projects(Some(ProjectKind::Project))?;
        let mut raw_paths = plain_read_paths(&command);
        if raw_paths.is_empty() {
            raw_paths.push(base.to_string_lossy().into_owned());
        }
        let paths: Vec<PathBuf> = raw_paths
            .iter()
            .map(|raw| resolve_path(base, raw))
            .collect();
        let mut decisions = Vec::new();
        for path in &paths {
            let owners: Vec<_> = projects
                .iter()
                .filter(|project| path_owned_by(&project.repo_path, path))
                .collect();
            if owners.is_empty() {
                decisions.push(deny_outside());
                continue;
            }
            for owner in owners {
                let rules = effective_rules_for_project(service, &owner.id)?;
                let other_roots: Vec<String> = projects
                    .iter()
                    .filter(|project| {
                        project.id != owner.id && !project.repo_path.trim().is_empty()
                    })
                    .map(|project| {
                        physical_path(Path::new(&project.repo_path))
                            .to_string_lossy()
                            .into_owned()
                    })
                    .collect();
                let scope = FolderScope {
                    root: Some(
                        physical_path(Path::new(&owner.repo_path))
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    writable: Vec::new(),
                    read_only: other_roots,
                    restrict_writes: true,
                    restrict_reads: true,
                };
                let request = EvaluatePermissionRequest {
                    policy: PermissionPolicy::ReadOnly,
                    tool_call: context.clone(),
                    scope: Some(scope),
                    role: None,
                    redirect_commands: false,
                    is_application_tool: false,
                    rules,
                    cwd: Some(base.to_string_lossy().into_owned()),
                    write_scope: Some(profile.write_scope),
                };
                decisions.push(evaluate_permission(&request)?);
            }
        }
        return Ok(combine_decisions(decisions));
    }
    if matches!(kind, "read" | "search") {
        let projects = service
            .inner
            .projects
            .list_projects(Some(ProjectKind::Project))?;
        let mut paths = tool_call_paths(&context, base);
        if paths.is_empty() {
            paths.push(base.to_path_buf());
        }
        let mut decisions = Vec::new();
        for path in &paths {
            let owners: Vec<_> = projects
                .iter()
                .filter(|project| path_owned_by(&project.repo_path, path))
                .collect();
            if owners.is_empty() {
                decisions.push(deny_outside());
                continue;
            }
            for owner in owners {
                let rules = effective_rules_for_project(service, &owner.id)?;
                let path_text = path.to_string_lossy().into_owned();
                let synthetic = ToolCallContext {
                    kind: Some(kind.to_string()),
                    title: context.title.clone(),
                    raw_input: if kind == "search" {
                        json!({"path": path_text})
                    } else {
                        json!({"file_path": path_text})
                    },
                    locations: vec![path_text.clone()],
                    diff_paths: Vec::new(),
                };
                let scope = FolderScope {
                    root: Some(
                        physical_path(Path::new(&owner.repo_path))
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    writable: Vec::new(),
                    read_only: Vec::new(),
                    restrict_writes: true,
                    restrict_reads: true,
                };
                let request = EvaluatePermissionRequest {
                    policy: PermissionPolicy::ReadOnly,
                    tool_call: synthetic,
                    scope: Some(scope),
                    role: None,
                    redirect_commands: false,
                    is_application_tool: false,
                    rules,
                    cwd: None,
                    write_scope: Some(profile.write_scope),
                };
                decisions.push(evaluate_permission(&request)?);
            }
        }
        return Ok(combine_decisions(decisions));
    }
    Ok(deny_policy())
}

fn evaluate_permission_for_session(
    service: &ChatService,
    session: &AgentSessionRecord,
    profile: &crate::models::ChatProfile,
    tool_call_value: &Value,
    dynamic: &DynamicTurnContext,
    base_cwd: Option<&Path>,
    redirect_override: Option<bool>,
) -> crate::models::ChatResult<EvaluationDecision> {
    let tool_name = tool_call_title(tool_call_value);
    let is_application = is_application_tool_named(service, tool_name, tool_call_value);
    match profile.file_access {
        FileAccessMode::None => {
            if is_application {
                Ok(allow_policy())
            } else {
                Ok(deny_policy())
            }
        }
        FileAccessMode::AllProjectsReadOnly => evaluate_all_projects_permission(
            service,
            session,
            profile,
            tool_call_value,
            dynamic,
            base_cwd,
            is_application,
        ),
        FileAccessMode::Workspace => {
            let policy = effective_policy(session, profile);
            let read_only = matches!(profile.policy_mode, PolicyMode::FixedReadOnly)
                || policy == PermissionPolicy::ReadOnly;
            let context = tool_call_context_from_value(tool_call_value);
            let scope = build_workspace_scope(dynamic);
            let scope_root = scope.root.as_deref().map(Path::new);
            let tool_cwd = raw_input_working_dir(&context.raw_input, scope_root)
                .or_else(|| base_cwd.map(|path| path.to_string_lossy().into_owned()));
            let path_base = tool_cwd
                .as_deref()
                .map(Path::new)
                .or(scope_root)
                .unwrap_or(&dynamic.cwd);
            let mut targets = tool_call_paths(&context, path_base);
            let base_target = resolve_path(path_base, ".");
            if !targets.contains(&base_target) {
                targets.push(base_target);
            }
            let rules = rules_for_session_targets(
                service,
                session,
                if targets.is_empty() {
                    None
                } else {
                    Some(&targets)
                },
            )?;
            let redirect = redirect_override.unwrap_or(
                !read_only && profile.allow_shell_commands && profile.has_run_command_tool,
            );
            let request = EvaluatePermissionRequest {
                policy,
                tool_call: context,
                scope: Some(scope),
                role: None,
                redirect_commands: redirect,
                is_application_tool: is_application,
                rules,
                cwd: tool_cwd,
                write_scope: Some(profile.write_scope),
            };
            Ok(evaluate_permission(&request)?)
        }
    }
}

fn evaluate_all_projects_fs(
    service: &ChatService,
    profile: &crate::models::ChatProfile,
    request: &FsAuthRequest,
) -> crate::models::ChatResult<EvaluationDecision> {
    if request.operation == FsOperation::Write {
        return Ok(deny_policy());
    }
    let target = physical_path(&request.path);
    let projects = service
        .inner
        .projects
        .list_projects(Some(ProjectKind::Project))?;
    let owners: Vec<_> = projects
        .iter()
        .filter(|project| path_owned_by(&project.repo_path, &target))
        .collect();
    if owners.is_empty() {
        return Ok(deny_outside());
    }
    let mut decisions = Vec::new();
    for owner in owners {
        let rules = effective_rules_for_project(service, &owner.id)?;
        let scope = FolderScope {
            root: Some(
                physical_path(Path::new(&owner.repo_path))
                    .to_string_lossy()
                    .into_owned(),
            ),
            writable: Vec::new(),
            read_only: Vec::new(),
            restrict_writes: true,
            restrict_reads: true,
        };
        let eval = EvaluateFsRequest {
            policy: PermissionPolicy::ReadOnly,
            operation: FsOperationKind::Read,
            path: target.to_string_lossy().into_owned(),
            scope: Some(scope),
            role: None,
            rules,
            write_scope: Some(profile.write_scope),
        };
        decisions.push(evaluate_fs_operation(&eval)?);
    }
    Ok(combine_decisions(decisions))
}

fn evaluate_fs_for_session(
    service: &ChatService,
    session: &AgentSessionRecord,
    profile: &crate::models::ChatProfile,
    request: &FsAuthRequest,
    dynamic: &DynamicTurnContext,
) -> crate::models::ChatResult<EvaluationDecision> {
    match profile.file_access {
        FileAccessMode::None => Ok(deny_policy()),
        FileAccessMode::AllProjectsReadOnly => evaluate_all_projects_fs(service, profile, request),
        FileAccessMode::Workspace => {
            let policy = effective_policy(session, profile);
            let target = physical_path(&request.path);
            let scope = physicalize_scope(&build_workspace_scope(dynamic));
            let rules =
                rules_for_session_targets(service, session, Some(std::slice::from_ref(&target)))?;
            let operation = match request.operation {
                FsOperation::Read => FsOperationKind::Read,
                FsOperation::Write => FsOperationKind::Write,
            };
            let eval = EvaluateFsRequest {
                policy,
                operation,
                path: target.to_string_lossy().into_owned(),
                scope: Some(scope),
                role: None,
                rules,
                write_scope: Some(profile.write_scope),
            };
            Ok(evaluate_fs_operation(&eval)?)
        }
    }
}

fn permission_denial_reason(
    profile: &crate::models::ChatProfile,
    policy: PermissionPolicy,
    decision: &EvaluationDecision,
    tool_kind: Option<&str>,
    rejected_title: Option<&str>,
) -> Option<String> {
    if let Some(title) = rejected_title {
        return Some(restriction_rejected_reason(title));
    }
    let read_only = matches!(profile.policy_mode, PolicyMode::FixedReadOnly)
        || policy == PermissionPolicy::ReadOnly;
    match decision.reason_kind {
        DecisionReasonKind::RestrictionRule => decision
            .matched_rule
            .as_ref()
            .map(|rule| format!("Operation denied by restriction rule «{}»", rule.title)),
        DecisionReasonKind::GitWriteRefused => Some(format!(
            "Shell Git command refused. {}",
            git_tool_guidance(profile)
        )),
        DecisionReasonKind::ShellFileWriteRefused => Some(
            "Shell file write refused by the session file policy. Check the absolute path and writable folders."
                .to_string(),
        ),
        DecisionReasonKind::ShellRoutingRedirect => Some(command_redirect_reason()),
        DecisionReasonKind::OutsideScope => Some(
            "Operation refused: target path is protected or outside the writable session folders."
                .to_string(),
        ),
        DecisionReasonKind::Policy => {
            if matches!(profile.file_access, FileAccessMode::None) {
                Some("Filesystem access is disabled for this chat.".to_string())
            } else if read_only && matches!(tool_kind, Some("execute" | "other")) {
                Some(
                    "Shell command refused by read-only session policy. Use native file tools, a single plain file read/listing/search command, or a single read-only Git command."
                        .to_string(),
                )
            } else if read_only && matches!(tool_kind, Some("edit" | "delete" | "move")) {
                Some("File write refused by read-only session policy.".to_string())
            } else {
                None
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record_decision_failure(
    service: &ChatService,
    session_id: &str,
    policy: PermissionPolicy,
    decision: &EvaluationDecision,
    rejected_title: Option<&str>,
    reason: Option<&str>,
    tool_call: &Value,
    operation_label: Option<&str>,
) {
    let tool_kind = tool_call.get("kind").and_then(Value::as_str);
    let tool_title = tool_call.get("title").and_then(Value::as_str);
    let raw_input = tool_call.get("rawInput").unwrap_or(&Value::Null);
    let failure = failure_for_decision(&DecisionFailureInput {
        policy,
        decision,
        rejected_title,
        reason,
        tool_kind,
        tool_title,
        raw_input,
        operation_label,
    });
    let Some(failure) = failure else {
        return;
    };
    let unexplained = matches!(
        failure.kind,
        ToolFailureKind::ShellRouting | ToolFailureKind::GitRouting
    );
    service
        .inner
        .turn_states
        .set_tool_failure(session_id, Some(failure.clone()));
    if unexplained {
        service
            .inner
            .turn_states
            .set_unexplained_routing_failure(session_id, Some(failure));
    }
}

fn active_service_turn(service: &ChatService, session_id: &str) -> bool {
    service.inner.turn_states.is_active(session_id)
        && !service.inner.turn_states.is_cancelled(session_id)
}

fn waiting_session_metadata(session: &AgentSessionRecord, awaiting: bool) -> Value {
    let mut metadata = session.metadata.as_object().cloned().unwrap_or_default();
    if awaiting {
        metadata.insert("awaiting_permission".to_string(), Value::Bool(true));
    } else {
        metadata.remove("awaiting_permission");
    }
    Value::Object(metadata)
}

fn acp_session_id(service: &ChatService, session_id: &str, session: &AgentSessionRecord) -> String {
    session
        .acp_session_id
        .clone()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            service
                .inner
                .agents
                .get_session(session_id)
                .ok()
                .and_then(|stored| stored.acp_session_id)
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| session_id.to_string())
        })
}

fn permission_event_payload(
    permission_id: &str,
    session_id: &str,
    tool_call: &Value,
    options: &[Value],
    restriction_rule: Option<&RestrictionRuleSummary>,
) -> Value {
    let mut payload = json!({
        "permissionId": permission_id,
        "sessionId": session_id,
        "toolCall": tool_call,
        "options": options,
    });
    if let Some(rule) = restriction_rule {
        if let Ok(value) = serde_json::to_value(rule) {
            payload["restrictionRule"] = value;
        }
    }
    payload
}

#[allow(clippy::too_many_arguments)]
fn mark_session_waiting(
    service: &ChatService,
    session_id: &str,
    title: &str,
    permission_id: &str,
    session_id_field: &str,
    tool_call: &Value,
    options: &[Value],
    restriction_rule: Option<&RestrictionRuleSummary>,
) -> Option<tokio::sync::oneshot::Receiver<StatePermissionResolution>> {
    let pending = PendingPermission {
        permission_id: permission_id.to_string(),
        session_id: session_id.to_string(),
        tool_call: tool_call.clone(),
        options: options.to_vec(),
        restriction_rule: restriction_rule.cloned(),
    };
    let receiver = service
        .inner
        .turn_states
        .register_permission(session_id, pending)?;
    let _ = service.inner.agents.add_event(
        session_id,
        "permission",
        permission_event_payload(
            permission_id,
            session_id_field,
            tool_call,
            options,
            restriction_rule,
        ),
    );
    if let Ok(current) = service.inner.agents.get_session(session_id) {
        let _ = service.inner.agents.update_session(
            session_id,
            plangent_agents::SessionPatch {
                status: Some("waiting".to_string()),
                reason: Some(title.to_string()),
                metadata: Some(waiting_session_metadata(&current, true)),
                ..plangent_agents::SessionPatch::default()
            },
            true,
        );
    }
    Some(receiver)
}

/// Publishes a confirmation card with Allow/Reject options and waits for the
/// developer. Returns `true` only when `Allow` was selected and neither the
/// request nor the turn was cancelled.
pub(crate) async fn ask_allow_reject(
    service: &ChatService,
    session_id: &str,
    title: &str,
    restriction_rule: Option<RestrictionRuleSummary>,
    cancel: Option<&CancellationToken>,
) -> crate::models::ChatResult<bool> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Ok(false);
    }
    if !active_service_turn(service, session_id) {
        return Ok(false);
    }
    let Ok(session) = service.inner.agents.get_session(session_id) else {
        return Ok(false);
    };
    let permission_id = Uuid::new_v4().to_string();
    let tool_call = json!({
        "toolCallId": permission_id,
        "title": title,
        "kind": "other",
    });
    let options = vec![
        json!({"optionId": "allow", "kind": "allow_once", "name": "Разрешить"}),
        json!({"optionId": "reject", "kind": "reject_once", "name": "Отклонить"}),
    ];
    let session_field = acp_session_id(service, session_id, &session);
    let Some(receiver) = mark_session_waiting(
        service,
        session_id,
        title,
        &permission_id,
        &session_field,
        &tool_call,
        &options,
        restriction_rule.as_ref(),
    ) else {
        return Ok(false);
    };
    let resolution = match cancel {
        Some(token) => {
            tokio::select! {
                result = receiver => result.unwrap_or(StatePermissionResolution::Cancelled),
                _ = token.cancelled() => {
                    if let Some(pending) = service
                        .inner
                        .turn_states
                        .cancel_permission(session_id, &permission_id)
                    {
                        let _ = service.inner.agents.add_event(
                            session_id,
                            "permission_result",
                            json!({"permissionId": pending.permission_id, "cancelled": true}),
                        );
                        if !service.inner.turn_states.has_pending_permissions(session_id)
                            && service.inner.turn_states.is_active(session_id)
                            && !service.inner.turn_states.is_cancelled(session_id)
                        {
                            service.inner.resume_after_permissions(session_id);
                        }
                    }
                    StatePermissionResolution::Cancelled
                }
            }
        }
        None => receiver
            .await
            .unwrap_or(StatePermissionResolution::Cancelled),
    };
    Ok(matches!(
        resolution,
        StatePermissionResolution::Selected { option_id } if option_id == "allow"
    ))
}

fn permission_response(outcome: Value, _meta: Option<Value>) -> PermissionAuthResponse {
    PermissionAuthResponse { outcome, _meta }
}

fn cancelled_permission_response() -> PermissionAuthResponse {
    permission_response(json!({"outcome": "cancelled"}), None)
}

/// Authorizes an ACP `session/request_permission` request.
pub(crate) async fn authorize_permission(
    service: &ChatService,
    session_id: &str,
    request: PermissionAuthRequest,
) -> crate::models::ChatResult<PermissionAuthResponse> {
    if !active_service_turn(service, session_id) {
        return Ok(cancelled_permission_response());
    }
    let session = service.inner.agents.get_session(session_id)?;
    let context = service.inner.context_for_session(&session)?;
    let profile = context.profile(&session)?;
    let Some(dynamic) = service.inner.dynamic_context(session_id) else {
        return Ok(cancelled_permission_response());
    };
    let policy = effective_policy(&session, &profile);
    let evaluated = evaluate_permission_for_session(
        service,
        &session,
        &profile,
        &request.tool_call,
        &dynamic,
        None,
        None,
    )?;
    let tool_call_id = request
        .tool_call
        .get("toolCallId")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());
    let hook_approved = evaluated.outcome == DecisionOutcome::Ask
        && tool_call_id.is_some_and(|id| {
            service
                .inner
                .turn_states
                .take_native_approval(session_id, id)
        });
    let decision = if hook_approved {
        allow_policy()
    } else {
        evaluated
    };
    let rejected_title = if decision.outcome == DecisionOutcome::Ask {
        decision.matched_rule.as_ref().and_then(|rule| {
            service
                .inner
                .turn_states
                .rejected_rule_title(session_id, &rule.id)
        })
    } else {
        None
    };
    let final_decision = if rejected_title.is_some() {
        EvaluationDecision {
            outcome: DecisionOutcome::Deny,
            reason_kind: decision.reason_kind,
            matched_rule: decision.matched_rule.clone(),
        }
    } else {
        decision
    };
    let tool_kind = request.tool_call.get("kind").and_then(Value::as_str);
    let option_kind = match final_decision.outcome {
        DecisionOutcome::Allow => "allow_once",
        _ => "reject_once",
    };
    let option = request
        .options
        .iter()
        .find(|option| option.get("kind").and_then(Value::as_str) == Some(option_kind));
    let denial_reason = if final_decision.outcome == DecisionOutcome::Deny {
        permission_denial_reason(
            &profile,
            policy,
            &final_decision,
            tool_kind,
            rejected_title.as_deref(),
        )
    } else {
        None
    };
    if final_decision.outcome == DecisionOutcome::Deny {
        record_decision_failure(
            service,
            session_id,
            policy,
            &final_decision,
            rejected_title.as_deref(),
            denial_reason.as_deref(),
            &request.tool_call,
            None,
        );
    }
    if final_decision.outcome != DecisionOutcome::Ask {
        if let Some(option) = option {
            let decision_label = match final_decision.outcome {
                DecisionOutcome::Allow => "allow",
                DecisionOutcome::Deny => "deny",
                DecisionOutcome::Ask => "ask",
            };
            let mut payload = json!({
                "title": request.tool_call.get("title").cloned().unwrap_or(Value::Null),
                "toolCallId": request.tool_call.get("toolCallId").cloned().unwrap_or(Value::Null),
                "decision": decision_label,
            });
            if let Some(reason) = &denial_reason {
                payload["gitReason"] = Value::String(reason.clone());
            }
            let _ = service
                .inner
                .agents
                .add_event(session_id, "permission_result", payload);
            let option_id = option.get("optionId").cloned().unwrap_or(Value::Null);
            let meta = denial_reason.map(|reason| json!({"reason": reason}));
            return Ok(permission_response(
                json!({"outcome": "selected", "optionId": option_id}),
                meta,
            ));
        }
        if final_decision.outcome == DecisionOutcome::Deny {
            let mut payload = json!({
                "title": request.tool_call.get("title").cloned().unwrap_or(Value::Null),
                "toolCallId": request.tool_call.get("toolCallId").cloned().unwrap_or(Value::Null),
                "decision": "deny",
            });
            if let Some(reason) = &denial_reason {
                payload["gitReason"] = Value::String(reason.clone());
            }
            let _ = service
                .inner
                .agents
                .add_event(session_id, "permission_result", payload);
            return Ok(permission_response(
                json!({"outcome": "cancelled"}),
                denial_reason.map(|reason| json!({"reason": reason})),
            ));
        }
    }
    let permission_id = Uuid::new_v4().to_string();
    let rule = final_decision.matched_rule.as_ref().map(rule_summary);
    let session_field = acp_session_id(service, session_id, &session);
    let title = request
        .tool_call
        .get("title")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("Запрос разрешения")
        .to_string();
    let Some(receiver) = mark_session_waiting(
        service,
        session_id,
        &title,
        &permission_id,
        &session_field,
        &request.tool_call,
        &request.options,
        rule.as_ref(),
    ) else {
        return Ok(cancelled_permission_response());
    };
    match receiver.await {
        Ok(StatePermissionResolution::Selected { option_id }) => Ok(permission_response(
            json!({"outcome": "selected", "optionId": option_id}),
            None,
        )),
        _ => Ok(cancelled_permission_response()),
    }
}

fn fs_denied(reason: impl Into<String>) -> FsAuthDecision {
    FsAuthDecision::Deny {
        reason: Some(reason.into()),
    }
}

/// Authorizes an ACP filesystem operation on an already resolved physical path.
pub(crate) async fn authorize_fs(
    service: &ChatService,
    session_id: &str,
    request: FsAuthRequest,
) -> crate::models::ChatResult<FsAuthDecision> {
    if !active_service_turn(service, session_id) {
        return Ok(fs_denied("ACP filesystem access denied"));
    }
    let session = service.inner.agents.get_session(session_id)?;
    let context = service.inner.context_for_session(&session)?;
    let profile = context.profile(&session)?;
    let Some(dynamic) = service.inner.dynamic_context(session_id) else {
        return Ok(fs_denied("ACP filesystem access denied"));
    };
    let decision = evaluate_fs_for_session(service, &session, &profile, &request, &dynamic)?;
    match decision.outcome {
        DecisionOutcome::Allow => return Ok(FsAuthDecision::Allow),
        DecisionOutcome::Deny => {
            let reason = decision
                .matched_rule
                .as_ref()
                .map(|rule| format!("ACP filesystem access denied: {}", rule.title))
                .unwrap_or_else(|| "ACP filesystem access denied".to_string());
            return Ok(fs_denied(reason));
        }
        DecisionOutcome::Ask => {}
    }
    if let Some(rule) = decision.matched_rule.as_ref() {
        if let Some(title) = service
            .inner
            .turn_states
            .rejected_rule_title(session_id, &rule.id)
        {
            return Ok(fs_denied(format!(
                "ACP filesystem access denied: {}",
                restriction_rejected_reason(&title)
            )));
        }
    }
    let action = match request.operation {
        FsOperation::Read => "Чтение файла",
        FsOperation::Write => "Запись файла",
    };
    let title = format!("{action}: {}", request.path.to_string_lossy());
    let rule = decision.matched_rule.as_ref().map(rule_summary);
    let allowed = ask_allow_reject(service, session_id, &title, rule, None).await?;
    if allowed {
        return Ok(FsAuthDecision::Allow);
    }
    let rejected = decision.matched_rule.as_ref().and_then(|rule| {
        service
            .inner
            .turn_states
            .rejected_rule_title(session_id, &rule.id)
    });
    let reason = if let Some(title) = rejected {
        format!(
            "ACP filesystem access denied: {}",
            restriction_rejected_reason(&title)
        )
    } else if let Some(rule) = decision.matched_rule.as_ref() {
        format!("ACP filesystem access denied: {}", rule.title)
    } else {
        "ACP filesystem access denied".to_string()
    };
    Ok(fs_denied(reason))
}

fn native_denial_reason(
    profile: &crate::models::ChatProfile,
    policy: PermissionPolicy,
    decision: &EvaluationDecision,
    operation_label: &str,
    rejected_title: Option<&str>,
) -> String {
    if let Some(title) = rejected_title {
        return restriction_rejected_reason(title);
    }
    if let Some(rule) = decision.matched_rule.as_ref() {
        if decision.reason_kind == DecisionReasonKind::RestrictionRule {
            return format!("Operation denied by restriction rule «{}»", rule.title);
        }
    }
    let read_only = matches!(profile.policy_mode, PolicyMode::FixedReadOnly)
        || policy == PermissionPolicy::ReadOnly;
    match decision.reason_kind {
        DecisionReasonKind::GitWriteRefused => {
            format!("Shell Git command refused. {}", git_tool_guidance(profile))
        }
        DecisionReasonKind::ShellFileWriteRefused => {
            "Shell file write refused by the session file policy. Check the absolute path and writable folders."
                .to_string()
        }
        DecisionReasonKind::ShellRoutingRedirect => command_redirect_reason(),
        DecisionReasonKind::OutsideScope => {
            "Operation refused: target path is protected or outside the writable session folders."
                .to_string()
        }
        DecisionReasonKind::Policy => {
            if matches!(profile.file_access, FileAccessMode::None) {
                "Filesystem access is disabled for this chat.".to_string()
            } else if read_only && matches!(operation_label, "shell" | "stdin") {
                "Shell command refused by read-only session policy. Use native file tools, a single plain file read/listing/search command, or a single read-only Git command."
                    .to_string()
            } else if read_only && operation_label == "write" {
                "File write refused by read-only session policy.".to_string()
            } else {
                "Operation denied by the Plangent session policy.".to_string()
            }
        }
        DecisionReasonKind::RestrictionRule => {
            "Operation denied by the Plangent session policy.".to_string()
        }
    }
}

fn operation_label(label: NativeToolLabel) -> &'static str {
    match label {
        NativeToolLabel::Shell => "shell",
        NativeToolLabel::Read => "read",
        NativeToolLabel::Write => "write",
        NativeToolLabel::Search => "search",
        NativeToolLabel::Stdin => "stdin",
    }
}

fn is_plangent_mcp_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("mcp") else {
        return false;
    };
    let rest = rest.trim_start_matches(['_', '.']);
    let Some(rest) = rest.strip_prefix("plangent") else {
        return false;
    };
    rest.starts_with(['_', '.'])
}

fn descriptor_application_tool(service: &ChatService, descriptor: &NativeToolDescriptor) -> bool {
    if is_plangent_mcp_name(&descriptor.tool_name) {
        return true;
    }
    if descriptor.tool_name.is_empty() {
        return false;
    }
    let synthetic = json!({
        "toolCallId": descriptor
            .tool_call_id
            .clone()
            .unwrap_or_else(|| "native-tool".to_string()),
        "kind": "other",
        "title": descriptor.tool_name,
        "rawInput": descriptor.raw_input,
    });
    is_application_tool_named(service, &descriptor.tool_name, &synthetic)
}

fn denied_native(reason: impl Into<String>) -> Option<crate::models::NativeToolDecision> {
    Some(crate::models::NativeToolDecision {
        allowed: false,
        reason: Some(reason.into()),
    })
}

fn fallback_dynamic_context(cwd: &Path) -> DynamicTurnContext {
    DynamicTurnContext {
        cwd: cwd.to_path_buf(),
        writable_roots: vec![cwd.to_path_buf()],
        extra_read_only_roots: Vec::new(),
        folder_scope_override: None,
        extra_env: Default::default(),
        mcp_servers: Vec::new(),
        system_blocks: Vec::new(),
        reference_query_text: None,
        marks_briefed: false,
    }
}

fn parse_descriptor(value: Value) -> Option<NativeToolDescriptor> {
    serde_json::from_value::<NativeToolDescriptor>(value).ok()
}

fn operation_tool_call_value(operation: &NativeToolOperation, tool_call_id: &str) -> Value {
    let mut value = operation.tool_call.clone();
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "toolCallId".to_string(),
            Value::String(tool_call_id.to_string()),
        );
    }
    value
}

/// Checks a native harness `PreToolUse` hook call for one session.
pub(crate) async fn check_native_tool(
    service: &ChatService,
    session_id: &str,
    bearer_token: &str,
    input: Value,
    cancel: CancellationToken,
) -> crate::models::ChatResult<Option<crate::models::NativeToolDecision>> {
    if bearer_token.is_empty() || bearer_token != service.inner.config().native_tool_bearer_token {
        return Ok(None);
    }
    if service.inner.turn_states.turn_id(session_id).is_none()
        || service.inner.turn_states.is_cancelled(session_id)
    {
        return Ok(denied_native(
            "Plangent could not verify an active turn for the operation.",
        ));
    }
    let session = service.inner.agents.get_session(session_id)?;
    let context = service.inner.context_for_session(&session)?;
    let profile = context.profile(&session)?;
    let descriptor_value = service.inner.agents.describe_native_tool("", "", &input);
    let Some(descriptor) = parse_descriptor(descriptor_value) else {
        return Ok(denied_native(
            "Plangent could not identify the native operation.",
        ));
    };
    if descriptor_application_tool(service, &descriptor) {
        return Ok(Some(crate::models::NativeToolDecision {
            allowed: true,
            reason: None,
        }));
    }
    if matches!(profile.file_access, FileAccessMode::None) {
        return Ok(denied_native(
            "Filesystem access is disabled for this chat.",
        ));
    }
    if let Some(error) = descriptor
        .error
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        return Ok(denied_native(error.to_string()));
    }
    let Some(cwd) = descriptor
        .cwd
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
    else {
        return Ok(denied_native(
            "Plangent could not identify the native operation or its working folder.",
        ));
    };
    if !cwd.is_absolute() {
        return Ok(denied_native(
            "Plangent could not identify the native operation or its working folder.",
        ));
    }
    if descriptor.operations.is_empty() {
        return Ok(Some(crate::models::NativeToolDecision {
            allowed: true,
            reason: None,
        }));
    }
    let tool_call_id = descriptor
        .tool_call_id
        .clone()
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let policy = effective_policy(&session, &profile);
    let read_only = matches!(profile.policy_mode, PolicyMode::FixedReadOnly)
        || policy == PermissionPolicy::ReadOnly;
    let redirect_base = !read_only && profile.allow_shell_commands && profile.has_run_command_tool;
    let dynamic = service
        .inner
        .dynamic_context(session_id)
        .unwrap_or_else(|| fallback_dynamic_context(&cwd));
    let mut decisions = Vec::with_capacity(descriptor.operations.len());
    for operation in &descriptor.operations {
        let tool_call = operation_tool_call_value(operation, &tool_call_id);
        let decision = evaluate_permission_for_session(
            service,
            &session,
            &profile,
            &tool_call,
            &dynamic,
            Some(&cwd),
            Some(redirect_base && operation.redirect_commands),
        )?;
        decisions.push((operation, tool_call, decision));
    }
    let cancelled = || cancel.is_cancelled() || service.inner.turn_states.is_cancelled(session_id);
    if cancelled() {
        return Ok(denied_native("The native tool request was cancelled."));
    }
    if let Some((operation, tool_call, decision)) = decisions
        .iter()
        .find(|(_, _, decision)| decision.outcome == DecisionOutcome::Deny)
    {
        let label = operation_label(operation.label);
        let reason = native_denial_reason(&profile, policy, decision, label, None);
        record_decision_failure(
            service,
            session_id,
            policy,
            decision,
            None,
            Some(&reason),
            tool_call,
            Some(label),
        );
        return Ok(denied_native(reason));
    }
    let remember_approval = || {
        if !descriptor.approval_ids.is_empty() {
            service
                .inner
                .turn_states
                .approve_native_tools(session_id, &descriptor.approval_ids);
        }
    };
    let asked = decisions
        .iter()
        .find(|(_, _, decision)| decision.outcome == DecisionOutcome::Ask);
    let Some((operation, _tool_call, decision)) = asked else {
        remember_approval();
        return Ok(Some(crate::models::NativeToolDecision {
            allowed: true,
            reason: None,
        }));
    };
    if let Some(rule) = decision.matched_rule.as_ref() {
        if let Some(title) = service
            .inner
            .turn_states
            .rejected_rule_title(session_id, &rule.id)
        {
            let reason = restriction_rejected_reason(&title);
            if active_service_turn(service, session_id) {
                service.inner.turn_states.set_tool_failure(
                    session_id,
                    Some(
                        ToolFailure::new(ToolFailureKind::RestrictionDeny)
                            .with_reason(Some(reason.clone())),
                    ),
                );
            }
            return Ok(denied_native(reason));
        }
    }
    let rule = decision.matched_rule.as_ref().map(rule_summary);
    let allowed =
        ask_allow_reject(service, session_id, &operation.title, rule, Some(&cancel)).await?;
    if allowed && !cancelled() {
        remember_approval();
        return Ok(Some(crate::models::NativeToolDecision {
            allowed: true,
            reason: None,
        }));
    }
    let aborted = cancelled();
    let reason = if aborted {
        "The native tool request was cancelled.".to_string()
    } else if let Some(title) = decision.matched_rule.as_ref().and_then(|rule| {
        service
            .inner
            .turn_states
            .rejected_rule_title(session_id, &rule.id)
    }) {
        restriction_rejected_reason(&title)
    } else {
        "The developer did not allow this operation. Do not retry it or try to access the same resource through another tool."
            .to_string()
    };
    if !aborted && active_service_turn(service, session_id) {
        let rejected_title = decision.matched_rule.as_ref().and_then(|rule| {
            service
                .inner
                .turn_states
                .rejected_rule_title(session_id, &rule.id)
        });
        let failure = if rejected_title.is_some() {
            ToolFailure::new(ToolFailureKind::RestrictionDeny).with_reason(Some(reason.clone()))
        } else {
            ToolFailure::new(ToolFailureKind::ShellPermission).with_reason(Some(reason.clone()))
        };
        service
            .inner
            .turn_states
            .set_tool_failure(session_id, Some(failure));
    }
    Ok(denied_native(reason))
}

fn envelope_session_id(input: &Value) -> Option<String> {
    let envelope = input.as_object()?;
    for key in [
        "session_id",
        "sessionId",
        "conversationId",
        "conversation_id",
        "threadId",
        "thread_id",
    ] {
        if let Some(value) = envelope.get(key).and_then(Value::as_str) {
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

/// Resolves a shared-process native hook call by the harness session id in its
/// payload and checks it.
pub(crate) async fn check_native_tool_by_request(
    service: &ChatService,
    bearer_token: &str,
    input: Value,
    cancel: CancellationToken,
) -> crate::models::ChatResult<Option<crate::models::NativeToolDecision>> {
    let Some(harness_id) = envelope_session_id(&input) else {
        return Ok(None);
    };
    let Some(session_id) = service.inner.agents.resolve_session_by_acp_id(&harness_id) else {
        return Ok(None);
    };
    check_native_tool(service, &session_id, bearer_token, input, cancel).await
}

/// Evaluates a `run_command` call and publishes an approval card on `Ask`.
/// Returns the decision and the rendered denial reason.
pub(crate) async fn authorize_session_command(
    service: &ChatService,
    session: &AgentSessionRecord,
    profile: &crate::models::ChatProfile,
    dynamic: &DynamicTurnContext,
    command: &str,
    cwd: &Path,
    cancel: &CancellationToken,
) -> crate::models::ChatResult<()> {
    let policy = effective_policy(session, profile);
    let read_only = matches!(profile.policy_mode, PolicyMode::FixedReadOnly)
        || policy == PermissionPolicy::ReadOnly;
    let scope = physicalize_scope(&build_workspace_scope(dynamic));
    let rules = rules_for_session_targets(service, session, Some(&[cwd.to_path_buf()]))?;
    let request = EvaluatePermissionRequest {
        policy,
        tool_call: ToolCallContext {
            kind: Some("execute".to_string()),
            title: Some("Shell command".to_string()),
            raw_input: json!({"command": command}),
            locations: Vec::new(),
            diff_paths: Vec::new(),
        },
        scope: Some(scope),
        role: None,
        redirect_commands: false,
        is_application_tool: false,
        rules,
        cwd: Some(cwd.to_string_lossy().into_owned()),
        write_scope: Some(profile.write_scope),
    };
    let decision = evaluate_permission(&request)?;
    match decision.outcome {
        DecisionOutcome::Allow => return Ok(()),
        DecisionOutcome::Deny => {
            if decision.reason_kind == DecisionReasonKind::GitWriteRefused {
                return Err(crate::models::ChatError::validation(format!(
                    "Shell Git command refused. {}",
                    git_tool_guidance(profile)
                )));
            }
            if let Some(rule) = decision.matched_rule.as_ref() {
                return Err(crate::models::ChatError::validation(format!(
                    "Command denied by restriction rule «{}»",
                    rule.title
                )));
            }
            let message = if read_only {
                "Commands are not allowed in a read-only session"
            } else {
                "The command is not allowed in this session"
            };
            return Err(crate::models::ChatError::validation(message));
        }
        DecisionOutcome::Ask => {}
    }
    if let Some(rule) = decision.matched_rule.as_ref() {
        if let Some(title) = service
            .inner
            .turn_states
            .rejected_rule_title(&session.id, &rule.id)
        {
            return Err(crate::models::ChatError::validation(
                restriction_rejected_reason(&title),
            ));
        }
    }
    let title = format!("Команда: {}", command.chars().take(300).collect::<String>());
    let rule = decision.matched_rule.as_ref().map(rule_summary);
    let allowed = ask_allow_reject(service, &session.id, &title, rule, Some(cancel)).await?;
    if cancel.is_cancelled() {
        return Err(crate::models::ChatError::validation(
            "The command request was cancelled while awaiting approval",
        ));
    }
    if !allowed {
        if let Some(title) = decision.matched_rule.as_ref().and_then(|rule| {
            service
                .inner
                .turn_states
                .rejected_rule_title(&session.id, &rule.id)
        }) {
            return Err(crate::models::ChatError::validation(
                restriction_rejected_reason(&title),
            ));
        }
        return Err(crate::models::ChatError::validation(
            "The developer did not allow this command. Do not retry it or try to access the same resource through another tool.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ChatProfile, DiscussionMode, PromptGuidanceFlags, TurnEndBehavior};
    use plangent_commands::WriteScopeRule;

    fn sample_session(policy: &str) -> AgentSessionRecord {
        AgentSessionRecord {
            id: "session-1".to_string(),
            project_id: None,
            task_id: None,
            step_ids: Vec::new(),
            role: "test".to_string(),
            agent_id: "agent".to_string(),
            model: String::new(),
            acp_session_id: None,
            title: "Title".to_string(),
            status: "ready".to_string(),
            reason: String::new(),
            policy: policy.to_string(),
            metadata: json!({}),
            created_at: "2026-01-01 00:00:00".to_string(),
            updated_at: "2026-01-01 00:00:00".to_string(),
            last_message_at: None,
        }
    }

    fn sample_profile(policy_mode: PolicyMode) -> ChatProfile {
        ChatProfile {
            policy_mode,
            discussion_mode: DiscussionMode::Never,
            ignore_readonly_preferred_mode: false,
            auto_title: false,
            allow_agent_switch: false,
            allow_git_for_turn: false,
            allow_shell_commands: false,
            file_access: FileAccessMode::Workspace,
            write_scope: WriteScopeRule::Standard,
            require_verified_fs_interception: false,
            idle_policy: plangent_agents::SessionIdlePolicy::default(),
            turn_end: TurnEndBehavior {
                status: "ready".to_string(),
                reason: String::new(),
                readonly_reason: String::new(),
            },
            recover_unexplained_routing: false,
            slash_commands: Vec::new(),
            guidance: PromptGuidanceFlags {
                include_command_guidance: true,
                include_git_guidance: true,
                include_mcp_guidance: true,
                include_file_link_guidance: true,
            },
            has_run_command_tool: false,
            has_git_action_tool: false,
        }
    }

    #[test]
    fn policy_strings_round_trip_and_fixed_mode_wins() {
        for policy in [
            PermissionPolicy::ReadOnly,
            PermissionPolicy::Ask,
            PermissionPolicy::AllowEdits,
            PermissionPolicy::AllowAll,
        ] {
            assert_eq!(parse_policy(policy_string(policy)), Some(policy));
        }
        assert_eq!(
            parse_policy("allow_edits"),
            Some(PermissionPolicy::AllowEdits)
        );
        assert_eq!(parse_policy("unknown"), None);

        let fixed = sample_profile(PolicyMode::FixedReadOnly);
        assert_eq!(
            effective_policy(&sample_session("allow-all"), &fixed),
            PermissionPolicy::ReadOnly
        );
        let configurable = sample_profile(PolicyMode::Configurable {
            default_policy: PermissionPolicy::Ask,
        });
        assert_eq!(
            effective_policy(&sample_session("allow-all"), &configurable),
            PermissionPolicy::AllowAll
        );
        assert_eq!(
            effective_policy(&sample_session("bad"), &configurable),
            PermissionPolicy::Ask
        );
    }

    #[test]
    fn tool_call_extraction_and_absolutization_cover_path_keys() {
        let value = json!({
            "kind": "read",
            "title": "Read file",
            "locations": [{"path": "docs/guide.md"}, "notes.txt"],
            "content": [
                {"type": "diff", "path": "src/main.rs"},
                {"type": "text", "text": "ignored"}
            ],
            "diffPaths": ["README.md"],
            "rawInput": {
                "file_path": "a.txt",
                "target": "kept-code",
                "replacement": "new-code",
                "nested": {"path": "nested/b.txt", "content": "not-a-path"}
            }
        });
        let context = tool_call_context_from_value(&value);
        assert_eq!(context.kind.as_deref(), Some("read"));
        assert_eq!(context.locations, vec!["docs/guide.md", "notes.txt"]);
        assert_eq!(context.diff_paths, vec!["src/main.rs", "README.md"]);
        let base = Path::new("/tmp/chat-root");
        let paths = tool_call_paths(&context, base);
        assert!(paths.contains(&base.join("docs/guide.md")));
        assert!(paths.contains(&base.join("a.txt")));
        assert!(paths.contains(&base.join("nested/b.txt")));
        assert!(!paths.iter().any(|path| path.ends_with("not-a-path")));

        let absolutized = absolutize_tool_call(&context, base);
        assert_eq!(
            absolutized.raw_input["file_path"],
            json!(resolve_path(base, "a.txt").to_string_lossy())
        );
        assert_eq!(
            absolutized.raw_input["nested"]["path"],
            json!(resolve_path(base, "nested/b.txt").to_string_lossy())
        );
        assert_eq!(absolutized.raw_input["target"], json!("kept-code"));
        assert_eq!(absolutized.raw_input["replacement"], json!("new-code"));
        assert_eq!(
            absolutized.locations[0],
            resolve_path(base, "docs/guide.md").to_string_lossy()
        );
    }

    #[test]
    fn mcp_names_and_rejection_reason_are_formatted() {
        assert!(is_plangent_mcp_name("mcp__plangent__read_help"));
        assert!(is_plangent_mcp_name("mcp.plangent.read_help"));
        assert!(is_plangent_mcp_name("MCP_PLANGENT_TOOL"));
        assert!(!is_plangent_mcp_name("mcp__other__tool"));
        assert!(!is_plangent_mcp_name("plangent_tool"));
        let reason = restriction_rejected_reason("Secrets");
        assert!(reason.contains("«Secrets»"));
        assert!(reason.contains("current turn"));
    }

    #[test]
    fn native_operation_conversion_keeps_tool_call_id_and_label() {
        let operation = NativeToolOperation {
            label: NativeToolLabel::Read,
            title: "Read".to_string(),
            tool_call: json!({"kind": "read", "title": "Read", "toolCallId": "old"}),
            redirect_commands: false,
        };
        let value = operation_tool_call_value(&operation, "new-id");
        assert_eq!(value["toolCallId"], json!("new-id"));
        assert_eq!(operation_label(operation.label), "read");
        assert_eq!(operation_label(NativeToolLabel::Shell), "shell");
        assert_eq!(operation_label(NativeToolLabel::Write), "write");
        assert_eq!(operation_label(NativeToolLabel::Search), "search");
        assert_eq!(operation_label(NativeToolLabel::Stdin), "stdin");
    }

    #[test]
    fn path_ownership_checks_lexical_and_missing_paths() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().join("project");
        std::fs::create_dir_all(&root).expect("root");
        let inside = root.join("nested").join("new.txt");
        let outside = directory.path().join("outside.txt");
        let root_text = root.to_string_lossy().into_owned();
        assert!(path_owned_by(&root_text, &inside));
        assert!(!path_owned_by(&root_text, &outside));
        assert!(!path_owned_by("", &inside));
    }
}
