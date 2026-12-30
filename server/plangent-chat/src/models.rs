//! Public contracts of the chat domain.
//!
//! The types mirror the Rust-visible chat contract consumed by
//! `plangent-node`, `plangent-assistant` and future application domains. The
//! module is domain-pure: it contains no role names and no storage access.

use std::collections::BTreeMap;
use std::path::PathBuf;

use plangent_agents::{
    AgentSessionRecord, QueuedPromptRecord, SessionEventRecord, SessionIdlePolicy,
    StreamingSnapshot,
};
use plangent_commands::{
    CommandsError, FolderScope, PermissionPolicy, RestrictionAction, RestrictionKind,
    RestrictionRule, WriteScopeRule,
};
use plangent_projects::ProjectError;
use plangent_settings::SettingsError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Result alias used by every chat operation.
pub type ChatResult<T> = Result<T, ChatError>;

/// Domain error with a stable wire code and HTTP status.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChatError {
    /// Invalid input or configuration (HTTP 400, `validation`).
    #[error("{message}")]
    Validation {
        /// Human-readable description.
        message: String,
    },
    /// Requested entity does not exist (HTTP 404, `not_found`).
    #[error("{message}")]
    NotFound {
        /// Human-readable description.
        message: String,
    },
    /// Operation is forbidden for the session (HTTP 403, `forbidden`).
    #[error("{message}")]
    Forbidden {
        /// Human-readable description.
        message: String,
    },
    /// Operation conflicts with the active state of the session (HTTP 409,
    /// `conflict`).
    #[error("{message}")]
    Conflict {
        /// Human-readable description.
        message: String,
    },
    /// The session resolves to a context key without a registered owner.
    #[error("Unknown chat context: {key}")]
    UnknownContext {
        /// Unresolved context key.
        key: String,
    },
    /// Error forwarded from another domain with its original code and status.
    #[error("{message}")]
    Domain {
        /// Machine-readable error code.
        code: String,
        /// Human-readable description.
        message: String,
        /// HTTP status used by the transport layer.
        status: u16,
    },
    /// Internal failure (HTTP 500, `internal`).
    #[error("{message}")]
    Internal {
        /// Human-readable description.
        message: String,
    },
}

impl ChatError {
    /// Stable wire code restored by the TypeScript adapter.
    pub fn code(&self) -> &str {
        match self {
            Self::Validation { .. } => "validation",
            Self::NotFound { .. } => "not_found",
            Self::Forbidden { .. } => "forbidden",
            Self::Conflict { .. } => "conflict",
            Self::UnknownContext { .. } => "unknown_context",
            Self::Domain { code, .. } => code,
            Self::Internal { .. } => "internal",
        }
    }

    /// HTTP status restored by the TypeScript adapter.
    pub fn status(&self) -> u16 {
        match self {
            Self::Validation { .. } | Self::UnknownContext { .. } => 400,
            Self::NotFound { .. } => 404,
            Self::Forbidden { .. } => 403,
            Self::Conflict { .. } => 409,
            Self::Domain { status, .. } => *status,
            Self::Internal { .. } => 500,
        }
    }

    /// Builds a validation error.
    pub fn validation(message: impl Into<String>) -> Self {
        Self::Validation {
            message: message.into(),
        }
    }

    /// Builds a not-found error.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound {
            message: message.into(),
        }
    }

    /// Builds a forbidden error.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::Forbidden {
            message: message.into(),
        }
    }

    /// Builds a conflict error.
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict {
            message: message.into(),
        }
    }

    /// Builds an unknown-context error.
    pub fn unknown_context(key: impl Into<String>) -> Self {
        Self::UnknownContext { key: key.into() }
    }

    /// Builds an internal error.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal {
            message: message.into(),
        }
    }

    fn domain(code: impl Into<String>, message: impl Into<String>, status: u16) -> Self {
        Self::Domain {
            code: code.into(),
            message: message.into(),
            status,
        }
    }
}

impl From<plangent_agents::AgentsError> for ChatError {
    fn from(error: plangent_agents::AgentsError) -> Self {
        Self::domain(error.code(), error.to_string(), error.status())
    }
}

