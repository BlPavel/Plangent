//! Data transfer objects, restriction rules, decisions and errors of the
//! commands module.
//!
//! The types mirror the wire contract consumed by `plangent-node` and the
//! TypeScript adapters. Rules are passed to every evaluation call; the module
//! never stores or caches them.

use serde::{Deserialize, Serialize};

/// Result alias used by every command and policy operation.
pub type CommandsResult<T> = Result<T, CommandsError>;

/// Kind of operation a restriction rule matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestrictionKind {
    /// Shell command text.
    Command,
    /// File path read by an agent.
    ReadFile,
    /// File path changed or removed by an agent.
    WriteFile,
}

/// How a restriction rule pattern is matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestrictionMatchMode {
    /// For `read_file` and `write_file`.
    Glob,
    /// For `command`: case-insensitive substring.
    Substring,
    /// For `command`: regular expression.
    Regex,
}

/// Action applied when a restriction rule matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestrictionAction {
    /// Ask the developer for confirmation.
    Ask,
    /// Refuse the operation.
    Deny,
}

/// One active restriction rule passed to the evaluation engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestrictionRule {
    /// Rule identifier.
    pub id: String,
    /// Operation kind.
    pub kind: RestrictionKind,
    /// Pattern matched according to `match_mode`.
    pub pattern: String,
    /// Pattern matching mode.
    pub match_mode: RestrictionMatchMode,
    /// Action on match.
    pub action: RestrictionAction,
    /// Human-readable rule title (never contains secret values).
    pub title: String,
}

/// Session permission policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionPolicy {
    /// Read-only session: reads and plain read shell commands only.
    ReadOnly,
    /// Ask the developer for every non-trivial operation.
    Ask,
    /// Automatically allow reads, edits and simple plain commands.
    AllowEdits,
    /// Automatically allow everything not restricted.
    AllowAll,
}

/// Write restrictions scoped to the session working folder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteScopeRule {
    /// Standard policy and folder-scope checks apply.
    #[default]
    Standard,
    /// Writes are allowed only inside the session root (for example,
    /// `code-fixer`).
    RootOnly,
    /// Writes are allowed only inside the session root; delete/move and shell
    /// file writes are refused (for example, `conflict-resolver`).
    RootOnlyNoDeleteMove,
}

/// Folders available to a session.
///
/// `root` is the session working folder (the workspace root for glob
/// matching), kept separately from `writable` because sessions such as a
/// private MR review have a root but no writable folders. When `root` is
/// absent, `writable[0]` is used for backward compatibility. Relative paths
/// resolve against the root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderScope {
    /// Session working folder; falls back to `writable[0]` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    /// Folders where writes are allowed.
    pub writable: Vec<String>,
    /// Folders where writes are forbidden.
    #[serde(default)]
    pub read_only: Vec<String>,
    /// Whether writes without touched paths or outside writable roots are
    /// refused instead of asked.
    #[serde(default)]
    pub restrict_writes: bool,
    /// Whether reads and searches outside `[root, writable..., read_only...]`
    /// are refused instead of allowed.
    #[serde(default)]
    pub restrict_reads: bool,
}

/// Normalized permission request data extracted from an ACP tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallContext {
    /// ACP tool kind (`read`, `edit`, `delete`, `move`, `search`, `execute`,
    /// `think`, `other`, ...).
    #[serde(default)]
    pub kind: Option<String>,
    /// Tool title; adapters sometimes put the shell command or arguments here.
    #[serde(default)]
    pub title: Option<String>,
    /// Adapter-specific raw input.
    #[serde(default)]
    pub raw_input: serde_json::Value,
    /// Paths reported in tool locations.
    #[serde(default)]
    pub locations: Vec<String>,
    /// Paths reported in diff content blocks.
    #[serde(default)]
    pub diff_paths: Vec<String>,
}

