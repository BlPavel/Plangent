//! Assistant domain module of the Plangent server.
//!
//! Level 2 crate that owns the global Plangent Assistant: the isolated `help/`
//! knowledge base, safe settings inspection with secret redaction, settings
//! proposals stored in `settings_proposals`, and the native
//! `plangent_chat::ChatContext` for the `"assistant"` context key. The crate
//! performs no cross-domain writes and never references transactional write
//! primitives of Level 1 domains; applying proposals belongs to the Level 3
//! `AssistantWorkflows` coordinator.

#![forbid(unsafe_code)]

use plangent_agents as _;
use plangent_chat as _;
use plangent_integrations as _;
use plangent_platform as _;
use plangent_projects as _;
use plangent_settings as _;
use plangent_utils as _;

pub mod api;
pub mod chat_context;
pub mod help;
pub mod inspect;
pub mod models;
pub mod ports;
pub mod proposals;
pub mod redaction;
pub mod repositories;

pub use api::Assistant;
pub use chat_context::{assistant_profile, AssistantChatContext, ASSISTANT_CONTEXT_KEY};
pub use models::{
    AgentInspection, AgentUpdatePatch, AppSettingsInspection, AssistantError, AssistantResult,
    ConnectionMetadata, CreateAssistantSessionInput, CreateSettingsProposalInput, GitSettingsPatch,
    GroupInspection, GroupRepoLinkUpdatePatch, HelpTopicDocument, HelpTopicSummary,
    PlangentOverview, PlangentTargetSettings, ProjectInspection, ProjectUpdatePatch,
    ProposalFreshness, QueueOrchestratorSettingsPatch, RoleAgentSettingsPatch, SafeProxyMetadata,
    SettingsChangeOp, SettingsDiffEntry, SettingsProposalScope, SettingsProposalStatus,
    SettingsProposalView, SourceUpdatePatch, StoredSettingsProposal, REDACTED,
};
pub use ports::McpConfigProvider;
pub use redaction::{
    is_secret_key, mask_config_value, mask_env_map, mask_extra_env_patch, redact_change_op,
    redact_diff_entry,
};
pub use repositories::sqlite::init_sqlite_schema;
pub use repositories::SettingsProposalsRepository;
