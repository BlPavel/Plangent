//! Pure permission and filesystem operation evaluation.
//!
//! The evaluator receives effective restriction rules with every request and
//! keeps no state. Priority order:
//! 1. system invariants (Git write refusal, protected paths, FolderScope,
//!    roles and read-only policy);
//! 2. matching restriction rules with `deny`;
//! 3. native `execute` redirect to `run_command`;
//! 4. matching restriction rules with `ask` (before any auto-allow);
//! 5. standard session policy and safe native exceptions.

use std::fs;
use std::path::{Path, PathBuf};

use plangent_utils::os::HostOs;
use plangent_utils::paths::{same_path, to_host_path};
use serde_json::Value;

use crate::models::{
    CommandsResult, DecisionOutcome, DecisionReasonKind, EvaluateFsRequest,
    EvaluatePermissionRequest, EvaluationDecision, FolderScope, FsOperationKind, MatchedRuleInfo,
    PermissionPolicy, RestrictionAction, RestrictionKind, RestrictionRule, ToolCallContext,
    WriteScopeRule,
};
use crate::policy::matcher::{
    absolute_path, command_matches, directory_path_candidates, file_rule_intersects_directories,
    file_rule_matches, is_inside, is_protected_path, is_read_protected_path, normalize_lexically,
    path_candidates, physical_path, resolve_path,
};
use crate::policy::shell_parser::{
    extract_command_paths, has_only_safe_shell_keys, is_plain_git_command, is_plain_read_command,
    looks_like_path, plain_file_write_path, plain_read_paths, shell_command_input,
    shell_git_decision, shell_git_decision_for_command, ShellGitDecision,
};

fn decision(outcome: DecisionOutcome, reason_kind: DecisionReasonKind) -> EvaluationDecision {
    EvaluationDecision {
        outcome,
        reason_kind,
        matched_rule: None,
    }
}

fn allow_policy() -> EvaluationDecision {
    decision(DecisionOutcome::Allow, DecisionReasonKind::Policy)
}

fn ask_policy() -> EvaluationDecision {
    decision(DecisionOutcome::Ask, DecisionReasonKind::Policy)
}

fn deny_policy() -> EvaluationDecision {
    decision(DecisionOutcome::Deny, DecisionReasonKind::Policy)
}

fn deny_outside() -> EvaluationDecision {
    decision(DecisionOutcome::Deny, DecisionReasonKind::OutsideScope)
}

fn ask_outside() -> EvaluationDecision {
    decision(DecisionOutcome::Ask, DecisionReasonKind::OutsideScope)
}

fn rule_decision(rule: &RestrictionRule) -> EvaluationDecision {
    let outcome = match rule.action {
        RestrictionAction::Ask => DecisionOutcome::Ask,
        RestrictionAction::Deny => DecisionOutcome::Deny,
    };
    EvaluationDecision {
        outcome,
        reason_kind: DecisionReasonKind::RestrictionRule,
        matched_rule: Some(MatchedRuleInfo {
            id: rule.id.clone(),
            kind: rule.kind,
            action: rule.action,
            title: rule.title.clone(),
            pattern: rule.pattern.clone(),
        }),
    }
}

fn request_workspace_root(scope: Option<&FolderScope>) -> Option<PathBuf> {
    let scope = scope?;
    if let Some(root) = scope
        .root
        .as_deref()
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
    {
        return Some(absolute_path(Path::new(root)));
    }
    scope
        .writable
        .iter()
        .find(|entry| !entry.trim().is_empty())
        .map(|entry| absolute_path(Path::new(entry)))
}

fn request_cwd(raw_cwd: Option<&str>, workspace_root: Option<&Path>) -> Option<PathBuf> {
    let raw = raw_cwd.map(str::trim).filter(|value| !value.is_empty())?;
    let path = Path::new(raw);
    if path.is_absolute() {
        Some(normalize_lexically(path))
    } else if let Some(root) = workspace_root {
        Some(resolve_path(root, raw))
    } else {
        Some(absolute_path(path))
    }
}

fn scope_roots(scope: &FolderScope) -> Vec<PathBuf> {
    scope
        .writable
        .iter()
        .filter(|entry| !entry.trim().is_empty())
        .map(|entry| absolute_path(Path::new(entry)))
        .collect()
}

fn read_roots(scope: &FolderScope) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = scope
        .root
        .as_deref()
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| absolute_path(Path::new(entry)))
        .into_iter()
        .collect();
    roots.extend(scope_roots(scope));
    roots.extend(
        scope
            .read_only
            .iter()
            .filter(|entry| !entry.trim().is_empty())
            .map(|entry| absolute_path(Path::new(entry))),
    );
    roots
}

fn path_within_roots(roots: &[PathBuf], target: &Path) -> bool {
    if roots.is_empty() {
        return false;
    }
    let physical = physical_path(target);
    roots
        .iter()
        .any(|root| is_inside(root, target) && is_inside(&physical_path(root), &physical))
}

fn read_paths_within_roots(paths: &[String], base: &Path, scope: &FolderScope) -> bool {
    let roots = read_roots(scope);
    if paths.is_empty() {
        return path_within_roots(&roots, base);
    }
    paths.iter().all(|raw| {
        let target = resolve_path(base, raw);
        path_within_roots(&roots, &target)
    })
}

fn effective_write_scope(explicit: Option<WriteScopeRule>, role: Option<&str>) -> WriteScopeRule {
    explicit.unwrap_or(match role {
        Some("code-fixer") => WriteScopeRule::RootOnly,
        Some("conflict-resolver") => WriteScopeRule::RootOnlyNoDeleteMove,
        _ => WriteScopeRule::Standard,
    })
}

fn files_inside_writable_roots(scope: &FolderScope, files: &[String], root: &Path) -> bool {
    let writable_roots = scope_roots(scope);
    !writable_roots.is_empty()
        && files.iter().all(|raw| {
            let file = resolve_path(root, raw);
            let physical = physical_path(&file);
            writable_roots.iter().any(|writable| {
                is_inside(writable, &file) && is_inside(&physical_path(writable), &physical)
            })
        })
}

fn files_inside_root(root: &Path, files: &[String]) -> bool {
    if files.is_empty() {
        return false;
    }
    let root_physical = physical_path(root);
    files.iter().all(|raw| {
        let file = resolve_path(root, raw);
        let physical = physical_path(&file);
        is_inside(root, &file) && is_inside(&root_physical, &physical)
    })
}

fn touched_paths(tool: &ToolCallContext) -> Vec<String> {
    tool.locations
        .iter()
        .chain(tool.diff_paths.iter())
        .map(|entry| entry.trim())
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect()
}