impl From<CommandsError> for ChatError {
    fn from(error: CommandsError) -> Self {
        let status = match error {
            CommandsError::Validation { .. } => 400,
            CommandsError::NotFound { .. } => 404,
            CommandsError::Io { .. } => 500,
        };
        Self::domain(error.code(), error.to_string(), status)
    }
}

impl From<SettingsError> for ChatError {
    fn from(error: SettingsError) -> Self {
        Self::domain(error.code(), error.to_string(), error.status())
    }
}

impl From<ProjectError> for ChatError {
    fn from(error: ProjectError) -> Self {
        Self::domain(error.code(), error.to_string(), error.status())
    }
}

/// Permission policy mode of a chat context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyMode {
    /// The session is always read-only.
    FixedReadOnly,
    /// The session policy can be changed through the declared default.
    Configurable {
        /// Default policy of a configurable session.
        default_policy: PermissionPolicy,
    },
}

/// When the adapter should be switched to the discussion (plan/read-only) mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscussionMode {
    /// Never enable discussion mode automatically.
    Never,
    /// Enable discussion mode for read-only sessions.
    WhenReadOnly,
    /// Always enable discussion mode.
    Always,
}

/// Filesystem access mode of a chat context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileAccessMode {
    /// Access is limited to the session workspace roots.
    Workspace,
    /// Filesystem access is disabled.
    None,
    /// Read-only access to every registered project (`kind = 'project'`);
    /// writes and paths outside projects are refused, and `read_file` rules
    /// are evaluated per path owner.
    AllProjectsReadOnly,
}

/// Declarative Plangent-level slash command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatCommandSpec {
    /// Command name without the leading slash.
    pub name: String,
    /// Human-readable description shown to the developer.
    pub description: String,
    /// Text that replaces the slash command in the outbound prompt.
    pub prompt_template: String,
    /// Whether the explicit `/agent:<name>` form bypasses a colliding
    /// adapter command and expands as the Plangent command.
    pub allow_agent_namespace_bypass: bool,
}

/// Behavior when a turn ends while the session still reports `thinking`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnEndBehavior {
    /// Status persisted after the turn.
    pub status: String,
    /// Reason used in configurable sessions.
    pub reason: String,
    /// Reason used in read-only sessions.
    pub readonly_reason: String,
}

/// Flags of standard system instructions in the outbound prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptGuidanceFlags {
    /// Include shell/file tool routing guidance.
    pub include_command_guidance: bool,
    /// Include Git tool routing guidance.
    pub include_git_guidance: bool,
    /// Include Plangent MCP tool guidance.
    pub include_mcp_guidance: bool,
    /// Include Markdown file-link guidance.
    pub include_file_link_guidance: bool,
}

/// Static declarative rules of one chat context type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatProfile {
    /// Fixed or configurable permission policy.
    pub policy_mode: PolicyMode,
    /// Discussion-mode behavior.
    pub discussion_mode: DiscussionMode,
    /// Ignore saved read-only/plan/discuss preferences for editing sessions.
    pub ignore_readonly_preferred_mode: bool,
    /// Whether the adapter may rename the session automatically.
    pub auto_title: bool,
    /// Whether the session may switch to another agent between turns.
    pub allow_agent_switch: bool,
    /// Whether the developer may approve Git actions for a whole turn.
    pub allow_git_for_turn: bool,
    /// Whether the context permits shell commands through `run_command`.
    pub allow_shell_commands: bool,
    /// Filesystem access mode.
    pub file_access: FileAccessMode,
    /// Write scope rule passed to the policy evaluator.
    pub write_scope: WriteScopeRule,
    /// Require verified filesystem interception of the selected adapter at
    /// `create_session`, `start_session` and `switch_agent`.
    pub require_verified_fs_interception: bool,
    /// Idle timing policy of live sessions.
    pub idle_policy: SessionIdlePolicy,
    /// Turn-end behavior.
    pub turn_end: TurnEndBehavior,
    /// Enable recovery for an unexplained routing refusal behind a generic
    /// permission error.
    pub recover_unexplained_routing: bool,
    /// Declarative Plangent slash commands available in the context.
    pub slash_commands: Vec<ChatCommandSpec>,
    /// Standard prompt guidance flags.
    pub guidance: PromptGuidanceFlags,
    /// Whether the context has the `run_command` MCP tool.
    pub has_run_command_tool: bool,
    /// Whether the context has the `git_action` MCP tool.
    pub has_git_action_tool: bool,
}

