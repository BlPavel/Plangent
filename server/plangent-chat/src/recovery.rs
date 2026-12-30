//! Classification of tool failures and the bounded follow-up recovery loop.
//!
//! Classification is pure: it maps adapter error details and policy decisions
//! to [`ToolFailureKind`] without knowing the calling domain. [`RecoveryTracker`]
//! implements the follow-up protocol of an active turn: at most
//! [`MAX_TOOL_RECOVERIES`] internal prompts per turn when the agent made
//! progress between failures, stopping on a zero-progress retry and turning a
//! repeated silent failure into a developer-visible notice.

use std::sync::OnceLock;

use plangent_agents::{FollowUpDirective, FollowUpQuery};
use plangent_commands::{
    DecisionOutcome, DecisionReasonKind, EvaluationDecision, PermissionPolicy,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::message_builder::{command_redirect_reason, git_tool_guidance};
use crate::models::ChatProfile;

/// Maximum number of internal recovery prompts per turn.
pub const MAX_TOOL_RECOVERIES: u32 = 4;

/// Classified failure of a tool call or routing refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolFailureKind {
    /// Native shell was refused and must go through `run_command`.
    ShellRouting,
    /// Shell Git writes were refused; the agent must use `git_action`.
    GitRouting,
    /// Non-read shell command was refused by a read-only session policy.
    ReadOnlyShell,
    /// Shell file write was refused; a native edit/write tool is required.
    ShellFileWrite,
    /// Target path lies outside the allowed session folders.
    OutsideScope,
    /// A restriction rule denied the operation.
    RestrictionDeny,
    /// Tool execution was interrupted or aborted.
    ToolInterrupted,
    /// The developer or hook denied a shell/tool permission request.
    ShellPermission,
    /// The developer denied an MCP tool permission request.
    McpPermission,
    /// An application MCP tool name was not recognized.
    McpUnknown,
}

impl ToolFailureKind {
    /// Failures specific enough to keep over a later generic permission error.
    pub fn is_specific(self) -> bool {
        matches!(
            self,
            Self::ShellRouting
                | Self::GitRouting
                | Self::ReadOnlyShell
                | Self::ShellFileWrite
                | Self::OutsideScope
                | Self::RestrictionDeny
        )
    }

    fn is_mcp(self) -> bool {
        matches!(self, Self::McpPermission | Self::McpUnknown)
    }
}

/// One classified tool failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolFailure {
    /// Failure category.
    pub kind: ToolFailureKind,
    /// Short command preview, when the failure involved a shell command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Human-readable denial reason, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ToolFailure {
    /// Creates a failure with only its kind.
    pub fn new(kind: ToolFailureKind) -> Self {
        Self {
            kind,
            command: None,
            reason: None,
        }
    }

    /// Sets the command preview.
    pub fn with_command(mut self, command: Option<String>) -> Self {
        self.command = command;
        self
    }

    /// Sets the denial reason.
    pub fn with_reason(mut self, reason: Option<String>) -> Self {
        self.reason = reason;
        self
    }
}

/// Extracts a short shell command preview from a tool call `rawInput` or its
/// title (at most 200 characters).
pub fn command_preview(raw_input: &Value, title: Option<&str>) -> Option<String> {
    if let Some(object) = raw_input.as_object() {
        for key in ["command", "CommandLine", "commandLine", "cmd"] {
            match object.get(key) {
                Some(Value::String(value)) if !value.trim().is_empty() => {
                    return Some(truncate_chars(value.trim(), 200));
                }
                Some(Value::Array(parts))
                    if !parts.is_empty() && parts.iter().all(|part| part.is_string()) =>
                {
                    let joined = parts
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ");
                    let trimmed = joined.trim();
                    if !trimmed.is_empty() {
                        return Some(truncate_chars(trimmed, 200));
                    }
                }
                _ => {}
            }
        }
    }
    title
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| truncate_chars(value, 200))
}

fn truncate_chars(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

fn same_kind_or(previous: Option<&ToolFailure>, kind: ToolFailureKind) -> ToolFailure {
    match previous {
        Some(previous) if previous.kind == kind => previous.clone(),
        _ => ToolFailure::new(kind),
    }
}

fn previous_unless_specific(previous: Option<&ToolFailure>, kind: ToolFailureKind) -> ToolFailure {
    match previous {
        Some(previous) if previous.kind.is_specific() => previous.clone(),
        _ => ToolFailure::new(kind),
    }
}

fn unknown_tool_regex() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r#"(?i)unknown tool:\s*(?:\\?["'])?([a-z0-9_.-]+)"#)
            .expect("valid unknown tool pattern")
    })
}

fn plangent_mcp_name_regex() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?i)^mcp_+plangent_+\w+$").expect("valid mcp name pattern"))
}

fn declined_tool_regex() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r"(?i)(?:the user declined this tool call|user refused permission to run tool|tool call denied by pre-tool hook|pretooluse hook.*(?:blocked|denied))",
        )
        .expect("valid declined tool pattern")
    })
}

fn interrupted_tool_regex() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?i)(?:tool execution interrupted|tool use aborted)")
            .expect("valid interrupted tool pattern")
    })
}