fn is_replacement_key(key_lower: &str) -> bool {
    matches!(
        key_lower,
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
            let key_lower = key.map(str::to_lowercase).unwrap_or_default();
            // In edit payloads such as Antigravity `edit_file` ({ Path, Target, Replacement }
            // or Edits: [{ Target, Replacement }]), `Target` is code text to replace, not a path.
            if key_lower == "target" && has_replacement_sibling {
                return;
            }
            let key_is_path = key_lower.contains("path")
                || matches!(
                    key_lower.as_str(),
                    "file" | "files" | "dir" | "directory" | "target" | "folder"
                );
            let skip = is_replacement_key(&key_lower)
                || matches!(
                    key_lower.as_str(),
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
                );
            if key_is_path
                || (!skip && !trimmed.chars().any(char::is_whitespace) && looks_like_path(trimmed))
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
                .any(|entry_key| is_replacement_key(&entry_key.to_lowercase()));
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

fn raw_input_paths(raw_input: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    collect_raw_input_paths(raw_input, None, false, &mut paths);
    paths
}

fn file_paths(tool: &ToolCallContext) -> Vec<String> {
    let mut paths = touched_paths(tool);
    for path in raw_input_paths(&tool.raw_input) {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

fn candidate_strings_for_paths(
    paths: &[String],
    base: &Path,
    workspace_root: Option<&Path>,
    cwd: Option<&Path>,
) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let target = resolve_path(base, trimmed);
        for candidate in path_candidates(&target, workspace_root, cwd) {
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
    }
    candidates
}

fn directory_candidates_for_paths(
    paths: &[String],
    base: &Path,
    workspace_root: Option<&Path>,
    cwd: Option<&Path>,
    include_missing: bool,
) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let target = resolve_path(base, trimmed);
        let is_scope = if include_missing {
            !target.is_file()
        } else {
            target.is_dir()
        };
        if !is_scope {
            continue;
        }
        for candidate in directory_path_candidates(&target, workspace_root, cwd) {
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
    }
    candidates
}

fn plain_read_searches_default_cwd(utility: &str) -> bool {
    matches!(
        utility.to_ascii_lowercase().as_str(),
        "rg" | "grep" | "findstr" | "get-childitem" | "gci" | "select-string" | "sls"
    )
}

fn collect_matched_rules<'a>(
    req: &'a EvaluatePermissionRequest,
    raw_command: Option<&str>,
    kind: &str,
    workspace_root: Option<&Path>,
    cwd: Option<&Path>,
) -> Vec<&'a RestrictionRule> {
    let tool = &req.tool_call;
    let is_execute = kind == "execute";
    let is_other = kind == "other";
    let is_write_kind = matches!(kind, "edit" | "delete" | "move") || !tool.diff_paths.is_empty();
    let is_read_kind = matches!(kind, "read" | "search") && !is_write_kind;

    let fallback_base = || absolute_path(Path::new("."));
    let shell_base = cwd
        .map(Path::to_path_buf)
        .or_else(|| workspace_root.map(Path::to_path_buf))
        .unwrap_or_else(fallback_base);
    let file_base = workspace_root
        .map(Path::to_path_buf)
        .or_else(|| cwd.map(Path::to_path_buf))
        .unwrap_or_else(fallback_base);
    let shell_workspace = workspace_root.or(Some(shell_base.as_path()));
    let shell_cwd = cwd.or(Some(shell_base.as_path()));
    let file_workspace = workspace_root.or(Some(file_base.as_path()));
    let file_cwd = cwd.or(Some(file_base.as_path()));

    let shell_command = raw_command.filter(|_| is_execute || is_other);
    let command_text = shell_command.map(str::to_string).or_else(|| {
        if is_execute || is_other {
            tool.title.clone().filter(|title| !title.trim().is_empty())
        } else {
            None
        }
    });

    let mut read_candidates = Vec::new();
    let mut read_directory_candidates = Vec::new();
    let mut write_candidates = Vec::new();
    if let Some(command) = shell_command {
        if is_plain_read_command(command) {
            let paths = plain_read_paths(command);
            read_candidates =
                candidate_strings_for_paths(&paths, &shell_base, shell_workspace, shell_cwd);
            read_directory_candidates = directory_candidates_for_paths(
                &paths,
                &shell_base,
                shell_workspace,
                shell_cwd,
                false,
            );
            let utility = command.split_whitespace().next().unwrap_or("");
            if paths.is_empty() && plain_read_searches_default_cwd(utility) {
                read_directory_candidates = directory_path_candidates(
                    &resolve_path(&shell_base, "."),
                    shell_workspace,
                    shell_cwd,
                );
            }
        } else if let Some(file) = plain_file_write_path(command) {
            write_candidates =
                candidate_strings_for_paths(&[file], &shell_base, shell_workspace, shell_cwd);
        } else {
            let paths = extract_command_paths(command);
            let candidates =
                candidate_strings_for_paths(&paths, &shell_base, shell_workspace, shell_cwd);
            read_candidates = candidates.clone();
            write_candidates = candidates;
        }
    } else if is_write_kind {
        let paths = file_paths(tool);
        write_candidates =
            candidate_strings_for_paths(&paths, &file_base, file_workspace, file_cwd);
    } else if is_read_kind {
        let paths = file_paths(tool);
        read_candidates = candidate_strings_for_paths(&paths, &file_base, file_workspace, file_cwd);
        if kind == "search" {
            read_directory_candidates = if paths.is_empty() {
                directory_path_candidates(&file_base, file_workspace, file_cwd)
            } else {
                directory_candidates_for_paths(&paths, &file_base, file_workspace, file_cwd, true)
            };
        }
    }

    let mut matched = Vec::new();
    for rule in &req.rules {
        let hit = match rule.kind {
            RestrictionKind::Command => command_text
                .as_deref()
                .is_some_and(|text| command_matches(rule, text)),
            RestrictionKind::ReadFile => {
                (!read_candidates.is_empty() && file_rule_matches(rule, &read_candidates))
                    || (!read_directory_candidates.is_empty()
                        && file_rule_intersects_directories(rule, &read_directory_candidates))
            }
            RestrictionKind::WriteFile => {
                !write_candidates.is_empty() && file_rule_matches(rule, &write_candidates)
            }
        };
        if hit {
            matched.push(rule);
        }
    }
    matched
}