/// Options of `send_prompt`. They are persisted with a queued prompt while a
/// turn is active.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendPromptOptions {
    /// Git actions are approved for this turn.
    pub git_for_turn: bool,
    /// The message was sent by the developer from the UI. When `true`,
    /// `ChatService` unconditionally publishes `ChatEvent::DeveloperMessage`
    /// with the original `content_blocks`; domain filtering (including
    /// interview responses) happens outside `plangent-chat`.
    pub from_developer: bool,
}

/// Request for dynamic turn context before a session start or turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnContextRequest {
    /// Session identifier.
    pub session_id: String,
    /// Whether the context is prepared for the session boot.
    pub for_boot: bool,
    /// Extracted text of the outbound user message.
    pub prompt_text: String,
    /// Git actions are approved for this turn.
    pub git_for_turn: bool,
    /// The session needs the chat history replayed with this message.
    pub needs_context: bool,
    /// The session has already received its domain briefing.
    pub briefed: bool,
    /// The adapter supports HTTP MCP servers.
    pub mcp_http: bool,
}

/// Dynamic context of a turn supplied by the chat context owner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DynamicTurnContext {
    /// Working directory of the adapter process.
    pub cwd: PathBuf,
    /// Roots where writes are allowed.
    pub writable_roots: Vec<PathBuf>,
    /// Additional roots where only reads are allowed.
    pub extra_read_only_roots: Vec<PathBuf>,
    /// Explicit folder scope (for example an isolated iteration scope).
    pub folder_scope_override: Option<FolderScope>,
    /// Extra environment variables layered over host and agent variables.
    pub extra_env: BTreeMap<String, String>,
    /// MCP servers with the session token.
    pub mcp_servers: Vec<Value>,
    /// System/briefing blocks prepared by the context owner.
    pub system_blocks: Vec<Value>,
    /// Text used to resolve explicitly mentioned `@key` references; `None`
    /// falls back to the prompt text.
    pub reference_query_text: Option<String>,
    /// Whether this turn marks the session as briefed.
    pub marks_briefed: bool,
}

/// Context of one command executed through `run_command`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandExecutionContext {
    /// Session root working directory.
    pub root: PathBuf,
    /// Roots where writes are allowed.
    pub writable_roots: Vec<PathBuf>,
    /// Additional roots where only reads are allowed.
    pub extra_read_only_roots: Vec<PathBuf>,
    /// Extra environment variables of the session.
    pub extra_env: BTreeMap<String, String>,
}

/// Transport-independent chat event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum ChatEvent {
    /// Persisted session event.
    SessionEvent {
        /// Session identifier.
        session_id: String,
        /// Stored event.
        event: SessionEventRecord,
    },
    /// Session row changed.
    SessionUpdated {
        /// Updated session.
        session: AgentSessionRecord,
    },
    /// Session row was deleted.
    SessionDeleted {
        /// Deleted session identifier.
        session_id: String,
        /// Owning project identifier, when any.
        project_id: Option<String>,
        /// Owning task identifier, when any.
        task_id: Option<String>,
    },
    /// Live streaming text chunk.
    StreamDelta {
        /// Session identifier.
        session_id: String,
        /// Stream kind (`assistant` or `thought`).
        stream_kind: String,
        /// Text chunk.
        text: String,
    },
    /// Prompt queue changed.
    QueueChanged {
        /// Session identifier.
        session_id: String,
    },
    /// The session started thinking.
    Thinking {
        /// Session identifier.
        session_id: String,
    },
    /// A turn started with the given prompt text.
    TurnStarted {
        /// Session identifier.
        session_id: String,
        /// Prompt text.
        text: String,
    },
    /// Developer message sent with `from_developer = true`. Preserves the
    /// original `content_blocks` (including `_meta`) so external subscribers
    /// apply their own domain filters.
    DeveloperMessage {
        /// Session identifier.
        session_id: String,
        /// Sequence number of the stored user event.
        seq: i64,
        /// Extracted message text.
        text: String,
        /// Original content blocks including `_meta`.
        content_blocks: Vec<Value>,
        /// Last assistant text before this message.
        previous_assistant_text: String,
    },
    /// Turn finished.
    TurnEnded {
        /// Session identifier.
        session_id: String,
    },
    /// The session has no pending work.
    TurnIdle {
        /// Session identifier.
        session_id: String,
    },
    /// The session entered an error state.
    ErrorState {
        /// Session identifier.
        session_id: String,
        /// Human-readable reason.
        reason: String,
    },
}