fn declined_error_regex() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?i)(?:declined|refused|denied|interrupted|aborted|cancelled|canceled|hook)")
            .expect("valid declined error pattern")
    })
}

/// Classifies adapter or tool error details into a failure, taking a previous
/// failure into account for the patterns that preserve known context.
pub fn classify_failure(
    details: &str,
    previous: Option<&ToolFailure>,
    is_known_application_tool: &dyn Fn(&str) -> bool,
) -> Option<ToolFailure> {
    let lower = details.to_ascii_lowercase();
    if lower.contains("native shell command refused by plangent routing") {
        return Some(same_kind_or(previous, ToolFailureKind::ShellRouting));
    }
    if lower.contains("shell git command refused") {
        return Some(same_kind_or(previous, ToolFailureKind::GitRouting));
    }
    if lower.contains("shell command refused by read-only session policy") {
        return Some(same_kind_or(previous, ToolFailureKind::ReadOnlyShell));
    }
    if details.contains("permission check failed for unsandboxed")
        && details.contains("user denied permission to run command")
    {
        return Some(previous_unless_specific(
            previous,
            ToolFailureKind::ShellPermission,
        ));
    }
    if lower.contains("permission check failed for mcp") && lower.contains("user denied permission")
    {
        return Some(ToolFailure::new(ToolFailureKind::McpPermission));
    }
    if let Some(captures) = unknown_tool_regex().captures(details) {
        if let Some(name) = captures.get(1) {
            let name = name.as_str();
            if plangent_mcp_name_regex().is_match(name) || is_known_application_tool(name) {
                return Some(match previous {
                    Some(previous) if previous.kind == ToolFailureKind::McpPermission => {
                        previous.clone()
                    }
                    _ => ToolFailure::new(ToolFailureKind::McpUnknown),
                });
            }
        }
    }
    if declined_tool_regex().is_match(details) {
        return Some(
            previous
                .cloned()
                .unwrap_or_else(|| ToolFailure::new(ToolFailureKind::ShellPermission)),
        );
    }
    if interrupted_tool_regex().is_match(details) {
        return Some(
            previous
                .cloned()
                .unwrap_or_else(|| ToolFailure::new(ToolFailureKind::ToolInterrupted)),
        );
    }
    None
}

/// Inputs for mapping a denied policy decision to a tool failure.
pub struct DecisionFailureInput<'a> {
    /// Effective permission policy of the session.
    pub policy: PermissionPolicy,
    /// Policy decision (only `Deny` produces a failure).
    pub decision: &'a EvaluationDecision,
    /// Title of an `ask` restriction rule rejected by the developer in this
    /// turn.
    pub rejected_title: Option<&'a str>,
    /// Denial reason shown to the agent.
    pub reason: Option<&'a str>,
    /// ACP tool kind (`execute`, `edit`, ...).
    pub tool_kind: Option<&'a str>,
    /// Tool title.
    pub tool_title: Option<&'a str>,
    /// Raw tool input.
    pub raw_input: &'a Value,
    /// Operation label used by native-tool hook checks (`shell`, `stdin`, ...).
    pub operation_label: Option<&'a str>,
}

/// Maps a denied policy decision to a classified failure.
pub fn failure_for_decision(input: &DecisionFailureInput<'_>) -> Option<ToolFailure> {
    if input.decision.outcome != DecisionOutcome::Deny {
        return None;
    }
    if input.rejected_title.is_some()
        || input.decision.reason_kind == DecisionReasonKind::RestrictionRule
    {
        return Some(
            ToolFailure::new(ToolFailureKind::RestrictionDeny)
                .with_reason(input.reason.map(str::to_string)),
        );
    }
    let command = command_preview(input.raw_input, input.tool_title);
    let kind = match input.decision.reason_kind {
        DecisionReasonKind::ShellRoutingRedirect => ToolFailureKind::ShellRouting,
        DecisionReasonKind::GitWriteRefused => ToolFailureKind::GitRouting,
        DecisionReasonKind::ShellFileWriteRefused => ToolFailureKind::ShellFileWrite,
        DecisionReasonKind::OutsideScope => ToolFailureKind::OutsideScope,
        DecisionReasonKind::RestrictionRule => ToolFailureKind::RestrictionDeny,
        DecisionReasonKind::Policy => {
            let is_shell = matches!(input.operation_label, Some("shell" | "stdin"))
                || matches!(input.tool_kind, Some("execute" | "other"));
            if input.policy == PermissionPolicy::ReadOnly && is_shell {
                ToolFailureKind::ReadOnlyShell
            } else {
                ToolFailureKind::ShellPermission
            }
        }
    };
    Some(
        ToolFailure::new(kind)
            .with_command(command)
            .with_reason(input.reason.map(str::to_string)),
    )
}

fn quoted_command(failure: &ToolFailure) -> String {
    match failure.command.as_deref() {
        Some(command) => format!(
            " ({})",
            serde_json::to_string(command).unwrap_or_else(|_| format!("\"{command}\""))
        ),
        None => String::new(),
    }
}