fn invalid_path_segment(segment: &str) -> bool {
    if segment
        .chars()
        .any(|ch| matches!(ch, ':' | '*' | '?' | '[' | ']' | '<' | '>' | '|'))
    {
        return true;
    }
    if segment.ends_with('.') || segment.ends_with(' ') {
        return true;
    }
    let lower = segment.to_lowercase();
    let base = lower.split('.').next().unwrap_or("");
    if matches!(base, "con" | "prn" | "aux" | "nul") {
        return true;
    }
    for prefix in ["com", "lpt"] {
        if let Some(rest) = base.strip_prefix(prefix) {
            let mut chars = rest.chars();
            if let Some(first) = chars.next() {
                if chars.next().is_none()
                    && (first.is_ascii_digit() || matches!(first, '¹' | '²' | '³'))
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Port of the TypeScript `canWriteShellFile` check: one absolute literal
/// text-file write inside the writable scope, not through a symlink and not
/// into a protected or read-only path.
fn can_write_shell_file(file: &str, scope: Option<&FolderScope>) -> bool {
    let Some(scope) = scope else {
        return false;
    };
    if scope.writable.iter().all(|entry| entry.trim().is_empty()) {
        return false;
    }
    let file_path = Path::new(file);
    if !file_path.is_absolute() {
        return false;
    }
    let normalized_text = file.replace('\\', "/");
    if normalized_text.starts_with("//") {
        return false;
    }
    let windows = HostOs::current().is_windows();
    if windows {
        let bytes = file.as_bytes();
        if bytes.len() < 3
            || !bytes[0].is_ascii_alphabetic()
            || bytes[1] != b':'
            || (bytes[2] != b'\\' && bytes[2] != b'/')
        {
            return false;
        }
    }
    let local = if windows { &file[2..] } else { file };
    if local
        .split(['\\', '/'])
        .filter(|segment| !segment.is_empty())
        .any(invalid_path_segment)
    {
        return false;
    }
    let target = normalize_lexically(file_path);
    let Some(file_name) = target.file_name() else {
        return false;
    };
    let Some(parent) = target.parent() else {
        return false;
    };
    let Ok(parent_real) = fs::canonicalize(parent) else {
        return false;
    };
    let physical = normalize_lexically(&to_host_path(&parent_real).join(file_name));
    if let Ok(existing) = fs::symlink_metadata(&target) {
        if !existing.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if existing.nlink() != 1 {
                return false;
            }
        }
    }
    if is_protected_path(&target) || is_protected_path(&physical) {
        return false;
    }
    let read_only_hit = scope
        .read_only
        .iter()
        .filter(|entry| !entry.trim().is_empty())
        .any(|root| {
            let root_path = absolute_path(Path::new(root));
            is_inside(&root_path, &target) || is_inside(&physical_path(&root_path), &physical)
        });
    if read_only_hit {
        return false;
    }
    scope
        .writable
        .iter()
        .filter(|entry| !entry.trim().is_empty())
        .any(|root| {
            let root_path = absolute_path(Path::new(root));
            !same_path(&root_path, &target)
                && is_inside(&root_path, &target)
                && is_inside(&physical_path(&root_path), &physical)
        })
}

fn path_is_protected(raw: &str, base: &Path) -> bool {
    let target = resolve_path(base, raw);
    is_protected_path(&target) || is_protected_path(&physical_path(&target))
}

fn path_is_read_protected(raw: &str, base: &Path) -> bool {
    let target = resolve_path(base, raw);
    is_read_protected_path(&target) || is_read_protected_path(&physical_path(&target))
}

/// Evaluates an ACP/MCP permission call with the session policy and the
/// project's effective restriction rules.
pub fn evaluate_permission(req: &EvaluatePermissionRequest) -> CommandsResult<EvaluationDecision> {
    let tool = &req.tool_call;
    let kind = tool.kind.as_deref().unwrap_or("other");
    let role = req.role.as_deref();
    let is_execute = kind == "execute";
    let is_write_kind = matches!(kind, "edit" | "delete" | "move") || !tool.diff_paths.is_empty();

    let workspace_root = request_workspace_root(req.scope.as_ref());
    let cwd = request_cwd(req.cwd.as_deref(), workspace_root.as_deref());
    let shell_base = cwd
        .clone()
        .or_else(|| workspace_root.clone())
        .unwrap_or_else(|| absolute_path(Path::new(".")));
    let file_base = workspace_root
        .clone()
        .or_else(|| cwd.clone())
        .unwrap_or_else(|| absolute_path(Path::new(".")));

    let raw_command =
        shell_command_input(&tool.raw_input).filter(|command| !command.trim().is_empty());

    // 1. System invariants.
    if is_execute {
        if let Some(command) = raw_command.as_deref() {
            if shell_git_decision_for_command(command) == ShellGitDecision::Deny {
                return Ok(decision(
                    DecisionOutcome::Deny,
                    DecisionReasonKind::GitWriteRefused,
                ));
            }
        }
    }
    if req.is_application_tool {
        return Ok(allow_policy());
    }
    let git_decision = shell_git_decision(tool);
    if git_decision == ShellGitDecision::Deny {
        return Ok(decision(
            DecisionOutcome::Deny,
            DecisionReasonKind::GitWriteRefused,
        ));
    }
    let git_auto_allow = git_decision == ShellGitDecision::Allow
        && is_execute
        && has_only_safe_shell_keys(&tool.raw_input)
        && raw_command.as_deref().is_some_and(is_plain_git_command);
    let plain_read = is_execute && raw_command.as_deref().is_some_and(is_plain_read_command);
    let plain_write_path = if is_execute {
        raw_command.as_deref().and_then(plain_file_write_path)
    } else {
        None
    };
    let write_scope = effective_write_scope(req.write_scope, role);

    if let Some(file) = plain_write_path.as_deref() {
        if req.policy == PermissionPolicy::ReadOnly
            || write_scope != WriteScopeRule::Standard
            || !can_write_shell_file(file, req.scope.as_ref())
        {
            return Ok(decision(
                DecisionOutcome::Deny,
                DecisionReasonKind::ShellFileWriteRefused,
            ));
        }
    }

    if is_execute || (kind == "other" && raw_command.is_some()) {
        if let Some(command) = raw_command.as_deref() {
            if is_plain_read_command(command) {
                let paths = plain_read_paths(command);
                if paths
                    .iter()
                    .any(|path| path_is_read_protected(path, &shell_base))
                {
                    return Ok(deny_outside());
                }
                if let Some(scope) = req.scope.as_ref().filter(|scope| scope.restrict_reads) {
                    if !read_paths_within_roots(&paths, &shell_base, scope) {
                        return Ok(deny_outside());
                    }
                }
            } else if !git_auto_allow && plain_file_write_path(command).is_none() {
                let paths = extract_command_paths(command);
                if paths
                    .iter()
                    .any(|path| path_is_protected(path, &shell_base))
                {
                    return Ok(deny_outside());
                }
            }
        }
    }

    if !is_write_kind && matches!(kind, "read" | "search") {
        if let Some(scope) = req.scope.as_ref().filter(|scope| scope.restrict_reads) {
            let paths = file_paths(tool);
            if !read_paths_within_roots(&paths, &file_base, scope) {
                return Ok(deny_outside());
            }
        }
    }

    let write_paths = if is_write_kind {
        file_paths(tool)
    } else {
        Vec::new()
    };
    let mut write_outside_writable = false;
    if is_write_kind {
        let resolved_files: Vec<PathBuf> = write_paths
            .iter()
            .map(|raw| resolve_path(&file_base, raw))
            .collect();
        if resolved_files
            .iter()
            .any(|file| is_protected_path(file) || is_protected_path(&physical_path(file)))
        {
            return Ok(deny_outside());
        }
        if let (Some(scope), Some(_)) = (req.scope.as_ref(), workspace_root.as_ref()) {
            let writable_roots = scope_roots(scope);
            let read_only_roots: Vec<PathBuf> = scope
                .read_only
                .iter()
                .filter(|entry| !entry.trim().is_empty())
                .map(|entry| absolute_path(Path::new(entry)))
                .collect();
            if scope.restrict_writes {
                let all_inside = !resolved_files.is_empty()
                    && resolved_files.iter().all(|file| {
                        let physical = physical_path(file);
                        writable_roots.iter().any(|root| {
                            is_inside(root, file) && is_inside(&physical_path(root), &physical)
                        })
                    });
                if !all_inside {
                    return Ok(deny_outside());
                }
            }
            let read_only_hit = resolved_files.iter().any(|file| {
                let physical = physical_path(file);
                read_only_roots
                    .iter()
                    .any(|root| is_inside(root, file) || is_inside(&physical_path(root), &physical))
            });
            if read_only_hit {
                return Ok(deny_outside());
            }
            let outside_lexical = resolved_files
                .iter()
                .any(|file| !writable_roots.iter().any(|root| is_inside(root, file)));
            if outside_lexical {
                write_outside_writable = true;
            } else {
                let outside_physical = resolved_files.iter().any(|file| {
                    let physical = physical_path(file);
                    !writable_roots
                        .iter()
                        .any(|root| is_inside(&physical_path(root), &physical))
                });
                if outside_physical {
                    return Ok(deny_outside());
                }
            }
        }
        match write_scope {
            WriteScopeRule::Standard => {}
            WriteScopeRule::RootOnly => {
                let Some(root) = workspace_root.as_ref() else {
                    return Ok(deny_outside());
                };
                if !files_inside_root(root, &write_paths) {
                    return Ok(deny_outside());
                }
            }
            WriteScopeRule::RootOnlyNoDeleteMove => {
                if matches!(kind, "delete" | "move") {
                    return Ok(deny_policy());
                }
                let Some(root) = workspace_root.as_ref() else {
                    return Ok(deny_policy());
                };
                let Some(scope) = req.scope.as_ref() else {
                    return Ok(deny_policy());
                };
                if write_paths.is_empty() {
                    return Ok(deny_policy());
                }
                if !files_inside_root(root, &write_paths)
                    || !files_inside_writable_roots(scope, &write_paths, root)
                {
                    return Ok(deny_outside());
                }
            }
        }
    }

    let mut conflict_allowed = false;
    if role == Some("conflict-resolver") {
        if git_decision == ShellGitDecision::Allow
            || matches!(kind, "read" | "search" | "think")
            || (is_write_kind && write_scope == WriteScopeRule::RootOnlyNoDeleteMove)
        {
            conflict_allowed = true;
        } else if !is_write_kind {
            return Ok(deny_policy());
        }
    }

    if req.policy == PermissionPolicy::ReadOnly && !conflict_allowed {
        let allowed = matches!(kind, "read" | "search" | "think") || git_auto_allow || plain_read;
        if !allowed {
            return Ok(deny_policy());
        }
    }

    // 2. Restriction rules with deny.
    let matched_rules = collect_matched_rules(
        req,
        raw_command.as_deref(),
        kind,
        workspace_root.as_deref(),
        cwd.as_deref(),
    );
    if let Some(rule) = matched_rules
        .iter()
        .copied()
        .find(|rule| rule.action == RestrictionAction::Deny)
    {
        return Ok(rule_decision(rule));
    }

    // 3. Native execute redirect to run_command before ask rules.
    if req.redirect_commands && is_execute {
        let native_exception = git_auto_allow || plain_read || plain_write_path.is_some();
        if !native_exception {
            return Ok(decision(
                DecisionOutcome::Deny,
                DecisionReasonKind::ShellRoutingRedirect,
            ));
        }
    }

    // 4. Restriction rules with ask (even under allow-all).
    if let Some(rule) = matched_rules
        .iter()
        .copied()
        .find(|rule| rule.action == RestrictionAction::Ask)
    {
        return Ok(rule_decision(rule));
    }

    // 5. Standard session policy and safe native exceptions.
    if conflict_allowed {
        return Ok(allow_policy());
    }
    if git_auto_allow || plain_read {
        return Ok(allow_policy());
    }
    if plain_write_path.is_some() {
        return Ok(if req.policy == PermissionPolicy::Ask {
            ask_policy()
        } else {
            allow_policy()
        });
    }
    if req.policy == PermissionPolicy::ReadOnly {
        return Ok(if matches!(kind, "read" | "search" | "think") {
            allow_policy()
        } else {
            deny_policy()
        });
    }
    if is_write_kind && write_outside_writable {
        return Ok(ask_outside());
    }
    match req.policy {
        PermissionPolicy::AllowAll => Ok(allow_policy()),
        PermissionPolicy::AllowEdits => {
            if matches!(kind, "read" | "search" | "edit" | "think") {
                Ok(allow_policy())
            } else {
                Ok(ask_policy())
            }
        }
        PermissionPolicy::Ask => Ok(ask_policy()),
        PermissionPolicy::ReadOnly => Ok(if matches!(kind, "read" | "search" | "think") {
            allow_policy()
        } else {
            deny_policy()
        }),
    }
}

fn fs_rule_matches_paths<'a>(
    rules: &'a [RestrictionRule],
    operation: FsOperationKind,
    candidates: &[String],
) -> Vec<&'a RestrictionRule> {
    let kind = match operation {
        FsOperationKind::Read => RestrictionKind::ReadFile,
        FsOperationKind::Write => RestrictionKind::WriteFile,
    };
    rules
        .iter()
        .filter(|rule| rule.kind == kind && file_rule_matches(rule, candidates))
        .collect()
}

/// Evaluates an ACP filesystem operation (`fs/read_text_file`,
/// `fs/write_text_file`) with the same restriction priority.
pub fn evaluate_fs_operation(req: &EvaluateFsRequest) -> CommandsResult<EvaluationDecision> {
    let role = req.role.as_deref();
    let workspace_root = request_workspace_root(req.scope.as_ref());
    let current_dir = std::env::current_dir()
        .map(|path| to_host_path(&path))
        .unwrap_or_else(|_| PathBuf::from("."));
    let base = workspace_root.clone().unwrap_or(current_dir);
    let target = resolve_path(&base, &req.path);
    let physical = physical_path(&target);
    let is_write = req.operation == FsOperationKind::Write;
    let write_scope = effective_write_scope(req.write_scope, role);

    // 1. System invariants.
    if !is_write {
        if let Some(scope) = req.scope.as_ref().filter(|scope| scope.restrict_reads) {
            if !path_within_roots(&read_roots(scope), &target) {
                return Ok(deny_outside());
            }
        }
    }
    if is_write && (is_protected_path(&target) || is_protected_path(&physical)) {
        return Ok(deny_outside());
    }

    let mut write_outside_writable = false;
    if is_write {
        if req.policy == PermissionPolicy::ReadOnly {
            return Ok(deny_policy());
        }
        if let Some(root0) = workspace_root.as_ref() {
            if matches!(
                write_scope,
                WriteScopeRule::RootOnly | WriteScopeRule::RootOnlyNoDeleteMove
            ) {
                let root_physical = physical_path(root0);
                if !is_inside(root0, &target) || !is_inside(&root_physical, &physical) {
                    return Ok(deny_outside());
                }
            }
        }
        if let (Some(scope), Some(_)) = (req.scope.as_ref(), workspace_root.as_ref()) {
            let writable_roots = scope_roots(scope);
            let read_only_roots: Vec<PathBuf> = scope
                .read_only
                .iter()
                .filter(|entry| !entry.trim().is_empty())
                .map(|entry| absolute_path(Path::new(entry)))
                .collect();
            if scope.restrict_writes {
                let inside = writable_roots.iter().any(|root| {
                    is_inside(root, &target) && is_inside(&physical_path(root), &physical)
                });
                if !inside {
                    return Ok(deny_outside());
                }
            }
            let read_only_hit = read_only_roots
                .iter()
                .any(|root| is_inside(root, &target) || is_inside(&physical_path(root), &physical));
            if read_only_hit {
                return Ok(deny_outside());
            }
            if !writable_roots.iter().any(|root| is_inside(root, &target)) {
                write_outside_writable = true;
            } else if !writable_roots
                .iter()
                .any(|root| is_inside(&physical_path(root), &physical))
            {
                return Ok(deny_outside());
            }
        }
    }

    // 2-4. Restriction rules: deny wins, then ask.
    let fallback_root = base.as_path();
    let candidates = path_candidates(
        &target,
        Some(workspace_root.as_deref().unwrap_or(fallback_root)),
        Some(workspace_root.as_deref().unwrap_or(fallback_root)),
    );
    let matched_rules = fs_rule_matches_paths(&req.rules, req.operation, &candidates);
    if let Some(rule) = matched_rules
        .iter()
        .copied()
        .find(|rule| rule.action == RestrictionAction::Deny)
    {
        return Ok(rule_decision(rule));
    }
    if let Some(rule) = matched_rules
        .iter()
        .copied()
        .find(|rule| rule.action == RestrictionAction::Ask)
    {
        return Ok(rule_decision(rule));
    }

    // 5. Standard session policy.
    if !is_write {
        return Ok(match req.policy {
            PermissionPolicy::Ask => ask_policy(),
            PermissionPolicy::ReadOnly
            | PermissionPolicy::AllowEdits
            | PermissionPolicy::AllowAll => allow_policy(),
        });
    }
    if write_outside_writable {
        return Ok(ask_outside());
    }
    Ok(match req.policy {
        PermissionPolicy::Ask => ask_policy(),
        PermissionPolicy::ReadOnly => deny_policy(),
        PermissionPolicy::AllowEdits | PermissionPolicy::AllowAll => allow_policy(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        EvaluateFsRequest, EvaluatePermissionRequest, FsOperationKind, PermissionPolicy,
        RestrictionAction, RestrictionKind, RestrictionMatchMode, RestrictionRule, ToolCallContext,
    };
    use serde_json::json;
    use std::path::Path;

    fn rule(
        id: &str,
        kind: RestrictionKind,
        pattern: &str,
        match_mode: RestrictionMatchMode,
        action: RestrictionAction,
    ) -> RestrictionRule {
        RestrictionRule {
            id: id.to_string(),
            kind,
            pattern: pattern.to_string(),
            match_mode,
            action,
            title: format!("Rule {id}"),
        }
    }

    fn read_rule(id: &str, pattern: &str, action: RestrictionAction) -> RestrictionRule {
        rule(
            id,
            RestrictionKind::ReadFile,
            pattern,
            RestrictionMatchMode::Glob,
            action,
        )
    }

    fn write_rule(id: &str, pattern: &str, action: RestrictionAction) -> RestrictionRule {
        rule(
            id,
            RestrictionKind::WriteFile,
            pattern,
            RestrictionMatchMode::Glob,
            action,
        )
    }

    fn command_rule(
        id: &str,
        pattern: &str,
        match_mode: RestrictionMatchMode,
        action: RestrictionAction,
    ) -> RestrictionRule {
        rule(id, RestrictionKind::Command, pattern, match_mode, action)
    }

    fn execute_tool(command: &str) -> ToolCallContext {
        ToolCallContext {
            kind: Some("execute".to_string()),
            title: Some("Shell command".to_string()),
            raw_input: json!({ "command": command }),
            locations: Vec::new(),
            diff_paths: Vec::new(),
        }
    }

    fn read_tool(path: &str) -> ToolCallContext {
        ToolCallContext {
            kind: Some("read".to_string()),
            title: Some("Read file".to_string()),
            raw_input: json!({ "file_path": path }),
            locations: vec![path.to_string()],
            diff_paths: Vec::new(),
        }
    }

    fn write_tool(kind: &str, path: &str) -> ToolCallContext {
        ToolCallContext {
            kind: Some(kind.to_string()),
            title: Some("Edit file".to_string()),
            raw_input: json!({}),
            locations: vec![path.to_string()],
            diff_paths: if kind == "edit" {
                vec![path.to_string()]
            } else {
                Vec::new()
            },
        }
    }

    fn permission_request(
        policy: PermissionPolicy,
        tool_call: ToolCallContext,
        rules: Vec<RestrictionRule>,
    ) -> EvaluatePermissionRequest {
        EvaluatePermissionRequest {
            policy,
            tool_call,
            scope: None,
            role: None,
            redirect_commands: false,
            is_application_tool: false,
            rules,
            cwd: None,
            write_scope: None,
        }
    }

    fn fs_request(
        policy: PermissionPolicy,
        operation: FsOperationKind,
        path: &str,
        scope: Option<FolderScope>,
        rules: Vec<RestrictionRule>,
    ) -> EvaluateFsRequest {
        EvaluateFsRequest {
            policy,
            operation,
            path: path.to_string(),
            scope,
            role: None,
            rules,
            write_scope: None,
        }
    }

    fn scope(writable: &[&Path]) -> FolderScope {
        FolderScope {
            root: None,
            writable: writable
                .iter()
                .map(|path| path.to_string_lossy().to_string())
                .collect(),
            read_only: Vec::new(),
            restrict_writes: false,
            restrict_reads: false,
        }
    }

    #[test]
    fn plain_read_commands_hit_read_file_rules_before_auto_allow() {
        for command in ["cat .env", "rg secret .env"] {
            for redirect in [false, true] {
                let mut request = permission_request(
                    PermissionPolicy::AllowAll,
                    execute_tool(command),
                    vec![read_rule("r1", ".env", RestrictionAction::Ask)],
                );
                request.redirect_commands = redirect;
                let decision = evaluate_permission(&request).unwrap();
                assert_eq!(decision.outcome, DecisionOutcome::Ask, "{command}");
                assert_eq!(decision.reason_kind, DecisionReasonKind::RestrictionRule);
                let matched = decision.matched_rule.expect("matched rule");
                assert_eq!(matched.id, "r1");
                assert_eq!(matched.kind, RestrictionKind::ReadFile);
                assert_eq!(matched.action, RestrictionAction::Ask);
            }
        }
    }

    #[test]
    fn plain_read_deny_rule_denies_under_allow_all() {
        let request = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool("cat .env"),
            vec![read_rule("r1", ".env", RestrictionAction::Deny)],
        );
        let decision = evaluate_permission(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(decision.reason_kind, DecisionReasonKind::RestrictionRule);
        assert_eq!(
            decision.matched_rule.expect("rule").action,
            RestrictionAction::Deny
        );
    }

    #[test]
    fn arbitrary_run_command_paths_resolve_against_actual_cwd() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let server = root.join("server");
        fs::create_dir_all(&server).unwrap();

        let mut request = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool("node -e \"require('fs').readFileSync('../.env')\""),
            vec![read_rule("env", ".env", RestrictionAction::Ask)],
        );
        request.scope = Some(scope(&[root]));
        request.cwd = Some(server.to_string_lossy().to_string());
        let decision = evaluate_permission(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Ask);
        assert_eq!(decision.matched_rule.expect("matched env rule").id, "env");

        let mut request = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool("echo x >> migrations/001.sql"),
            vec![write_rule(
                "migrations",
                "migrations/**",
                RestrictionAction::Ask,
            )],
        );
        request.scope = Some(scope(&[root]));
        request.cwd = Some(server.to_string_lossy().to_string());
        let decision = evaluate_permission(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Ask);
        let matched = decision.matched_rule.expect("matched migration rule");
        assert_eq!(matched.id, "migrations");
        assert_eq!(matched.kind, RestrictionKind::WriteFile);

        let mut workspace_relative = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool("echo x >> migrations/001.sql"),
            vec![write_rule(
                "migrations-nested",
                "server/migrations/**",
                RestrictionAction::Ask,
            )],
        );
        workspace_relative.scope = Some(scope(&[root]));
        workspace_relative.cwd = Some(server.to_string_lossy().to_string());
        let decision = evaluate_permission(&workspace_relative).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Ask);
        assert_eq!(decision.reason_kind, DecisionReasonKind::RestrictionRule);
    }

    #[test]
    fn redirect_returns_shell_routing_before_ask_but_after_deny() {
        let ask_rule = command_rule(
            "npm-test",
            "npm test",
            RestrictionMatchMode::Substring,
            RestrictionAction::Ask,
        );
        let mut native = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool("npm test --workspace server"),
            vec![ask_rule.clone()],
        );
        native.redirect_commands = true;
        let decision = evaluate_permission(&native).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(
            decision.reason_kind,
            DecisionReasonKind::ShellRoutingRedirect
        );
        assert!(decision.matched_rule.is_none());

        let mut run_command = native.clone();
        run_command.redirect_commands = false;
        let decision = evaluate_permission(&run_command).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Ask);
        assert_eq!(decision.reason_kind, DecisionReasonKind::RestrictionRule);
        assert_eq!(decision.matched_rule.expect("rule").id, "npm-test");

        let deny_rule = command_rule(
            "npm-deny",
            "npm test",
            RestrictionMatchMode::Substring,
            RestrictionAction::Deny,
        );
        let mut denied_native = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool("npm test --workspace server"),
            vec![deny_rule],
        );
        denied_native.redirect_commands = true;
        let decision = evaluate_permission(&denied_native).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(decision.reason_kind, DecisionReasonKind::RestrictionRule);
        assert_eq!(decision.matched_rule.expect("rule").id, "npm-deny");
    }

    #[test]
    fn allow_all_stops_on_ask_and_deny_wins_over_ask() {
        let ask = command_rule(
            "ask",
            "deploy prod",
            RestrictionMatchMode::Substring,
            RestrictionAction::Ask,
        );
        let deny = command_rule(
            "deny",
            "deploy",
            RestrictionMatchMode::Substring,
            RestrictionAction::Deny,
        );
        let request = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool("npm run DEPLOY PROD"),
            vec![ask.clone()],
        );
        let decision = evaluate_permission(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Ask);
        assert_eq!(decision.reason_kind, DecisionReasonKind::RestrictionRule);

        let request = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool("npm run deploy prod"),
            vec![ask, deny],
        );
        let decision = evaluate_permission(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(decision.reason_kind, DecisionReasonKind::RestrictionRule);
        assert_eq!(decision.matched_rule.expect("deny").id, "deny");
    }

    #[test]
    fn command_regex_rules_match_and_invalid_regex_is_ignored() {
        let regex = command_rule(
            "rm",
            r"rm\s+-rf",
            RestrictionMatchMode::Regex,
            RestrictionAction::Ask,
        );
        let request = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool("sudo rm -rf build"),
            vec![regex],
        );
        assert_eq!(
            evaluate_permission(&request).unwrap().outcome,
            DecisionOutcome::Ask
        );
        let invalid = command_rule(
            "bad",
            "[",
            RestrictionMatchMode::Regex,
            RestrictionAction::Deny,
        );
        let request = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool("npm test"),
            vec![invalid],
        );
        assert_eq!(
            evaluate_permission(&request).unwrap().outcome,
            DecisionOutcome::Allow
        );
    }

    #[test]
    fn git_writes_are_refused_for_every_policy_and_role() {
        for policy in [
            PermissionPolicy::Ask,
            PermissionPolicy::AllowEdits,
            PermissionPolicy::AllowAll,
            PermissionPolicy::ReadOnly,
        ] {
            for role in [None, Some("executor"), Some("conflict-resolver")] {
                for command in [
                    "git commit -m x",
                    "git push",
                    "git reset --hard",
                    "git -C \"some repo\" commit",
                    "powershell -Command \"git commit -m x\"",
                ] {
                    let mut request = permission_request(policy, execute_tool(command), Vec::new());
                    request.role = role.map(str::to_string);
                    let decision = evaluate_permission(&request).unwrap();
                    assert_eq!(decision.outcome, DecisionOutcome::Deny, "{command}");
                    assert_eq!(
                        decision.reason_kind,
                        DecisionReasonKind::GitWriteRefused,
                        "{command}"
                    );
                }
                let request = permission_request(policy, execute_tool("git status"), Vec::new());
                let decision = evaluate_permission(&request).unwrap();
                assert_eq!(
                    decision.outcome,
                    DecisionOutcome::Allow,
                    "read-only git status"
                );
            }
        }
        let request = permission_request(
            PermissionPolicy::AllowAll,
            ToolCallContext {
                kind: Some("execute".to_string()),
                title: Some("mcp__plangent__git_action".to_string()),
                raw_input: json!({ "command": "git commit -m bad" }),
                locations: Vec::new(),
                diff_paths: Vec::new(),
            },
            Vec::new(),
        );
        assert_eq!(
            evaluate_permission(&request).unwrap().reason_kind,
            DecisionReasonKind::GitWriteRefused
        );
    }

    #[test]
    fn application_tools_pass_every_policy() {
        let base = EvaluatePermissionRequest {
            policy: PermissionPolicy::ReadOnly,
            tool_call: ToolCallContext {
                kind: Some("other".to_string()),
                title: Some("mcp__plangent__complete_step".to_string()),
                raw_input: json!({ "summary": "done" }),
                locations: Vec::new(),
                diff_paths: Vec::new(),
            },
            scope: None,
            role: None,
            redirect_commands: true,
            is_application_tool: true,
            rules: vec![command_rule(
                "block",
                "complete_step",
                RestrictionMatchMode::Substring,
                RestrictionAction::Deny,
            )],
            cwd: None,
            write_scope: None,
        };
        for policy in [
            PermissionPolicy::ReadOnly,
            PermissionPolicy::Ask,
            PermissionPolicy::AllowEdits,
            PermissionPolicy::AllowAll,
        ] {
            let mut request = base.clone();
            request.policy = policy;
            assert_eq!(
                evaluate_permission(&request).unwrap().outcome,
                DecisionOutcome::Allow,
                "{policy:?}"
            );
        }
    }

    #[test]
    fn non_plain_native_execute_is_redirected_before_policy() {
        for policy in [
            PermissionPolicy::Ask,
            PermissionPolicy::AllowEdits,
            PermissionPolicy::AllowAll,
        ] {
            let mut request = permission_request(policy, execute_tool("npm test"), Vec::new());
            request.redirect_commands = true;
            let decision = evaluate_permission(&request).unwrap();
            assert_eq!(decision.outcome, DecisionOutcome::Deny, "{policy:?}");
            assert_eq!(
                decision.reason_kind,
                DecisionReasonKind::ShellRoutingRedirect
            );
        }
        let mut read_only = permission_request(
            PermissionPolicy::ReadOnly,
            execute_tool("npm test"),
            Vec::new(),
        );
        read_only.redirect_commands = true;
        let decision = evaluate_permission(&read_only).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(decision.reason_kind, DecisionReasonKind::Policy);
        let request = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool("git status"),
            Vec::new(),
        );
        let mut native = request;
        native.redirect_commands = true;
        assert_eq!(
            evaluate_permission(&native).unwrap().outcome,
            DecisionOutcome::Allow
        );
        let mut native_plain_read = permission_request(
            PermissionPolicy::ReadOnly,
            execute_tool("cat README.md"),
            Vec::new(),
        );
        native_plain_read.redirect_commands = true;
        assert_eq!(
            evaluate_permission(&native_plain_read).unwrap().outcome,
            DecisionOutcome::Allow
        );

        // OpenCode / Codex / Claude / Qwen / Antigravity include benign cwd/workdir/metadata
        // keys alongside read-only Git commands, which must still auto-allow.
        for raw_input in [
            json!({
                "command": "git -C D:\\projects\\Plangent log -8 --oneline --decorate --date=short --pretty='%h %ad %s'",
                "workdir": "D:\\projects\\Plangent",
                "description": "Recent commits"
            }),
            json!({
                "command": "git -C D:\\projects\\Plangent tag --sort=-creatordate | Select-Object -First 5",
                "cwd": "D:\\projects\\Plangent"
            }),
            json!({
                "command": "git grep -n \"\\.agents|\\.codex\" server/",
                "directory": "D:\\projects\\Plangent"
            }),
        ] {
            let mut request = permission_request(
                PermissionPolicy::AllowAll,
                ToolCallContext {
                    kind: Some("execute".to_string()),
                    title: Some("Git inspect".to_string()),
                    raw_input,
                    locations: Vec::new(),
                    diff_paths: Vec::new(),
                },
                Vec::new(),
            );
            request.redirect_commands = true;
            assert_eq!(
                evaluate_permission(&request).unwrap().outcome,
                DecisionOutcome::Allow
            );
        }

        // Reading exported skills under `.agents` / `.codex` via shell plain reads is allowed
        // (matching native file reads), while writes and `.git`/`.aws` shell reads remain blocked.
        for command in [
            "Get-Content -LiteralPath 'D:/projects/repo/.agents/skills/lib-architecture/SKILL.md' -Encoding utf8",
            "cat .codex/skills/lib-architecture/SKILL.md",
            "rg --files --encoding utf-8 'D:/projects/repo/.agents/skills'",
        ] {
            let mut request =
                permission_request(PermissionPolicy::AllowAll, execute_tool(command), Vec::new());
            request.redirect_commands = true;
            assert_eq!(
                evaluate_permission(&request).unwrap().outcome,
                DecisionOutcome::Allow,
                "{command}"
            );
        }
        for command in [
            "cat .git/config",
            "cat .aws/credentials",
            "rm -rf .agents/skills/lib-architecture",
            "echo x > .codex/config.toml",
        ] {
            let request = permission_request(
                PermissionPolicy::AllowAll,
                execute_tool(command),
                Vec::new(),
            );
            let decision = evaluate_permission(&request).unwrap();
            assert_eq!(decision.outcome, DecisionOutcome::Deny, "{command}");
            assert_eq!(
                decision.reason_kind,
                DecisionReasonKind::OutsideScope,
                "{command}"
            );
        }
    }

    #[test]
    fn read_only_policy_allows_only_reads_and_plain_reads() {
        assert_eq!(
            evaluate_permission(&permission_request(
                PermissionPolicy::ReadOnly,
                write_tool("edit", "src/a.ts"),
                Vec::new()
            ))
            .unwrap()
            .outcome,
            DecisionOutcome::Deny
        );
        assert_eq!(
            evaluate_permission(&permission_request(
                PermissionPolicy::ReadOnly,
                execute_tool("npm test"),
                Vec::new()
            ))
            .unwrap()
            .outcome,
            DecisionOutcome::Deny
        );
        assert_eq!(
            evaluate_permission(&permission_request(
                PermissionPolicy::ReadOnly,
                read_tool("src/a.ts"),
                Vec::new()
            ))
            .unwrap()
            .outcome,
            DecisionOutcome::Allow
        );
        assert_eq!(
            evaluate_permission(&permission_request(
                PermissionPolicy::ReadOnly,
                execute_tool("cat README.md"),
                Vec::new()
            ))
            .unwrap()
            .outcome,
            DecisionOutcome::Allow
        );
    }

    #[test]
    fn write_rules_match_touched_paths_and_allow_edits_behavior() {
        let request = permission_request(
            PermissionPolicy::AllowAll,
            write_tool("edit", "migrations/001.sql"),
            vec![write_rule("mig", "migrations/**", RestrictionAction::Ask)],
        );
        let decision = evaluate_permission(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Ask);
        assert_eq!(decision.reason_kind, DecisionReasonKind::RestrictionRule);

        let request = permission_request(
            PermissionPolicy::AllowAll,
            write_tool("edit", "migrations/001.sql"),
            vec![read_rule("env", ".env", RestrictionAction::Deny)],
        );
        assert_eq!(
            evaluate_permission(&request).unwrap().outcome,
            DecisionOutcome::Allow,
            "read_file rules do not block writes"
        );

        assert_eq!(
            evaluate_permission(&permission_request(
                PermissionPolicy::AllowEdits,
                write_tool("delete", "src/a.ts"),
                Vec::new()
            ))
            .unwrap()
            .outcome,
            DecisionOutcome::Ask
        );
        assert_eq!(
            evaluate_permission(&permission_request(
                PermissionPolicy::AllowAll,
                write_tool("delete", "src/a.ts"),
                Vec::new()
            ))
            .unwrap()
            .outcome,
            DecisionOutcome::Allow
        );
    }

    #[test]
    fn native_read_rules_check_locations_and_raw_input() {
        let request = permission_request(
            PermissionPolicy::AllowAll,
            read_tool(".env"),
            vec![read_rule("env", ".env", RestrictionAction::Ask)],
        );
        let decision = evaluate_permission(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Ask);
        assert_eq!(decision.reason_kind, DecisionReasonKind::RestrictionRule);

        let tool = ToolCallContext {
            kind: Some("search".to_string()),
            title: Some("Search".to_string()),
            raw_input: json!({ "pattern": "secret", "path": ".aws" }),
            locations: Vec::new(),
            diff_paths: Vec::new(),
        };
        let request = permission_request(
            PermissionPolicy::AllowAll,
            tool,
            vec![read_rule("aws", ".aws/**", RestrictionAction::Deny)],
        );
        let decision = evaluate_permission(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(decision.reason_kind, DecisionReasonKind::RestrictionRule);
    }

    #[test]
    fn extensionless_redirection_targets_match_write_rules() {
        let mut request = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool("echo x > Makefile"),
            vec![write_rule("makefile", "Makefile", RestrictionAction::Ask)],
        );
        request.scope = None;
        let decision = evaluate_permission(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Ask);
        assert_eq!(decision.reason_kind, DecisionReasonKind::RestrictionRule);
        assert_eq!(decision.matched_rule.expect("rule").id, "makefile");
    }

    #[test]
    fn session_root_is_separate_from_writable_roots_and_search_scopes_intersect_rules() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fs::create_dir_all(root.join("secrets")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        let root_scope = FolderScope {
            root: Some(root.to_string_lossy().to_string()),
            writable: Vec::new(),
            read_only: Vec::new(),
            restrict_writes: true,
            restrict_reads: false,
        };
        let secrets_rule = read_rule("secrets", "secrets/**", RestrictionAction::Ask);

        let fs_req = fs_request(
            PermissionPolicy::AllowAll,
            FsOperationKind::Read,
            "secrets/token.txt",
            Some(root_scope.clone()),
            vec![secrets_rule.clone()],
        );
        let decision = evaluate_fs_operation(&fs_req).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Ask);
        assert_eq!(decision.matched_rule.expect("fs rule").id, "secrets");

        for (path_value, expected) in [
            (
                json!({ "pattern": "secret", "path": "secrets" }),
                DecisionOutcome::Ask,
            ),
            (json!({ "pattern": "secret" }), DecisionOutcome::Ask),
            (
                json!({ "pattern": "secret", "path": "src" }),
                DecisionOutcome::Allow,
            ),
        ] {
            let mut search = permission_request(
                PermissionPolicy::AllowAll,
                ToolCallContext {
                    kind: Some("search".to_string()),
                    title: Some("Search".to_string()),
                    raw_input: path_value.clone(),
                    locations: Vec::new(),
                    diff_paths: Vec::new(),
                },
                vec![secrets_rule.clone()],
            );
            search.scope = Some(root_scope.clone());
            assert_eq!(
                evaluate_permission(&search).unwrap().outcome,
                expected,
                "{path_value}"
            );
        }

        let mut plain_rg = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool("rg secret ."),
            vec![secrets_rule],
        );
        plain_rg.scope = Some(root_scope);
        assert_eq!(
            evaluate_permission(&plain_rg).unwrap().outcome,
            DecisionOutcome::Ask
        );
    }

    #[test]
    fn folder_scope_and_symlink_escapes_are_blocked() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let other = directory
            .path()
            .parent()
            .unwrap()
            .join("plangent-outside-test");
        let _ = fs::create_dir_all(&other);
        let scope = scope(&[root]);

        let inside_edit = permission_request(
            PermissionPolicy::AllowAll,
            write_tool("edit", &root.join("src/a.ts").to_string_lossy()),
            Vec::new(),
        );
        let mut inside_edit = inside_edit;
        inside_edit.scope = Some(scope.clone());
        assert_eq!(
            evaluate_permission(&inside_edit).unwrap().outcome,
            DecisionOutcome::Allow
        );

        let mut outside_edit = inside_edit.clone();
        outside_edit.tool_call.locations = vec![other.join("a.ts").to_string_lossy().to_string()];
        outside_edit.tool_call.diff_paths = vec![other.join("a.ts").to_string_lossy().to_string()];
        let decision = evaluate_permission(&outside_edit).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Ask);
        assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

        let mut read_only_scope = scope.clone();
        read_only_scope.read_only = vec![root.join("docs").to_string_lossy().to_string()];
        let mut docs_edit = inside_edit.clone();
        docs_edit.scope = Some(read_only_scope);
        docs_edit.tool_call.locations = vec!["docs/a.md".to_string()];
        docs_edit.tool_call.diff_paths = vec!["docs/a.md".to_string()];
        let decision = evaluate_permission(&docs_edit).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

        let mut restricted = scope.clone();
        restricted.restrict_writes = true;
        let mut restricted_edit = inside_edit.clone();
        restricted_edit.scope = Some(restricted);
        restricted_edit.tool_call.locations =
            vec![other.join("a.ts").to_string_lossy().to_string()];
        restricted_edit.tool_call.diff_paths =
            vec![other.join("a.ts").to_string_lossy().to_string()];
        assert_eq!(
            evaluate_permission(&restricted_edit).unwrap().outcome,
            DecisionOutcome::Deny
        );

        let link = root.join("escape");
        if try_symlink_dir(&other, &link) {
            let mut escape = inside_edit.clone();
            let file = link.join("new.ts").to_string_lossy().to_string();
            escape.tool_call.locations = vec![file.clone()];
            escape.tool_call.diff_paths = vec![file];
            let decision = evaluate_permission(&escape).unwrap();
            assert_eq!(decision.outcome, DecisionOutcome::Deny);
            assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

            let mut native_plain_write = permission_request(
                PermissionPolicy::AllowAll,
                execute_tool(&format!(
                    "Set-Content -LiteralPath '{}' -Value 'text'",
                    link.join("out.txt").to_string_lossy()
                )),
                Vec::new(),
            );
            native_plain_write.scope = Some(scope.clone());
            native_plain_write.redirect_commands = true;
            let decision = evaluate_permission(&native_plain_write).unwrap();
            assert_eq!(decision.outcome, DecisionOutcome::Deny);
            assert_eq!(
                decision.reason_kind,
                DecisionReasonKind::ShellFileWriteRefused
            );
        }
        let _ = fs::remove_dir_all(&other);
    }

    #[test]
    fn symlink_bypassing_glob_mask_is_still_matched() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let github = root.join(".github");
        fs::create_dir_all(github.join("workflows")).unwrap();
        fs::write(github.join("workflows/ci.yml"), "name: ci").unwrap();
        let link = root.join("alias");
        if !try_symlink_dir(&github, &link) {
            return;
        }
        let mut request = permission_request(
            PermissionPolicy::AllowAll,
            read_tool(&link.join("workflows/ci.yml").to_string_lossy()),
            vec![read_rule(
                "workflows",
                ".github/workflows/**",
                RestrictionAction::Ask,
            )],
        );
        request.scope = Some(scope(&[root]));
        let decision = evaluate_permission(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Ask);
        assert_eq!(decision.reason_kind, DecisionReasonKind::RestrictionRule);
        assert_eq!(decision.matched_rule.expect("rule").id, "workflows");
    }

    #[test]
    fn plain_file_writes_respect_policy_protection_and_scope() {
        let root = std::env::current_dir().unwrap();
        let file = root.join("sample file.txt");
        let file_text = file.to_string_lossy().to_string();
        let mut request_scope = scope(&[root.as_path()]);
        request_scope.read_only = vec![root.join("docs").to_string_lossy().to_string()];
        let write = |command: String| {
            permission_request(
                PermissionPolicy::AllowEdits,
                execute_tool(&command),
                Vec::new(),
            )
        };

        for command in [
            format!("New-Item -Path '{file_text}' -ItemType File"),
            format!("Set-Content -LiteralPath '{file_text}' -Value 'updated' -Encoding utf8"),
            format!("Add-Content -LiteralPath '{file_text}' -Value 'more'"),
        ] {
            let mut allow_edits = write(command.clone());
            allow_edits.scope = Some(request_scope.clone());
            allow_edits.redirect_commands = true;
            assert_eq!(
                evaluate_permission(&allow_edits).unwrap().outcome,
                DecisionOutcome::Allow,
                "{command}"
            );
            let mut ask = allow_edits.clone();
            ask.policy = PermissionPolicy::Ask;
            assert_eq!(
                evaluate_permission(&ask).unwrap().outcome,
                DecisionOutcome::Ask,
                "{command}"
            );
            let mut read_only = allow_edits.clone();
            read_only.policy = PermissionPolicy::ReadOnly;
            let decision = evaluate_permission(&read_only).unwrap();
            assert_eq!(decision.outcome, DecisionOutcome::Deny, "{command}");
            assert_eq!(
                decision.reason_kind,
                DecisionReasonKind::ShellFileWriteRefused
            );
        }

        for target in [
            "relative.txt".to_string(),
            root.join(".git/config").to_string_lossy().to_string(),
            root.join(".agents/skill.md").to_string_lossy().to_string(),
            root.join("docs/file.txt").to_string_lossy().to_string(),
            root.parent()
                .unwrap()
                .join("outside.txt")
                .to_string_lossy()
                .to_string(),
        ] {
            let mut request = permission_request(
                PermissionPolicy::AllowAll,
                execute_tool(&format!(
                    "Set-Content -LiteralPath '{target}' -Value 'text'"
                )),
                Vec::new(),
            );
            request.scope = Some(request_scope.clone());
            request.redirect_commands = true;
            let decision = evaluate_permission(&request).unwrap();
            assert_eq!(decision.outcome, DecisionOutcome::Deny, "{target}");
            assert_eq!(
                decision.reason_kind,
                DecisionReasonKind::ShellFileWriteRefused
            );
        }

        for command in [
            format!("Set-Content -LiteralPath '{file_text}' -Value 'text'; npm test"),
            format!("Set-Content -LiteralPath '{file_text}' -Value (Get-Content source.txt)"),
            "npm test".to_string(),
        ] {
            let mut request = permission_request(
                PermissionPolicy::AllowAll,
                execute_tool(&command),
                Vec::new(),
            );
            request.scope = Some(request_scope.clone());
            request.redirect_commands = true;
            assert_eq!(
                evaluate_permission(&request).unwrap().outcome,
                DecisionOutcome::Deny,
                "{command}"
            );
        }
    }

    #[test]
    fn conflict_resolver_and_code_fixer_respect_scope_and_roles() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let readonly = root.join("readonly");
        fs::create_dir_all(&readonly).unwrap();
        let resolver_scope = FolderScope {
            root: None,
            writable: vec![root.to_string_lossy().to_string()],
            read_only: vec![readonly.to_string_lossy().to_string()],
            restrict_writes: false,
            restrict_reads: false,
        };
        let edit = |path: &str| {
            let mut request = permission_request(
                PermissionPolicy::AllowEdits,
                write_tool("edit", path),
                Vec::new(),
            );
            request.scope = Some(resolver_scope.clone());
            request.role = Some("conflict-resolver".to_string());
            request
        };
        for path in ["a.txt", "b.txt", "c.txt", "../outside.ts", "readonly/x.ts"] {
            let expected = if path.contains("..") || path.starts_with("readonly") {
                DecisionOutcome::Deny
            } else {
                DecisionOutcome::Allow
            };
            assert_eq!(
                evaluate_permission(&edit(path)).unwrap().outcome,
                expected,
                "{path}"
            );
        }
        let mut restricted = edit("c.txt");
        restricted.rules = vec![write_rule("c", "c.txt", RestrictionAction::Ask)];
        assert_eq!(
            evaluate_permission(&restricted).unwrap().outcome,
            DecisionOutcome::Ask
        );
        let mut delete = edit("a.txt");
        delete.tool_call.kind = Some("delete".to_string());
        delete.tool_call.diff_paths.clear();
        assert_eq!(
            evaluate_permission(&delete).unwrap().outcome,
            DecisionOutcome::Deny
        );
        let mut read = permission_request(PermissionPolicy::Ask, read_tool("a.txt"), Vec::new());
        read.role = Some("conflict-resolver".to_string());
        assert_eq!(
            evaluate_permission(&read).unwrap().outcome,
            DecisionOutcome::Allow
        );

        let fs_call = |operation: FsOperationKind, path: &str| {
            let mut request = fs_request(
                PermissionPolicy::AllowEdits,
                operation,
                path,
                Some(resolver_scope.clone()),
                Vec::new(),
            );
            request.role = Some("conflict-resolver".to_string());
            request
        };
        for (operation, path, expected) in [
            (FsOperationKind::Write, "a.txt", DecisionOutcome::Allow),
            (FsOperationKind::Write, "c.txt", DecisionOutcome::Allow),
            (
                FsOperationKind::Write,
                "../outside.ts",
                DecisionOutcome::Deny,
            ),
            (
                FsOperationKind::Write,
                "readonly/x.ts",
                DecisionOutcome::Deny,
            ),
            (FsOperationKind::Read, "c.txt", DecisionOutcome::Allow),
        ] {
            assert_eq!(
                evaluate_fs_operation(&fs_call(operation, path))
                    .unwrap()
                    .outcome,
                expected,
                "{path}"
            );
        }

        let fixer_scope = scope(&[root]);
        let mut fixer_out = permission_request(
            PermissionPolicy::AllowAll,
            write_tool("edit", "../outside.ts"),
            Vec::new(),
        );
        fixer_out.scope = Some(fixer_scope.clone());
        fixer_out.role = Some("code-fixer".to_string());
        assert_eq!(
            evaluate_permission(&fixer_out).unwrap().outcome,
            DecisionOutcome::Deny
        );
        let mut fixer_in = permission_request(
            PermissionPolicy::AllowAll,
            write_tool("edit", "code.ts"),
            Vec::new(),
        );
        fixer_in.scope = Some(fixer_scope);
        fixer_in.role = Some("code-fixer".to_string());
        assert_eq!(
            evaluate_permission(&fixer_in).unwrap().outcome,
            DecisionOutcome::Allow
        );
    }

    #[test]
    fn unknown_write_outside_project_scope_asks_even_under_allow_all() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut request = permission_request(
            PermissionPolicy::AllowAll,
            write_tool(
                "edit",
                root.parent()
                    .unwrap()
                    .join("typo/x.ts")
                    .to_string_lossy()
                    .as_ref(),
            ),
            Vec::new(),
        );
        request.scope = Some(scope(&[root]));
        let decision = evaluate_permission(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Ask);
        assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

        // Antigravity `edit_file` carries code snippets under `Target` / `Replacement`
        // and `Edits: [{ Target, Replacement }]`. Those code blocks must not be treated
        // as target write paths (even when they start with `///`, `/**`, contain `../`
        // imports, or mention `.git`/`.env`).
        let inside_file = root.join("src/a.ts").to_string_lossy().to_string();
        for raw_input in [
            json!({
                "Path": inside_file,
                "Target": "/// Doc comment\nfn old() {}",
                "Replacement": "/// New comment\nfn updated() {}"
            }),
            json!({
                "Path": inside_file,
                "Edits": [
                    {
                        "Target": "/** JSDoc */\nimport x from '../../../models';",
                        "Replacement": "../outside/file.ts"
                    },
                    {
                        "Target": ".git/config",
                        "Replacement": ""
                    }
                ]
            }),
        ] {
            for policy in [PermissionPolicy::AllowAll, PermissionPolicy::AllowEdits] {
                let mut edit_request = permission_request(
                    policy,
                    ToolCallContext {
                        kind: Some("edit".to_string()),
                        title: Some("Изменение файлов".to_string()),
                        raw_input: raw_input.clone(),
                        locations: vec![inside_file.clone()],
                        diff_paths: Vec::new(),
                    },
                    vec![write_rule("env", ".env", RestrictionAction::Deny)],
                );
                edit_request.scope = Some(scope(&[root]));
                let decision = evaluate_permission(&edit_request).unwrap();
                assert_eq!(
                    decision.outcome,
                    DecisionOutcome::Allow,
                    "{policy:?}: {raw_input}"
                );
            }
        }

        // A `target` key without a replacement sibling (e.g. move/copy) still checks scope.
        let mut move_request = permission_request(
            PermissionPolicy::AllowAll,
            ToolCallContext {
                kind: Some("move".to_string()),
                title: Some("Move file".to_string()),
                raw_input: json!({
                    "source": inside_file,
                    "target": root.parent().unwrap().join("outside.ts").to_string_lossy()
                }),
                locations: Vec::new(),
                diff_paths: Vec::new(),
            },
            Vec::new(),
        );
        move_request.scope = Some(scope(&[root]));
        let move_decision = evaluate_permission(&move_request).unwrap();
        assert_eq!(move_decision.outcome, DecisionOutcome::Ask);
        assert_eq!(move_decision.reason_kind, DecisionReasonKind::OutsideScope);
    }

    #[test]
    fn fs_operations_apply_rules_and_policy() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let scope = scope(&[root]);

        let request = fs_request(
            PermissionPolicy::AllowAll,
            FsOperationKind::Read,
            ".env",
            Some(scope.clone()),
            vec![read_rule("env", ".env", RestrictionAction::Ask)],
        );
        let decision = evaluate_fs_operation(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Ask);
        assert_eq!(decision.reason_kind, DecisionReasonKind::RestrictionRule);

        let request = fs_request(
            PermissionPolicy::AllowAll,
            FsOperationKind::Write,
            "migrations/001.sql",
            Some(scope.clone()),
            vec![write_rule("mig", "migrations/**", RestrictionAction::Deny)],
        );
        let decision = evaluate_fs_operation(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(decision.reason_kind, DecisionReasonKind::RestrictionRule);

        let request = fs_request(
            PermissionPolicy::Ask,
            FsOperationKind::Read,
            "README.md",
            Some(scope.clone()),
            Vec::new(),
        );
        assert_eq!(
            evaluate_fs_operation(&request).unwrap().outcome,
            DecisionOutcome::Ask
        );
        let request = fs_request(
            PermissionPolicy::ReadOnly,
            FsOperationKind::Read,
            "README.md",
            Some(scope.clone()),
            Vec::new(),
        );
        assert_eq!(
            evaluate_fs_operation(&request).unwrap().outcome,
            DecisionOutcome::Allow
        );

        let request = fs_request(
            PermissionPolicy::AllowEdits,
            FsOperationKind::Write,
            "src/a.ts",
            Some(scope.clone()),
            Vec::new(),
        );
        assert_eq!(
            evaluate_fs_operation(&request).unwrap().outcome,
            DecisionOutcome::Allow
        );
        let request = fs_request(
            PermissionPolicy::Ask,
            FsOperationKind::Write,
            "src/a.ts",
            Some(scope.clone()),
            Vec::new(),
        );
        assert_eq!(
            evaluate_fs_operation(&request).unwrap().outcome,
            DecisionOutcome::Ask
        );
        let request = fs_request(
            PermissionPolicy::ReadOnly,
            FsOperationKind::Write,
            "src/a.ts",
            Some(scope.clone()),
            Vec::new(),
        );
        assert_eq!(
            evaluate_fs_operation(&request).unwrap().outcome,
            DecisionOutcome::Deny
        );

        let request = fs_request(
            PermissionPolicy::AllowAll,
            FsOperationKind::Write,
            ".git/config",
            Some(scope.clone()),
            Vec::new(),
        );
        assert_eq!(
            evaluate_fs_operation(&request).unwrap().outcome,
            DecisionOutcome::Deny
        );

        let mut restricted = scope.clone();
        restricted.read_only = vec![root.join("docs").to_string_lossy().to_string()];
        let request = fs_request(
            PermissionPolicy::AllowAll,
            FsOperationKind::Write,
            "docs/a.md",
            Some(restricted),
            Vec::new(),
        );
        assert_eq!(
            evaluate_fs_operation(&request).unwrap().reason_kind,
            DecisionReasonKind::OutsideScope
        );

        let request = fs_request(
            PermissionPolicy::AllowAll,
            FsOperationKind::Write,
            root.parent()
                .unwrap()
                .join("outside.ts")
                .to_string_lossy()
                .as_ref(),
            Some(scope.clone()),
            Vec::new(),
        );
        let decision = evaluate_fs_operation(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Ask);
        assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

        let request = fs_request(
            PermissionPolicy::AllowAll,
            FsOperationKind::Read,
            ".env",
            Some(scope.clone()),
            vec![write_rule("mig", ".env", RestrictionAction::Deny)],
        );
        assert_eq!(
            evaluate_fs_operation(&request).unwrap().outcome,
            DecisionOutcome::Allow,
            "write_file rules do not block reads"
        );
    }

    #[test]
    fn fs_write_through_symlink_escape_is_denied() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let outside = root.parent().unwrap().join("plangent-outside-fs-test");
        let _ = fs::create_dir_all(&outside);
        let link = root.join("link");
        if !try_symlink_dir(&outside, &link) {
            let _ = fs::remove_dir_all(&outside);
            return;
        }
        let request = fs_request(
            PermissionPolicy::AllowAll,
            FsOperationKind::Write,
            "link/a.txt",
            Some(scope(&[root])),
            Vec::new(),
        );
        let decision = evaluate_fs_operation(&request).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn restrict_reads_checks_all_roots_and_symlink_targets() {
        let directory = tempfile::tempdir().unwrap();
        let base = directory.path();
        let root = base.join("root");
        let writable = base.join("writable");
        let read_only = base.join("read-only");
        let outside = base.join("outside");
        for folder in [&root, &writable, &read_only, &outside] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(root.join("root.txt"), "root").unwrap();
        fs::write(writable.join("writable.txt"), "writable").unwrap();
        fs::write(read_only.join("docs.txt"), "docs").unwrap();
        fs::write(outside.join("secret.txt"), "secret").unwrap();
        let restricted = FolderScope {
            root: Some(root.to_string_lossy().to_string()),
            writable: vec![writable.to_string_lossy().to_string()],
            read_only: vec![read_only.to_string_lossy().to_string()],
            restrict_writes: false,
            restrict_reads: true,
        };

        for allowed in [
            root.join("root.txt"),
            writable.join("writable.txt"),
            read_only.join("docs.txt"),
        ] {
            let allowed = allowed.to_string_lossy().to_string();
            let mut request =
                permission_request(PermissionPolicy::AllowAll, read_tool(&allowed), Vec::new());
            request.scope = Some(restricted.clone());
            assert_eq!(
                evaluate_permission(&request).unwrap().outcome,
                DecisionOutcome::Allow,
                "{allowed}"
            );
        }
        for outside_path in [
            outside.join("secret.txt").to_string_lossy().to_string(),
            "../outside/secret.txt".to_string(),
        ] {
            let mut request = permission_request(
                PermissionPolicy::AllowAll,
                read_tool(&outside_path),
                Vec::new(),
            );
            request.scope = Some(restricted.clone());
            let decision = evaluate_permission(&request).unwrap();
            assert_eq!(decision.outcome, DecisionOutcome::Deny);
            assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

            let fs_req = fs_request(
                PermissionPolicy::AllowAll,
                FsOperationKind::Read,
                &outside_path,
                Some(restricted.clone()),
                Vec::new(),
            );
            let decision = evaluate_fs_operation(&fs_req).unwrap();
            assert_eq!(decision.outcome, DecisionOutcome::Deny);
            assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);
        }

        let link = root.join("escape");
        if try_symlink_dir(&outside, &link) {
            let escaped = link.join("secret.txt").to_string_lossy().to_string();
            let mut request =
                permission_request(PermissionPolicy::AllowAll, read_tool(&escaped), Vec::new());
            request.scope = Some(restricted.clone());
            let decision = evaluate_permission(&request).unwrap();
            assert_eq!(decision.outcome, DecisionOutcome::Deny);
            assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

            let mut shell = permission_request(
                PermissionPolicy::AllowAll,
                execute_tool(&format!("cat '{escaped}'")),
                Vec::new(),
            );
            shell.scope = Some(restricted);
            let decision = evaluate_permission(&shell).unwrap();
            assert_eq!(decision.outcome, DecisionOutcome::Deny);
            assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);
        }
    }

    #[test]
    fn write_scope_rules_fall_back_to_legacy_roles() {
        assert_eq!(
            effective_write_scope(None, Some("code-fixer")),
            WriteScopeRule::RootOnly
        );
        assert_eq!(
            effective_write_scope(None, Some("conflict-resolver")),
            WriteScopeRule::RootOnlyNoDeleteMove
        );
        assert_eq!(
            effective_write_scope(None, Some("executor")),
            WriteScopeRule::Standard
        );
        assert_eq!(
            effective_write_scope(Some(WriteScopeRule::Standard), Some("code-fixer")),
            WriteScopeRule::Standard
        );

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut edit = permission_request(
            PermissionPolicy::AllowAll,
            write_tool("edit", "inside.ts"),
            Vec::new(),
        );
        edit.scope = Some(scope(&[root]));
        edit.write_scope = Some(WriteScopeRule::RootOnly);
        assert_eq!(
            evaluate_permission(&edit).unwrap().outcome,
            DecisionOutcome::Allow
        );
        edit.tool_call = write_tool("edit", "../outside.ts");
        assert_eq!(
            evaluate_permission(&edit).unwrap().outcome,
            DecisionOutcome::Deny
        );
        edit.tool_call = write_tool("delete", "inside.ts");
        edit.write_scope = Some(WriteScopeRule::RootOnlyNoDeleteMove);
        let decision = evaluate_permission(&edit).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(decision.reason_kind, DecisionReasonKind::Policy);
    }

    fn try_symlink_dir(source: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(source, link).is_ok()
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_dir(source, link).is_ok() {
                return true;
            }
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(source)
                .output()
                .is_ok_and(|output| output.status.success())
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (source, link);
            false
        }
    }
}