/// Request to evaluate an ACP/MCP permission call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluatePermissionRequest {
    /// Session permission policy.
    pub policy: PermissionPolicy,
    /// Tool call being authorized.
    pub tool_call: ToolCallContext,
    /// Session folders scope.
    #[serde(default)]
    pub scope: Option<FolderScope>,
    /// Session role (`conflict-resolver`, `code-fixer`, ...).
    #[serde(default)]
    pub role: Option<String>,
    /// Whether native `execute` calls must be redirected to `run_command`.
    #[serde(default)]
    pub redirect_commands: bool,
    /// Whether the call is one of Plangent's own MCP tools.
    #[serde(default)]
    pub is_application_tool: bool,
    /// Effective restriction rules for the session project.
    #[serde(default)]
    pub rules: Vec<RestrictionRule>,
    /// Actual command working folder; when absent, `scope.root` (or
    /// `scope.writable[0]`) is used for resolving command paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Effective write scope restriction; falls back to the legacy `role`.
    #[serde(default)]
    pub write_scope: Option<WriteScopeRule>,
}

/// Kind of filesystem operation evaluated by [`EvaluateFsRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsOperationKind {
    /// Read a text file.
    Read,
    /// Write a text file.
    Write,
}

/// Request to evaluate an ACP filesystem operation (`fs/read_text_file`,
/// `fs/write_text_file`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluateFsRequest {
    /// Session permission policy.
    pub policy: PermissionPolicy,
    /// Filesystem operation kind.
    pub operation: FsOperationKind,
    /// Target file path.
    pub path: String,
    /// Session folders scope.
    #[serde(default)]
    pub scope: Option<FolderScope>,
    /// Session role.
    #[serde(default)]
    pub role: Option<String>,
    /// Effective restriction rules for the session project.
    #[serde(default)]
    pub rules: Vec<RestrictionRule>,
    /// Effective write scope restriction; falls back to the legacy `role`.
    #[serde(default)]
    pub write_scope: Option<WriteScopeRule>,
}

/// Outcome of a permission evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionOutcome {
    /// Operation is allowed.
    Allow,
    /// Developer confirmation is required.
    Ask,
    /// Operation is refused.
    Deny,
}

/// Reason category of a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionReasonKind {
    /// Standard session policy or role decision.
    Policy,
    /// A user restriction rule matched.
    RestrictionRule,
    /// A writing Git command in the shell was refused.
    GitWriteRefused,
    /// Native `execute` must go through `run_command`.
    ShellRoutingRedirect,
    /// Plain shell file write was refused by policy or scope checks.
    ShellFileWriteRefused,
    /// Path lies outside the allowed session scope.
    OutsideScope,
}

/// Information about the restriction rule that produced a decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchedRuleInfo {
    /// Rule identifier.
    pub id: String,
    /// Operation kind.
    pub kind: RestrictionKind,
    /// Configured action.
    pub action: RestrictionAction,
    /// Rule title.
    pub title: String,
    /// Rule pattern.
    pub pattern: String,
}

/// Final permission decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluationDecision {
    /// Decision outcome.
    pub outcome: DecisionOutcome,
    /// Why the decision was made.
    pub reason_kind: DecisionReasonKind,
    /// Rule that matched, when `reason_kind == RestrictionRule`.
    pub matched_rule: Option<MatchedRuleInfo>,
}

/// Request to run a shell command with heavy-slot queueing, timeout,
/// cancellation and output trimming.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRequest {
    /// Session or operation that owns the log and slot entries.
    pub owner: String,
    /// Shell command line executed through the platform shell.
    pub command: String,
    /// Working folder of the child process.
    pub cwd: String,
    /// Environment variables merged over the inherited process environment.
    #[serde(default)]
    pub env: std::collections::HashMap<String, String>,
    /// Whether the command waits for a heavy slot before starting.
    pub heavy: bool,
    /// Maximum run time in milliseconds before the process tree is stopped.
    pub timeout_ms: u64,
    /// Optional maximum wait time in the heavy queue in milliseconds.
    #[serde(default)]
    pub queue_timeout_ms: Option<u64>,
    /// Output character limit returned to the agent; defaults to 12000.
    #[serde(default)]
    pub max_chars: Option<usize>,
    /// Slot limit for this launch; `0` selects the automatic calculation.
    #[serde(default)]
    pub slot_limit: usize,
}