/// Follow-up instruction sent to the agent after a recoverable tool failure.
pub fn recovery_instruction(failure: &ToolFailure, profile: &ChatProfile) -> String {
    let quoted = quoted_command(failure);
    match failure.kind {
        ToolFailureKind::ShellRouting => format!(
            "Plangent's automatic tool routing refused your native shell command{quoted}. Use the permitted tool. {} Retry any interrupted parallel read, glob or search calls.",
            command_redirect_reason()
        ),
        ToolFailureKind::GitRouting => format!(
            "Plangent's automatic tool routing refused the shell Git command{quoted}. {}",
            git_tool_guidance(profile)
        ),
        ToolFailureKind::ReadOnlyShell => format!(
            "Plangent refused the shell command{quoted} because this session is read-only. Use native file tools (read/glob/grep), a single plain file read/listing/search command, or a single read-only Git command instead, and retry any parallel read/search calls that were interrupted."
        ),
        ToolFailureKind::ShellFileWrite => format!(
            "Plangent refused the shell file write{quoted}. Use your native file edit/write tool (or a single literal PowerShell Set-Content/Add-Content/New-Item with an absolute path inside a writable folder) instead."
        ),
        ToolFailureKind::OutsideScope => format!(
            "Plangent refused the operation{quoted} because its target path is protected or outside the writable session folders. Skip accessing that protected/external path and continue within the project workspace."
        ),
        ToolFailureKind::RestrictionDeny => format!(
            "{} Skip that operation. Do not retry it or access the refused resource through another tool.",
            failure
                .reason
                .as_deref()
                .unwrap_or("The operation was denied by a Plangent restriction rule.")
        ),
        ToolFailureKind::ToolInterrupted => {
            "One or more tool calls were interrupted before completing. Retry the needed read and search operations using native file tools or a single plain read command."
                .to_string()
        }
        ToolFailureKind::ShellPermission => {
            "Permission to run a shell command was denied. Skip that operation. Do not retry it or access the refused resource through another tool."
                .to_string()
        }
        ToolFailureKind::McpPermission => {
            "Permission to call an MCP tool was denied. Skip that operation. Do not retry it or access the refused resource through another tool."
                .to_string()
        }
        ToolFailureKind::McpUnknown => {
            "The Plangent tool name was not recognized. Use only the exact name from your available tools, checking both direct tools and lazy MCP tools under server \"plangent\" (for example via call_mcp_tool with ServerName \"plangent\"). If the required tool is truly absent, report it as unavailable."
                .to_string()
        }
    }
}

/// Developer-visible notice for a repeated silent failure.
pub fn silent_failure_notice(failure: &ToolFailure) -> String {
    if failure.kind.is_mcp() {
        "Не удалось вызвать инструмент MCP. Агент завершил ход без ответа после ошибки.".to_string()
    } else if failure.kind == ToolFailureKind::ToolInterrupted {
        "Вызов инструмента прервался. Агент завершил ход без ответа после попытки продолжить."
            .to_string()
    } else {
        "Запуск команды был отклонён. Агент завершил ход без ответа после отказа.".to_string()
    }
}

#[derive(Debug)]
struct RecoveryPending {
    prev_progress: u64,
    failure: ToolFailure,
}

/// Per-turn progress and recovery loop state.
#[derive(Debug, Default)]
pub struct RecoveryTracker {
    progress: u64,
    attempts: u32,
    pending: Option<RecoveryPending>,
    failure: Option<ToolFailure>,
    unexplained_routing_refusal: Option<ToolFailure>,
}

impl RecoveryTracker {
    /// Creates an empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets every field at the start or end of a turn.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Current turn progress counter.
    pub fn progress(&self) -> u64 {
        self.progress
    }

    /// Number of recovery prompts sent in this turn.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    /// Current classified tool failure, when any.
    pub fn failure(&self) -> Option<&ToolFailure> {
        self.failure.as_ref()
    }

    /// Latest unexplained routing refusal hidden behind a generic permission
    /// error, when any.
    pub fn unexplained_routing_refusal(&self) -> Option<&ToolFailure> {
        self.unexplained_routing_refusal.as_ref()
    }

    /// Increments the progress counter.
    pub fn record_progress(&mut self) {
        self.progress = self.progress.saturating_add(1);
    }

    /// An assistant text or content event clears the current failure and
    /// counts as progress.
    pub fn record_assistant_output(&mut self) {
        self.failure = None;
        self.record_progress();
    }

    /// A completed tool call counts as progress.
    pub fn record_tool_completed(&mut self) {
        self.record_progress();
    }

    /// Stores or clears the current tool failure.
    pub fn set_failure(&mut self, failure: Option<ToolFailure>) {
        self.failure = failure;
    }

    /// Stores or clears an unexplained routing refusal.
    pub fn set_unexplained_routing_refusal(&mut self, failure: Option<ToolFailure>) {
        self.unexplained_routing_refusal = failure;
    }

    /// A Plangent routing tool (`run_command` / `git_action`) was called:
    /// clears the matching refusal and counts as progress.
    pub fn note_routing_tool_use(&mut self, kind: ToolFailureKind) {
        if self
            .failure
            .as_ref()
            .is_some_and(|value| value.kind == kind)
        {
            self.failure = None;
        }
        if self
            .unexplained_routing_refusal
            .as_ref()
            .is_some_and(|value| value.kind == kind)
        {
            self.unexplained_routing_refusal = None;
        }
        self.record_progress();
    }