/// Summary of a matched restriction rule without the internal `pattern`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestrictionRuleSummary {
    /// Rule identifier.
    pub id: String,
    /// Human-readable rule title.
    pub title: String,
    /// Matched operation kind.
    pub kind: RestrictionKind,
    /// Configured action.
    pub action: RestrictionAction,
}

impl RestrictionRuleSummary {
    /// Copies only the public rule fields; the pattern never leaves the policy.
    pub fn from_rule(rule: &RestrictionRule) -> Self {
        Self {
            id: rule.id.clone(),
            title: rule.title.clone(),
            kind: rule.kind,
            action: rule.action,
        }
    }
}

/// Pending developer confirmation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingPermission {
    /// Permission request identifier.
    pub permission_id: String,
    /// Session identifier.
    pub session_id: String,
    /// ACP tool call object.
    pub tool_call: Value,
    /// Permission options.
    pub options: Vec<Value>,
    /// Matched restriction rule summary, when the request came from a rule.
    pub restriction_rule: Option<RestrictionRuleSummary>,
}

/// Summary of a chat command shown in the snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatCommandSummary {
    /// Command name without the leading slash.
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// Command source (`plangent` for declarative chat commands).
    pub source: String,
}

/// Chat state snapshot for the UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatSnapshot {
    /// Session row.
    pub session: AgentSessionRecord,
    /// Available commands.
    pub commands: Vec<ChatCommandSummary>,
    /// Queued prompts.
    pub queue: Vec<QueuedPromptRecord>,
    /// Live streaming state, when text is being accumulated.
    pub streaming: Option<StreamingSnapshot>,
    /// Pending developer confirmations.
    pub permissions: Vec<PendingPermission>,
}

/// Availability of a chat session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAvailability {
    /// The session has an active or starting turn.
    pub busy: bool,
    /// The session can resume its adapter conversation.
    pub resumable: bool,
    /// The session is available for a new turn.
    pub available: bool,
    /// The adapter session is starting.
    pub booting: bool,
}

/// Result of a native harness `PreToolUse` hook check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeToolDecision {
    /// Whether the operation is allowed.
    pub allowed: bool,
    /// Denial reason when the operation is refused.
    pub reason: Option<String>,
}

/// Input of `run_session_command`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCommandInput {
    /// Command line.
    pub command: String,
    /// Optional working folder relative to the session root or absolute.
    pub cwd: Option<String>,
    /// Whether the command waits for a heavy slot.
    pub heavy: bool,
    /// Timeout in seconds.
    pub timeout_seconds: u64,
}

/// Result of `run_session_command`.
pub type SessionCommandOutcome = plangent_commands::CommandResult;

/// Service-wide configuration of `ChatService`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatServiceConfig {
    /// Client version reported to the adapter.
    pub client_version: String,
    /// Local native-tool hook endpoint URL.
    pub native_tool_hook_url: String,
    /// Bearer token of the process-wide native-tool hook endpoint.
    pub native_tool_bearer_token: String,
}

