//! Chat domain module of the Plangent server.
//!
//! Level 2 crate that owns the domain-independent mechanics of agent chats:
//! public contracts and ports, the isolated context registry model, in-memory
//! turn state, outbound prompt assembly and bounded tool-failure recovery. It
//! depends directly on the Level 1 crates `plangent-agents`,
//! `plangent-commands`, `plangent-settings` and `plangent-projects`, and never
//! knows application roles, domain metadata or domain artifacts.

#![forbid(unsafe_code)]

use plangent_agents as _;
use plangent_commands as _;
use plangent_projects as _;
use plangent_settings as _;

pub mod agent_bridge;
pub mod api;
pub mod message_builder;
pub mod models;
pub mod policy;
pub mod ports;
pub mod recovery;
pub mod shell_execution;
pub mod turn_state;

pub use api::ChatService;
pub use message_builder::{
    build_prompt_blocks, command_redirect_reason, content_text, expand_slash_commands,
    git_tool_guidance, guidance_text, reference_block, text_block, transcript_text, BuiltPrompt,
    PromptBuildInput, TRANSCRIPT_CHAR_LIMIT,
};
pub use models::{
    ChatCommandSpec, ChatCommandSummary, ChatError, ChatEvent, ChatProfile, ChatResult,
    ChatServiceConfig, ChatSnapshot, CommandExecutionContext, DiscussionMode, DynamicTurnContext,
    FileAccessMode, NativeToolDecision, PendingPermission, PolicyMode, PromptGuidanceFlags,
    RestrictionRuleSummary, SendPromptOptions, SessionAvailability, SessionCommandInput,
    SessionCommandOutcome, TurnContextRequest, TurnEndBehavior,
};
pub use ports::{ApplicationToolRecognizer, ChatContext, ChatEventSink, ContextKeyResolver};
pub use recovery::{
    classify_failure, command_preview, failure_for_decision, recovery_instruction,
    silent_failure_notice, DecisionFailureInput, FollowUpContext, RecoveryTracker, ToolFailure,
    ToolFailureKind, MAX_TOOL_RECOVERIES,
};
pub use turn_state::{
    ActiveTurn, PermissionResolution, TurnStates, MAX_APPROVED_NATIVE_TOOLS, MAX_REJECTED_RULES,
};