    /// Cancellation clears failure markers and any pending recovery, keeping
    /// the progress and attempt counters.
    pub fn cancel_pending(&mut self) {
        self.failure = None;
        self.unexplained_routing_refusal = None;
        self.pending = None;
    }

    fn current_failure(&self, profile: &ChatProfile) -> Option<ToolFailure> {
        self.failure.clone().or_else(|| {
            if profile.recover_unexplained_routing {
                self.unexplained_routing_refusal.clone()
            } else {
                None
            }
        })
    }

    fn start_recovery(
        &mut self,
        profile: &ChatProfile,
        failure: ToolFailure,
        stop_reason: &str,
        context: &FollowUpContext<'_>,
    ) -> FollowUpDirective {
        if !can_recover(stop_reason, context) {
            return FollowUpDirective::None;
        }
        if self.attempts >= MAX_TOOL_RECOVERIES {
            return FollowUpDirective::Notice {
                text: silent_failure_notice(&failure),
            };
        }
        self.attempts += 1;
        self.pending = Some(RecoveryPending {
            prev_progress: self.progress,
            failure: failure.clone(),
        });
        self.failure = None;
        if self
            .unexplained_routing_refusal
            .as_ref()
            .is_some_and(|value| value.kind == failure.kind)
        {
            self.unexplained_routing_refusal = None;
        }
        FollowUpDirective::Prompt {
            content_blocks: vec![json!({
                "type": "text",
                "text": format!(
                    "Continue the last developer request. {} Complete independent work and reply. If you cannot proceed, explain the specific blocker in your reply.",
                    recovery_instruction(&failure, profile)
                )
            })],
        }
    }

    /// Handles one `FollowUpQuery` of the active turn and returns the
    /// follow-up directive.
    pub fn handle_follow_up(
        &mut self,
        profile: &ChatProfile,
        query: &FollowUpQuery,
        context: &FollowUpContext<'_>,
    ) -> FollowUpDirective {
        if context.cancelled {
            return FollowUpDirective::None;
        }
        if let Some(error) = query.error.as_deref() {
            let parsed = classify_failure(
                error,
                self.failure.as_ref(),
                context.is_known_application_tool,
            );
            let failure = parsed.or_else(|| {
                if !context.cancelled
                    && self.failure.is_some()
                    && declined_error_regex().is_match(error)
                {
                    self.failure.clone()
                } else {
                    None
                }
            });
            let Some(failure) = failure else {
                return FollowUpDirective::None;
            };
            self.failure = Some(failure.clone());
            if let Some(pending) = self.pending.take() {
                if self.progress == pending.prev_progress {
                    let current = self.current_failure(profile).unwrap_or(failure);
                    return FollowUpDirective::Notice {
                        text: silent_failure_notice(&current),
                    };
                }
            }
            return self.start_recovery(profile, failure, "end_turn", context);
        }
        let stop_reason = query.stop_reason.as_deref().unwrap_or("");
        if let Some(pending) = self.pending.take() {
            if self.progress == pending.prev_progress {
                let current = self.current_failure(profile).unwrap_or(pending.failure);
                return FollowUpDirective::Notice {
                    text: silent_failure_notice(&current),
                };
            }
        }
        if !can_recover(stop_reason, context) {
            return FollowUpDirective::None;
        }
        let Some(failure) = self.current_failure(profile) else {
            return FollowUpDirective::None;
        };
        self.start_recovery(profile, failure, stop_reason, context)
    }
}

/// Turn-level conditions passed to [`RecoveryTracker::handle_follow_up`].
pub struct FollowUpContext<'a> {
    /// The developer cancelled the active turn.
    pub cancelled: bool,
    /// The turn was cancelled earlier in its lifetime.
    pub turn_cancelled: bool,
    /// The session currently has pending developer confirmations.
    pub has_pending_permissions: bool,
    /// Session status (`thinking`, `ready`, `complete`, ...).
    pub session_status: &'a str,
    /// Name-only check of Plangent application MCP tools.
    pub is_known_application_tool: &'a dyn Fn(&str) -> bool,
}

fn can_recover(stop_reason: &str, context: &FollowUpContext<'_>) -> bool {
    matches!(stop_reason, "end_turn" | "cancelled" | "refusal")
        && !context.cancelled
        && !context.turn_cancelled
        && !context.has_pending_permissions
        && context.session_status != "complete"
}

#[cfg(test)]
mod tests {
    use plangent_agents::FollowUpQuery;
    use plangent_commands::{
        DecisionOutcome, DecisionReasonKind, EvaluationDecision, MatchedRuleInfo, PermissionPolicy,
        RestrictionAction, RestrictionKind,
    };
    use serde_json::json;

    use super::*;
    use crate::models::{
        ChatCommandSpec, DiscussionMode, FileAccessMode, PolicyMode, PromptGuidanceFlags,
        TurnEndBehavior,
    };