impl Default for ChatServiceConfig {
    fn default() -> Self {
        Self {
            client_version: "0.0.0".to_string(),
            native_tool_hook_url: "http://127.0.0.1:3001/mcp/native-tool".to_string(),
            native_tool_bearer_token: uuid::Uuid::new_v4().simple().to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plangent_commands::{RestrictionMatchMode, RestrictionRule};
    use serde_json::json;

    fn sample_profile() -> ChatProfile {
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
            write_scope: WriteScopeRule::Standard,
            require_verified_fs_interception: false,
            idle_policy: SessionIdlePolicy::default(),
            turn_end: TurnEndBehavior {
                status: "ready".to_string(),
                reason: String::new(),
                readonly_reason: "Обсуждение завершено".to_string(),
            },
            recover_unexplained_routing: false,
            slash_commands: Vec::new(),
            guidance: PromptGuidanceFlags {
                include_command_guidance: true,
                include_git_guidance: true,
                include_mcp_guidance: true,
                include_file_link_guidance: true,
            },
            has_run_command_tool: true,
            has_git_action_tool: true,
        }
    }

    fn sample_session() -> AgentSessionRecord {
        AgentSessionRecord {
            id: "session-1".to_string(),
            project_id: None,
            task_id: None,
            step_ids: Vec::new(),
            role: "assistant".to_string(),
            agent_id: "agent-claude".to_string(),
            model: "claude".to_string(),
            acp_session_id: None,
            title: "Новый чат".to_string(),
            status: "ready".to_string(),
            reason: String::new(),
            policy: "read-only".to_string(),
            metadata: json!({}),
            created_at: "2026-01-01 00:00:00".to_string(),
            updated_at: "2026-01-01 00:00:00".to_string(),
            last_message_at: None,
        }
    }

    #[test]
    fn profile_and_options_round_trip_through_json() {
        let profile = sample_profile();
        let restored: ChatProfile =
            serde_json::from_value(serde_json::to_value(&profile).unwrap()).unwrap();
        assert_eq!(restored, profile);
        let auto = ChatProfile {
            policy_mode: PolicyMode::FixedReadOnly,
            file_access: FileAccessMode::AllProjectsReadOnly,
            ..profile.clone()
        };
        let value = serde_json::to_value(&auto).unwrap();
        assert_eq!(value["policy_mode"], json!("fixed_read_only"));
        assert_eq!(value["file_access"], json!("all_projects_read_only"));
        assert_eq!(value["write_scope"], json!("standard"));

        let options = SendPromptOptions {
            git_for_turn: true,
            from_developer: true,
        };
        let restored: SendPromptOptions =
            serde_json::from_value(serde_json::to_value(options).unwrap()).unwrap();
        assert_eq!(restored, options);
        assert_eq!(
            serde_json::to_value(SendPromptOptions::default()).unwrap(),
            json!({"git_for_turn": false, "from_developer": false})
        );
    }

    #[test]
    fn developer_message_event_keeps_original_content_blocks_with_meta() {
        let content_blocks = vec![json!({
            "type": "text",
            "text": "answer",
            "_meta": { "plangent_interview": { "round_seq": 2 } }
        })];
        let event = ChatEvent::DeveloperMessage {
            session_id: "session-1".to_string(),
            seq: 7,
            text: "answer".to_string(),
            content_blocks: content_blocks.clone(),
            previous_assistant_text: "question".to_string(),
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["kind"], json!("developer_message"));
        assert_eq!(
            value["content_blocks"][0]["_meta"]["plangent_interview"]["round_seq"],
            json!(2)
        );
        assert_eq!(value["previous_assistant_text"], json!("question"));
        let restored: ChatEvent = serde_json::from_value(value).unwrap();
        assert_eq!(restored, event);
    }

    #[test]
    fn restriction_rule_summary_never_contains_pattern() {
        let rule = RestrictionRule {
            id: "rule-1".to_string(),
            kind: RestrictionKind::ReadFile,
            pattern: "secrets/**".to_string(),
            match_mode: RestrictionMatchMode::Glob,
            action: RestrictionAction::Ask,
            title: "Secrets".to_string(),
        };
        let summary = RestrictionRuleSummary::from_rule(&rule);
        let value = serde_json::to_value(&summary).unwrap();
        assert_eq!(value["id"], json!("rule-1"));
        assert_eq!(value["kind"], json!("read_file"));
        assert_eq!(value["action"], json!("ask"));
        assert!(value.get("pattern").is_none());
        let text = serde_json::to_string(&summary).unwrap();
        assert!(!text.contains("secrets/**"));
    }

    #[test]
    fn snapshot_availability_and_decision_contracts_round_trip() {
        let permission = PendingPermission {
            permission_id: "permission-1".to_string(),
            session_id: "session-1".to_string(),
            tool_call: json!({"toolCallId": "call-1", "title": "Run"}),
            options: vec![json!({"optionId": "allow", "kind": "allow_once"})],
            restriction_rule: None,
        };
        let snapshot = ChatSnapshot {
            session: sample_session(),
            commands: vec![ChatCommandSummary {
                name: "interview".to_string(),
                description: "Interview".to_string(),
                source: "plangent".to_string(),
            }],
            queue: Vec::new(),
            streaming: Some(StreamingSnapshot {
                text: "partial".to_string(),
                kind: "assistant".to_string(),
            }),
            permissions: vec![permission],
        };
        let restored: ChatSnapshot =
            serde_json::from_value(serde_json::to_value(&snapshot).unwrap()).unwrap();
        assert_eq!(restored, snapshot);

        let availability = SessionAvailability {
            busy: true,
            resumable: true,
            available: false,
            booting: false,
        };
        let restored: SessionAvailability =
            serde_json::from_value(serde_json::to_value(availability).unwrap()).unwrap();
        assert_eq!(restored, availability);

        let decision = NativeToolDecision {
            allowed: false,
            reason: Some("denied".to_string()),
        };
        let restored: NativeToolDecision =
            serde_json::from_value(serde_json::to_value(decision).unwrap()).unwrap();
        assert!(!restored.allowed);
        assert_eq!(restored.reason.as_deref(), Some("denied"));

        let input = SessionCommandInput {
            command: "npm test".to_string(),
            cwd: Some(".".to_string()),
            heavy: true,
            timeout_seconds: 600,
        };
        assert_eq!(
            serde_json::from_value::<SessionCommandInput>(serde_json::to_value(&input).unwrap())
                .unwrap(),
            input
        );
    }

    #[test]
    fn chat_errors_expose_stable_codes_and_statuses() {
        assert_eq!(ChatError::validation("bad").code(), "validation");
        assert_eq!(ChatError::validation("bad").status(), 400);
        assert_eq!(ChatError::forbidden("no").status(), 403);
        assert_eq!(ChatError::conflict("busy").status(), 409);
        assert_eq!(
            ChatError::unknown_context("missing").code(),
            "unknown_context"
        );
        assert_eq!(ChatError::unknown_context("missing").status(), 400);
        assert_eq!(ChatError::internal("boom").status(), 500);

        let agents = plangent_agents::AgentsError::conflict("busy");
        let converted = ChatError::from(agents);
        assert_eq!(converted.code(), "conflict");
        assert_eq!(converted.status(), 409);
        assert_eq!(converted.to_string(), "busy");

        let commands = CommandsError::NotFound {
            message: "missing".to_string(),
        };
        let converted = ChatError::from(commands);
        assert_eq!(converted.code(), "not_found");
        assert_eq!(converted.status(), 404);

        let projects = ProjectError::Validation {
            message: "bad project".to_string(),
        };
        let converted = ChatError::from(projects);
        assert_eq!(converted.code(), "validation");
        assert_eq!(converted.status(), 400);
    }

    #[test]
    fn service_config_has_a_generated_bearer_token() {
        let first = ChatServiceConfig::default();
        let second = ChatServiceConfig::default();
        assert!(!first.native_tool_bearer_token.is_empty());
        assert_ne!(
            first.native_tool_bearer_token,
            second.native_tool_bearer_token
        );
    }
}