/// Result of a finished (or cancelled / timed out) command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandResult {
    /// Short command identifier used by `command_output`.
    pub id: String,
    /// Process exit code, when available.
    pub exit_code: Option<i32>,
    /// Termination signal name on Unix, when available.
    pub signal: Option<String>,
    /// Whether the run timeout stopped the command.
    pub timed_out: bool,
    /// Whether the cancellation token stopped the command or its queue wait.
    pub cancelled: bool,
    /// Whether the heavy queue timeout expired before a slot was granted.
    pub queue_timed_out: bool,
    /// Milliseconds spent waiting for a heavy slot.
    pub waited_ms: u64,
    /// Milliseconds the process ran.
    pub ran_ms: u64,
    /// Cleaned and trimmed output returned to the agent.
    pub output: String,
    /// Number of output lines omitted from the trimmed output.
    pub omitted_lines: usize,
}

/// Project launch command found in project files (package.json scripts,
/// mise tasks, Makefile targets, builder manifests and other supported
/// ecosystems).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchCommand {
    /// Stable identifier: `"{source}:{cwd_or_dot}:{key}"`.
    pub id: String,
    /// Display name (`"dev"` at the root or `"{rel}: {name}"` in a subfolder).
    pub name: String,
    /// Ready-to-run shell command.
    pub command: String,
    /// Command source (manifest file name or `"mise"`).
    pub source: String,
    /// Working folder in POSIX format relative to `root`; omitted from JSON
    /// for the project root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional task description; omitted from JSON when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Query for a slice of a finished command's full log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandLogQuery {
    /// Owner of the session that ran the command.
    pub owner: String,
    /// Identifier returned in [`CommandResult::id`].
    pub command_id: String,
    /// Case-insensitive regular expression selecting lines with `number: line`.
    #[serde(default)]
    pub grep: Option<String>,
    /// First 1-based line to return when `grep` is absent; defaults to 1.
    #[serde(default)]
    pub from: Option<usize>,
    /// Maximum number of lines when `grep` is absent; defaults to 200.
    #[serde(default)]
    pub count: Option<usize>,
    /// Maximum text characters to return; defaults to 12000.
    #[serde(default)]
    pub max_chars: Option<usize>,
}

/// Slice of a command log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandLogSlice {
    /// Text of the selected lines.
    pub text: String,
    /// Total number of lines in the full log.
    pub total_lines: usize,
}

/// Snapshot of the heavy slot queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotStatus {
    /// Effective slot limit used for the snapshot.
    pub limit: usize,
    /// Commands currently holding a slot.
    pub running: Vec<SlotEntry>,
    /// Commands waiting for a slot in FIFO order.
    pub waiting: Vec<SlotEntry>,
}

/// One running or waiting command entry of the slot queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotEntry {
    /// Session or operation that owns the command.
    pub owner: String,
    /// Command line.
    pub command: String,
    /// Epoch milliseconds when the command began running or waiting.
    pub since_ms: u64,
}

/// Cancellation token for a command that is waiting in the queue or running.
pub trait CommandCancellation: Send + Sync {
    /// Whether cancellation has already been requested.
    fn is_cancelled(&self) -> bool;
    /// Future that completes when cancellation is requested.
    fn cancelled(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>>;
}

/// Error contract of the commands module.
#[derive(Debug, thiserror::Error)]
pub enum CommandsError {
    /// Invalid input data.
    #[error("{message}")]
    Validation {
        /// Human-readable description.
        message: String,
    },
    /// Requested command or log was not found for the owner.
    #[error("{message}")]
    NotFound {
        /// Human-readable description.
        message: String,
    },
    /// Filesystem or process I/O failure.
    #[error("{message}")]
    Io {
        /// Human-readable description.
        message: String,
    },
}

impl CommandsError {
    /// Stable wire code restored by the TypeScript adapter.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Validation { .. } => "validation",
            Self::NotFound { .. } => "not_found",
            Self::Io { .. } => "io",
        }
    }
}