    fn profile() -> ChatProfile {
        ChatProfile {
            policy_mode: PolicyMode::Configurable {
                default_policy: PermissionPolicy::Ask,
            },
            discussion_mode: DiscussionMode::WhenReadOnly,
            ignore_readonly_preferred_mode: false,
            auto_title: true,
            allow_agent_switch: true,
            allow_git_for_turn: true,
            allow_shell_commands: true,
            file_access: FileAccessMode::Workspace,
            write_scope: plangent_commands::WriteScopeRule::Standard,
            require_verified_fs_interception: false,
            idle_policy: plangent_agents::SessionIdlePolicy::default(),
            turn_end: TurnEndBehavior {
                status: "ready".to_string(),
                reason: String::new(),
                readonly_reason: String::new(),
            },
            recover_unexplained_routing: false,
            slash_commands: vec![ChatCommandSpec {
                name: "unused".to_string(),
                description: String::new(),
                prompt_template: String::new(),
                allow_agent_namespace_bypass: false,
            }],
            guidance: PromptGuidanceFlags {
                include_command_guidance: true,
                include_git_guidance: true,
                include_mcp_guidance: true,
                include_file_link_guidance: true,
            },
            has_run_command_tool: true,
            has_git_action_tool: false,
        }
    }

    fn no_tools(_name: &str) -> bool {
        false
    }

    fn context<'a>(
        profile: &'a ChatProfile,
        known: &'a dyn Fn(&str) -> bool,
    ) -> FollowUpContext<'a> {
        let _ = profile;
        FollowUpContext {
            cancelled: false,
            turn_cancelled: false,
            has_pending_permissions: false,
            session_status: "thinking",
            is_known_application_tool: known,
        }
    }

    fn decision(outcome: DecisionOutcome, reason_kind: DecisionReasonKind) -> EvaluationDecision {
        EvaluationDecision {
            outcome,
            reason_kind,
            matched_rule: None,
        }
    }

    fn error_query(error: &str) -> FollowUpQuery {
        FollowUpQuery {
            stop_reason: None,
            error: Some(error.to_string()),
        }
    }

    fn prompt_text(directive: &FollowUpDirective) -> &str {
        match directive {
            FollowUpDirective::Prompt { content_blocks } => {
                content_blocks[0]["text"].as_str().expect("text prompt")
            }
            other => panic!("expected prompt, got {other:?}"),
        }
    }

    #[test]
    fn classifies_shell_git_and_read_only_failures() {
        assert_eq!(
            classify_failure(
                "Native shell command refused by Plangent routing: call run_command",
                None,
                &no_tools
            )
            .unwrap()
            .kind,
            ToolFailureKind::ShellRouting
        );
        assert_eq!(
            classify_failure("Shell Git command refused. Use git_action", None, &no_tools)
                .unwrap()
                .kind,
            ToolFailureKind::GitRouting
        );
        assert_eq!(
            classify_failure(
                "Shell command refused by read-only session policy",
                None,
                &no_tools
            )
            .unwrap()
            .kind,
            ToolFailureKind::ReadOnlyShell
        );
        let previous =
            ToolFailure::new(ToolFailureKind::ShellRouting).with_command(Some("ls".to_string()));
        let preserved = classify_failure(
            "Native shell command refused by Plangent routing",
            Some(&previous),
            &no_tools,
        )
        .unwrap();
        assert_eq!(preserved.command.as_deref(), Some("ls"));
    }

    #[test]
    fn classifies_permission_mcp_interrupted_and_unknown_errors() {
        let specific = ToolFailure::new(ToolFailureKind::OutsideScope);
        let shell_denied = classify_failure(
            "permission check failed for unsandboxed command; user denied permission to run command",
            Some(&specific),
            &no_tools,
        )
        .unwrap();
        assert_eq!(shell_denied.kind, ToolFailureKind::OutsideScope);

        let generic_denied = classify_failure(
            "permission check failed for unsandboxed command; user denied permission to run command",
            None,
            &no_tools,
        )
        .unwrap();
        assert_eq!(generic_denied.kind, ToolFailureKind::ShellPermission);

        let mcp = classify_failure(
            "permission check failed for mcp tool; user denied permission",
            None,
            &no_tools,
        )
        .unwrap();
        assert_eq!(mcp.kind, ToolFailureKind::McpPermission);

        let known = |name: &str| name == "plangent_run_command";
        let unknown =
            classify_failure("unknown tool: \"plangent_run_command\"", None, &known).unwrap();
        assert_eq!(unknown.kind, ToolFailureKind::McpUnknown);
        assert_eq!(
            classify_failure("unknown tool: mcp_plangent_read_file", None, &no_tools)
                .unwrap()
                .kind,
            ToolFailureKind::McpUnknown
        );
        assert!(classify_failure("unknown tool: bash", None, &known).is_none());

        let declined =
            classify_failure("The user declined this tool call", None, &no_tools).unwrap();
        assert_eq!(declined.kind, ToolFailureKind::ShellPermission);
        let declined_with_previous = classify_failure(
            "tool call denied by pre-tool hook",
            Some(&specific),
            &no_tools,
        )
        .unwrap();
        assert_eq!(declined_with_previous.kind, ToolFailureKind::OutsideScope);

        assert_eq!(
            classify_failure("tool execution interrupted", None, &no_tools)
                .unwrap()
                .kind,
            ToolFailureKind::ToolInterrupted
        );
        assert!(classify_failure("some unrelated failure", None, &no_tools).is_none());
    }

    #[test]
    fn decision_failure_maps_reason_kinds_and_policy() {
        let raw = json!({"command": "git push"});
        let denied = EvaluationDecision {
            outcome: DecisionOutcome::Deny,
            reason_kind: DecisionReasonKind::RestrictionRule,
            matched_rule: Some(MatchedRuleInfo {
                id: "r1".to_string(),
                kind: RestrictionKind::Command,
                action: RestrictionAction::Deny,
                title: "No push".to_string(),
                pattern: "push".to_string(),
            }),
        };
        let failure = failure_for_decision(&DecisionFailureInput {
            policy: PermissionPolicy::Ask,
            decision: &denied,
            rejected_title: None,
            reason: Some("Operation denied by restriction rule «No push»"),
            tool_kind: Some("execute"),
            tool_title: None,
            raw_input: &raw,
            operation_label: Some("shell"),
        })
        .unwrap();
        assert_eq!(failure.kind, ToolFailureKind::RestrictionDeny);
        assert_eq!(failure.command, None);
        assert!(failure.reason.unwrap().contains("No push"));

        let allowed = decision(DecisionOutcome::Allow, DecisionReasonKind::Policy);
        assert!(failure_for_decision(&DecisionFailureInput {
            policy: PermissionPolicy::Ask,
            decision: &allowed,
            rejected_title: None,
            reason: None,
            tool_kind: None,
            tool_title: None,
            raw_input: &raw,
            operation_label: None,
        })
        .is_none());

        let routing = decision(
            DecisionOutcome::Deny,
            DecisionReasonKind::ShellRoutingRedirect,
        );
        let failure = failure_for_decision(&DecisionFailureInput {
            policy: PermissionPolicy::Ask,
            decision: &routing,
            rejected_title: None,
            reason: Some("Use run_command"),
            tool_kind: Some("execute"),
            tool_title: Some("Run"),
            raw_input: &json!({"command": ["cmd", "/c", "ls"]}),
            operation_label: None,
        })
        .unwrap();
        assert_eq!(failure.kind, ToolFailureKind::ShellRouting);
        assert_eq!(failure.command.as_deref(), Some("cmd /c ls"));

        for (reason_kind, kind) in [
            (
                DecisionReasonKind::GitWriteRefused,
                ToolFailureKind::GitRouting,
            ),
            (
                DecisionReasonKind::ShellFileWriteRefused,
                ToolFailureKind::ShellFileWrite,
            ),
            (
                DecisionReasonKind::OutsideScope,
                ToolFailureKind::OutsideScope,
            ),
        ] {
            let denial = decision(DecisionOutcome::Deny, reason_kind);
            let mapped = failure_for_decision(&DecisionFailureInput {
                policy: PermissionPolicy::Ask,
                decision: &denial,
                rejected_title: None,
                reason: None,
                tool_kind: Some("execute"),
                tool_title: None,
                raw_input: &json!({"command": "x"}),
                operation_label: None,
            })
            .unwrap();
            assert_eq!(mapped.kind, kind);
        }

        let policy_denial = decision(DecisionOutcome::Deny, DecisionReasonKind::Policy);
        let read_only_shell = failure_for_decision(&DecisionFailureInput {
            policy: PermissionPolicy::ReadOnly,
            decision: &policy_denial,
            rejected_title: Some("No shell"),
            reason: Some("denied"),
            tool_kind: Some("execute"),
            tool_title: None,
            raw_input: &json!({"command": "rm -rf"}),
            operation_label: None,
        })
        .unwrap();
        assert_eq!(read_only_shell.kind, ToolFailureKind::RestrictionDeny);

        let read_only = failure_for_decision(&DecisionFailureInput {
            policy: PermissionPolicy::ReadOnly,
            decision: &policy_denial,
            rejected_title: None,
            reason: None,
            tool_kind: Some("execute"),
            tool_title: None,
            raw_input: &json!({"command": "rm -rf"}),
            operation_label: None,
        })
        .unwrap();
        assert_eq!(read_only.kind, ToolFailureKind::ReadOnlyShell);
        assert_eq!(read_only.command.as_deref(), Some("rm -rf"));

        let other = failure_for_decision(&DecisionFailureInput {
            policy: PermissionPolicy::Ask,
            decision: &policy_denial,
            rejected_title: None,
            reason: None,
            tool_kind: Some("execute"),
            tool_title: None,
            raw_input: &json!({}),
            operation_label: Some("shell"),
        })
        .unwrap();
        assert_eq!(other.kind, ToolFailureKind::ShellPermission);
    }

    #[test]
    fn recovery_instruction_and_notice_cover_failure_kinds() {
        let profile = profile();
        let failure = ToolFailure::new(ToolFailureKind::ShellRouting)
            .with_command(Some("ls \"x\"".to_string()));
        let instruction = recovery_instruction(&failure, &profile);
        assert!(instruction.contains("automatic tool routing refused"));
        assert!(instruction.contains("run_command"));
        assert!(instruction.contains("(\"ls \\\"x\\\"\")"));

        let git = ToolFailure::new(ToolFailureKind::GitRouting);
        assert!(recovery_instruction(&git, &profile).contains("git_action is unavailable"));

        let restricted = ToolFailure::new(ToolFailureKind::RestrictionDeny)
            .with_reason(Some("denied by rule".to_string()));
        let text = recovery_instruction(&restricted, &profile);
        assert!(text.starts_with("denied by rule"));
        assert!(text.contains("Do not retry"));

        assert!(
            recovery_instruction(&ToolFailure::new(ToolFailureKind::ReadOnlyShell), &profile)
                .contains("read-only")
        );
        assert!(
            recovery_instruction(&ToolFailure::new(ToolFailureKind::ShellFileWrite), &profile)
                .contains("Set-Content")
        );
        assert!(
            recovery_instruction(&ToolFailure::new(ToolFailureKind::OutsideScope), &profile)
                .contains("protected/external path")
        );
        assert!(recovery_instruction(
            &ToolFailure::new(ToolFailureKind::ToolInterrupted),
            &profile
        )
        .contains("interrupted"));
        assert!(recovery_instruction(
            &ToolFailure::new(ToolFailureKind::ShellPermission),
            &profile
        )
        .contains("Permission to run a shell command was denied"));
        assert!(
            recovery_instruction(&ToolFailure::new(ToolFailureKind::McpUnknown), &profile)
                .contains("call_mcp_tool")
        );

        assert!(
            silent_failure_notice(&ToolFailure::new(ToolFailureKind::McpPermission))
                .contains("MCP")
        );
        assert!(
            silent_failure_notice(&ToolFailure::new(ToolFailureKind::McpUnknown)).contains("MCP")
        );
        assert!(
            silent_failure_notice(&ToolFailure::new(ToolFailureKind::ToolInterrupted))
                .contains("прервался")
        );
        assert!(
            silent_failure_notice(&ToolFailure::new(ToolFailureKind::ShellRouting))
                .contains("отклонён")
        );
    }

    #[test]
    fn recovery_prompt_stops_after_zero_progress() {
        let profile = profile();
        let known = no_tools;
        let ctx = context(&profile, &known);
        let mut tracker = RecoveryTracker::new();
        let first = tracker.handle_follow_up(
            &profile,
            &error_query("Native shell command refused by Plangent routing"),
            &ctx,
        );
        assert!(prompt_text(&first).starts_with("Continue the last developer request."));
        assert_eq!(tracker.attempts(), 1);
        assert!(tracker.failure().is_none());

        let repeated = tracker.handle_follow_up(
            &profile,
            &FollowUpQuery {
                stop_reason: Some("end_turn".to_string()),
                error: None,
            },
            &ctx,
        );
        match repeated {
            FollowUpDirective::Notice { text } => {
                assert!(text.contains("Запуск команды был отклонён"));
            }
            other => panic!("expected notice, got {other:?}"),
        }
    }

    #[test]
    fn recovery_allows_progress_and_is_bounded_to_four_attempts() {
        let profile = profile();
        let known = no_tools;
        let ctx = context(&profile, &known);
        let mut tracker = RecoveryTracker::new();
        for attempt in 1..=MAX_TOOL_RECOVERIES {
            tracker.set_failure(Some(ToolFailure::new(ToolFailureKind::ShellRouting)));
            let directive = tracker.handle_follow_up(
                &profile,
                &FollowUpQuery {
                    stop_reason: Some("end_turn".to_string()),
                    error: None,
                },
                &ctx,
            );
            assert!(matches!(directive, FollowUpDirective::Prompt { .. }));
            assert_eq!(tracker.attempts(), attempt);
            tracker.record_tool_completed();
        }
        tracker.set_failure(Some(ToolFailure::new(ToolFailureKind::ShellRouting)));
        let exhausted = tracker.handle_follow_up(
            &profile,
            &FollowUpQuery {
                stop_reason: Some("end_turn".to_string()),
                error: None,
            },
            &ctx,
        );
        assert!(matches!(exhausted, FollowUpDirective::Notice { .. }));
        assert_eq!(tracker.attempts(), MAX_TOOL_RECOVERIES);
    }

    #[test]
    fn progress_between_error_and_retry_prevents_notice() {
        let profile = profile();
        let known = no_tools;
        let ctx = context(&profile, &known);
        let mut tracker = RecoveryTracker::new();
        let directive =
            tracker.handle_follow_up(&profile, &error_query("tool execution interrupted"), &ctx);
        assert!(matches!(directive, FollowUpDirective::Prompt { .. }));
        tracker.record_progress();
        let next = tracker.handle_follow_up(
            &profile,
            &FollowUpQuery {
                stop_reason: Some("end_turn".to_string()),
                error: None,
            },
            &ctx,
        );
        assert_eq!(next, FollowUpDirective::None);
    }

    #[test]
    fn cancellation_permissions_and_complete_status_block_recovery() {
        let profile = profile();
        let known = no_tools;
        let base = context(&profile, &known);
        let mut tracker = RecoveryTracker::new();
        tracker.set_failure(Some(ToolFailure::new(ToolFailureKind::ShellRouting)));
        let cancelled = FollowUpContext {
            cancelled: true,
            ..base
        };
        assert_eq!(
            tracker.handle_follow_up(&profile, &error_query("tool use aborted"), &cancelled),
            FollowUpDirective::None
        );
        let pending = FollowUpContext {
            has_pending_permissions: true,
            ..context(&profile, &known)
        };
        assert_eq!(
            tracker.handle_follow_up(
                &profile,
                &FollowUpQuery {
                    stop_reason: Some("end_turn".to_string()),
                    error: None,
                },
                &pending
            ),
            FollowUpDirective::None
        );
        let completed = FollowUpContext {
            session_status: "complete",
            ..context(&profile, &known)
        };
        assert_eq!(
            tracker.handle_follow_up(
                &profile,
                &FollowUpQuery {
                    stop_reason: Some("end_turn".to_string()),
                    error: None,
                },
                &completed
            ),
            FollowUpDirective::None
        );
        assert_eq!(
            tracker.handle_follow_up(
                &profile,
                &FollowUpQuery {
                    stop_reason: Some("max_tokens".to_string()),
                    error: None,
                },
                &context(&profile, &known)
            ),
            FollowUpDirective::None
        );
        let turn_cancelled = FollowUpContext {
            turn_cancelled: true,
            ..context(&profile, &known)
        };
        assert_eq!(
            tracker.handle_follow_up(
                &profile,
                &FollowUpQuery {
                    stop_reason: Some("cancelled".to_string()),
                    error: None,
                },
                &turn_cancelled
            ),
            FollowUpDirective::None
        );
    }

    #[test]
    fn unexplained_routing_refusal_requires_profile_flag() {
        let mut profile = profile();
        let known = no_tools;
        {
            profile.recover_unexplained_routing = true;
            let ctx = context(&profile, &known);
            let mut tracker = RecoveryTracker::new();
            tracker.set_unexplained_routing_refusal(Some(ToolFailure::new(
                ToolFailureKind::GitRouting,
            )));
            let directive = tracker.handle_follow_up(
                &profile,
                &FollowUpQuery {
                    stop_reason: Some("end_turn".to_string()),
                    error: None,
                },
                &ctx,
            );
            assert!(matches!(directive, FollowUpDirective::Prompt { .. }));
            assert!(tracker.unexplained_routing_refusal().is_none());
        }

        profile.recover_unexplained_routing = false;
        let ctx = context(&profile, &known);
        let mut tracker = RecoveryTracker::new();
        tracker
            .set_unexplained_routing_refusal(Some(ToolFailure::new(ToolFailureKind::GitRouting)));
        assert_eq!(
            tracker.handle_follow_up(
                &profile,
                &FollowUpQuery {
                    stop_reason: Some("end_turn".to_string()),
                    error: None,
                },
                &ctx
            ),
            FollowUpDirective::None
        );
    }

    #[test]
    fn generic_error_uses_previous_failure_and_notice_for_mcp() {
        let profile = profile();
        let known = no_tools;
        let ctx = context(&profile, &known);
        let mut tracker = RecoveryTracker::new();
        tracker.set_failure(Some(ToolFailure::new(ToolFailureKind::McpPermission)));
        let directive = tracker.handle_follow_up(
            &profile,
            &error_query("The user declined this tool call"),
            &ctx,
        );
        assert!(matches!(directive, FollowUpDirective::Prompt { .. }));
        let repeated = tracker.handle_follow_up(
            &profile,
            &FollowUpQuery {
                stop_reason: Some("end_turn".to_string()),
                error: None,
            },
            &ctx,
        );
        if let FollowUpDirective::Notice { text } = repeated {
            assert!(text.contains("MCP"));
        } else {
            panic!("expected notice");
        }
    }

    #[test]
    fn routing_tool_use_and_cancel_clear_markers() {
        let mut tracker = RecoveryTracker::new();
        tracker.set_failure(Some(ToolFailure::new(ToolFailureKind::ShellRouting)));
        tracker
            .set_unexplained_routing_refusal(Some(ToolFailure::new(ToolFailureKind::ShellRouting)));
        tracker.note_routing_tool_use(ToolFailureKind::ShellRouting);
        assert!(tracker.failure().is_none());
        assert!(tracker.unexplained_routing_refusal().is_none());
        assert_eq!(tracker.progress(), 1);

        tracker.set_failure(Some(ToolFailure::new(ToolFailureKind::GitRouting)));
        tracker
            .set_unexplained_routing_refusal(Some(ToolFailure::new(ToolFailureKind::GitRouting)));
        tracker.cancel_pending();
        assert!(tracker.failure().is_none());
        assert!(tracker.unexplained_routing_refusal().is_none());
        assert_eq!(tracker.progress(), 1);

        tracker.record_assistant_output();
        assert_eq!(tracker.progress(), 2);
        tracker.reset();
        assert_eq!(tracker.progress(), 0);
        assert_eq!(tracker.attempts(), 0);
    }
}