impl From<std::io::Error> for CommandsError {
    fn from(error: std::io::Error) -> Self {
        Self::Io {
            message: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_spellings_match_the_contract() {
        assert_eq!(
            serde_json::to_string(&RestrictionKind::ReadFile).unwrap(),
            "\"read_file\""
        );
        assert_eq!(
            serde_json::to_string(&RestrictionMatchMode::Substring).unwrap(),
            "\"substring\""
        );
        assert_eq!(
            serde_json::to_string(&RestrictionAction::Deny).unwrap(),
            "\"deny\""
        );
        assert_eq!(
            serde_json::to_string(&PermissionPolicy::AllowEdits).unwrap(),
            "\"allow-edits\""
        );
        assert_eq!(
            serde_json::to_string(&DecisionReasonKind::ShellRoutingRedirect).unwrap(),
            "\"shell_routing_redirect\""
        );
        assert_eq!(
            serde_json::to_string(&WriteScopeRule::Standard).unwrap(),
            "\"standard\""
        );
        assert_eq!(
            serde_json::to_string(&WriteScopeRule::RootOnly).unwrap(),
            "\"root_only\""
        );
        assert_eq!(
            serde_json::to_string(&WriteScopeRule::RootOnlyNoDeleteMove).unwrap(),
            "\"root_only_no_delete_move\""
        );
    }

    #[test]
    fn restrict_reads_and_write_scope_default_when_omitted() {
        let request: EvaluatePermissionRequest = serde_json::from_str(
            r#"{
                "policy": "allow-all",
                "tool_call": { "kind": "read", "raw_input": {} },
                "scope": { "writable": ["C:/repo"] }
            }"#,
        )
        .expect("minimal request");
        let scope = request.scope.expect("scope");
        assert!(!scope.restrict_reads);
        assert_eq!(request.write_scope, None);

        let request: EvaluatePermissionRequest = serde_json::from_str(
            r#"{
                "policy": "allow-all",
                "tool_call": { "kind": "read", "raw_input": {} },
                "scope": { "writable": [], "restrict_reads": true },
                "write_scope": "root_only_no_delete_move"
            }"#,
        )
        .expect("request with new fields");
        assert!(request.scope.expect("scope").restrict_reads);
        assert_eq!(
            request.write_scope,
            Some(WriteScopeRule::RootOnlyNoDeleteMove)
        );

        let fs: EvaluateFsRequest = serde_json::from_str(
            r#"{
                "policy": "read-only",
                "operation": "read",
                "path": "README.md"
            }"#,
        )
        .expect("minimal fs request");
        assert_eq!(fs.scope, None);
        assert_eq!(fs.write_scope, None);
    }

    #[test]
    fn permission_request_accepts_optional_cwd_and_rules() {
        let request: EvaluatePermissionRequest = serde_json::from_str(
            r#"{
                "policy": "allow-all",
                "tool_call": { "kind": "execute", "raw_input": { "command": "cat .env" } }
            }"#,
        )
        .expect("minimal request");
        assert_eq!(request.policy, PermissionPolicy::AllowAll);
        assert!(request.rules.is_empty());
        assert_eq!(request.cwd, None);
        assert_eq!(request.tool_call.raw_input["command"], "cat .env");
    }

    #[test]
    fn launch_command_serializes_without_null_optional_fields() {
        let minimal = LaunchCommand {
            id: "package.json:.:dev".to_string(),
            name: "dev".to_string(),
            command: "npm run dev".to_string(),
            source: "package.json".to_string(),
            cwd: None,
            description: None,
        };
        let json = serde_json::to_string(&minimal).unwrap();
        assert_eq!(
            json,
            r#"{"id":"package.json:.:dev","name":"dev","command":"npm run dev","source":"package.json"}"#
        );
        let restored: LaunchCommand = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, minimal);

        let nested = LaunchCommand {
            id: "package.json:packages/web:dev".to_string(),
            name: "packages/web: dev".to_string(),
            command: "pnpm run dev".to_string(),
            source: "package.json".to_string(),
            cwd: Some("packages/web".to_string()),
            description: Some("nuxt dev".to_string()),
        };
        let json = serde_json::to_string(&nested).unwrap();
        assert_eq!(
            json,
            r#"{"id":"package.json:packages/web:dev","name":"packages/web: dev","command":"pnpm run dev","source":"package.json","cwd":"packages/web","description":"nuxt dev"}"#
        );
        let restored: LaunchCommand = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, nested);
    }
}
