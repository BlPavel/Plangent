//! Data types and error contract of the Assistant domain.
//!
//! Public contracts match the architecture decisions D2, D5, D6 and D8. The
//! public `SettingsProposalView` never contains `before_snapshot` or raw
//! secret values; the internal `StoredSettingsProposal` keeps the raw
//! operations and snapshot for `AssistantWorkflows`.

use std::collections::BTreeMap;
use std::ops::Deref;

use plangent_agents::AgentsError;
use plangent_chat::models::ChatError;
use plangent_integrations::models::{AuthStrategy, CredentialMode, IntegrationError};
use plangent_projects::models::{
    DocsSelection, GroupRepoLink, GroupRepoLinkCopyRule, GroupRepoLinkPatch, ProjectError,
    ProjectKind, SourceType,
};
use plangent_settings::models::{
    AgentPatch, AgentRecord, FeedbackSettingsPatch, FeedbackSettingsState, LayoutProfile,
    PartialGitSettings, ResolvedGitSettings, SettingsError, GIT_SETTING_FIELDS,
};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Placeholder value written into public views for secret values.
pub const REDACTED: &str = "[REDACTED]";

/// Result alias used by every Assistant operation.
pub type AssistantResult<T> = Result<T, AssistantError>;

/// Domain error with a stable wire code and HTTP status.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AssistantError {
    /// Invalid input, operation or target (HTTP 400, `validation`).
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
    /// The operation is forbidden (HTTP 403, `forbidden`).
    #[error("{message}")]
    Forbidden {
        /// Human-readable description.
        message: String,
    },
    /// The operation conflicts with current state (HTTP 409, `conflict`).
    #[error("{message}")]
    Conflict {
        /// Human-readable description.
        message: String,
    },
    /// Error forwarded from another domain preserving its original code/status.
    #[error("{message}")]
    Domain {
        /// Machine-readable error code.
        code: String,
        /// Human-readable description.
        message: String,
        /// HTTP status used by transports.
        status: u16,
    },
    /// Internal database, filesystem or serialization failure (HTTP 500).
    #[error("{message}")]
    Internal {
        /// Human-readable description.
        message: String,
    },
}

impl AssistantError {
    /// Stable wire code restored by adapters.
    pub fn code(&self) -> &str {
        match self {
            Self::Validation { .. } => "validation",
            Self::NotFound { .. } => "not_found",
            Self::Forbidden { .. } => "forbidden",
            Self::Conflict { .. } => "conflict",
            Self::Domain { code, .. } => code,
            Self::Internal { .. } => "internal",
        }
    }

    /// HTTP status restored by adapters.
    pub fn status(&self) -> u16 {
        match self {
            Self::Validation { .. } => 400,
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

    /// Builds an internal error.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal {
            message: message.into(),
        }
    }

    fn domain(code: &str, message: String, status: u16) -> Self {
        Self::Domain {
            code: code.to_string(),
            message,
            status,
        }
    }
}

impl From<plangent_platform::db::DbError> for AssistantError {
    fn from(error: plangent_platform::db::DbError) -> Self {
        Self::Internal {
            message: error.to_string(),
        }
    }
}

impl From<rusqlite::Error> for AssistantError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Internal {
            message: error.to_string(),
        }
    }
}

impl From<serde_json::Error> for AssistantError {
    fn from(error: serde_json::Error) -> Self {
        Self::Internal {
            message: error.to_string(),
        }
    }
}

impl From<std::io::Error> for AssistantError {
    fn from(error: std::io::Error) -> Self {
        Self::Internal {
            message: error.to_string(),
        }
    }
}

impl From<AgentsError> for AssistantError {
    fn from(error: AgentsError) -> Self {
        Self::domain(error.code(), error.to_string(), error.status())
    }
}

impl From<ChatError> for AssistantError {
    fn from(error: ChatError) -> Self {
        match error {
            ChatError::Validation { message } => Self::Validation { message },
            ChatError::NotFound { message } => Self::NotFound { message },
            ChatError::Forbidden { message } => Self::Forbidden { message },
            ChatError::Conflict { message } => Self::Conflict { message },
            ChatError::UnknownContext { .. } => {
                Self::domain(error.code(), error.to_string(), error.status())
            }
            ChatError::Domain {
                code,
                message,
                status,
            } => Self::domain(&code, message, status),
            ChatError::Internal { message } => Self::Internal { message },
        }
    }
}

impl From<SettingsError> for AssistantError {
    fn from(error: SettingsError) -> Self {
        Self::domain(error.code(), error.to_string(), error.status())
    }
}

impl From<ProjectError> for AssistantError {
    fn from(error: ProjectError) -> Self {
        Self::domain(error.code(), error.to_string(), error.status())
    }
}

impl From<IntegrationError> for AssistantError {
    fn from(error: IntegrationError) -> Self {
        Self::domain(error.code(), error.to_string(), error.status())
    }
}

impl From<AssistantError> for ChatError {
    fn from(error: AssistantError) -> Self {
        match error {
            AssistantError::Validation { message } => ChatError::Validation { message },
            AssistantError::NotFound { message } => ChatError::NotFound { message },
            AssistantError::Forbidden { message } => ChatError::Forbidden { message },
            AssistantError::Conflict { message } => ChatError::Conflict { message },
            AssistantError::Domain {
                code,
                message,
                status,
            } => ChatError::Domain {
                code,
                message,
                status,
            },
            AssistantError::Internal { message } => ChatError::Internal { message },
        }
    }
}

/// Scope of a settings proposal target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingsProposalScope {
    /// Global application settings (`target_id = None`).
    Global,
    /// One existing group (`kind = 'group'`).
    Group,
    /// One existing project (`kind = 'project'`).
    Project,
    /// One existing reference source (`kind = 'source'`).
    Source,
    /// One existing non-deleted agent.
    Agent,
}

impl SettingsProposalScope {
    /// Stable wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Group => "group",
            Self::Project => "project",
            Self::Source => "source",
            Self::Agent => "agent",
        }
    }

    /// Parses a stored or request scope value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "global" => Some(Self::Global),
            "group" => Some(Self::Group),
            "project" => Some(Self::Project),
            "source" => Some(Self::Source),
            "agent" => Some(Self::Agent),
            _ => None,
        }
    }
}

/// Lifecycle status of a settings proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingsProposalStatus {
    /// Waiting for the developer decision.
    Pending,
    /// Applied successfully.
    Applied,
    /// Rejected by the developer.
    Rejected,
    /// Target state changed after the card was created.
    Stale,
}

impl SettingsProposalStatus {
    /// Stable wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Applied => "applied",
            Self::Rejected => "rejected",
            Self::Stale => "stale",
        }
    }

    /// Parses a stored status value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "applied" => Some(Self::Applied),
            "rejected" => Some(Self::Rejected),
            "stale" => Some(Self::Stale),
            _ => None,
        }
    }
}

/// Wrapper around `PartialGitSettings` that rejects unknown keys at
/// deserialization time (so unsupported global proxy or arbitrary fields are
/// never silently dropped).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct GitSettingsPatch(pub PartialGitSettings);

impl GitSettingsPatch {
    /// Returns the inner partial settings.
    pub fn into_inner(self) -> PartialGitSettings {
        self.0
    }
}

impl Deref for GitSettingsPatch {
    type Target = PartialGitSettings;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<PartialGitSettings> for GitSettingsPatch {
    fn from(value: PartialGitSettings) -> Self {
        Self(value)
    }
}

impl<'de> Deserialize<'de> for GitSettingsPatch {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        let Some(object) = value.as_object() else {
            return Err(D::Error::custom("Invalid git settings"));
        };
        for key in object.keys() {
            if !GIT_SETTING_FIELDS.contains(&key.as_str()) {
                return Err(D::Error::custom(format!("Unknown git setting: {key}")));
            }
        }
        let partial = serde_json::from_value::<PartialGitSettings>(value)
            .map_err(|error| D::Error::custom(error.to_string()))?;
        Ok(Self(partial))
    }
}

/// Fields assigning agents to roles (stored in `git_settings` of global/group/project).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoleAgentSettingsPatch {
    /// Agent for commits and merge requests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_agent_id: Option<String>,
    /// Model of the git agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_agent_model: Option<String>,
    /// Effort of the git agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_agent_effort: Option<String>,
    /// Code review agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_agent_id: Option<String>,
    /// Model of the review agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_agent_model: Option<String>,
    /// Effort of the review agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_agent_effort: Option<String>,
    /// Default code review skill.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_skill_id: Option<String>,
    /// Fixer agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixer_agent_id: Option<String>,
    /// Model of the fixer agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixer_agent_model: Option<String>,
    /// Effort of the fixer agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixer_agent_effort: Option<String>,
    /// Fixer permission policy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixer_agent_policy: Option<String>,
    /// Conflict resolution agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_agent_id: Option<String>,
    /// Model of the conflict agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_agent_model: Option<String>,
    /// Effort of the conflict agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_agent_effort: Option<String>,
    /// Conflict resolution mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_mode: Option<String>,
    /// Whether the conflict agent starts automatically.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_auto_start: Option<bool>,
}

impl RoleAgentSettingsPatch {
    /// Field names of this patch in contract order.
    pub const FIELDS: [&'static str; 16] = [
        "git_agent_id",
        "git_agent_model",
        "git_agent_effort",
        "review_agent_id",
        "review_agent_model",
        "review_agent_effort",
        "review_skill_id",
        "fixer_agent_id",
        "fixer_agent_model",
        "fixer_agent_effort",
        "fixer_agent_policy",
        "conflict_agent_id",
        "conflict_agent_model",
        "conflict_agent_effort",
        "conflict_mode",
        "conflict_auto_start",
    ];

    /// Whether the patch sets no field.
    pub fn is_empty(&self) -> bool {
        self.git_agent_id.is_none()
            && self.git_agent_model.is_none()
            && self.git_agent_effort.is_none()
            && self.review_agent_id.is_none()
            && self.review_agent_model.is_none()
            && self.review_agent_effort.is_none()
            && self.review_skill_id.is_none()
            && self.fixer_agent_id.is_none()
            && self.fixer_agent_model.is_none()
            && self.fixer_agent_effort.is_none()
            && self.fixer_agent_policy.is_none()
            && self.conflict_agent_id.is_none()
            && self.conflict_agent_model.is_none()
            && self.conflict_agent_effort.is_none()
            && self.conflict_mode.is_none()
            && self.conflict_auto_start.is_none()
    }
}

/// Fields of queue and orchestrator settings (stored in `git_settings`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QueueOrchestratorSettingsPatch {
    /// Whether the queue orchestrator is enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orchestrator_enabled: Option<bool>,
    /// Orchestrator agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orchestrator_agent_id: Option<String>,
    /// Model of the orchestrator agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orchestrator_agent_model: Option<String>,
    /// Effort of the orchestrator agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orchestrator_agent_effort: Option<String>,
    /// Queue execution agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_agent_id: Option<String>,
    /// Model of the queue agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_agent_model: Option<String>,
    /// Effort of the queue agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_agent_effort: Option<String>,
}

impl QueueOrchestratorSettingsPatch {
    /// Field names of this patch in contract order.
    pub const FIELDS: [&'static str; 7] = [
        "orchestrator_enabled",
        "orchestrator_agent_id",
        "orchestrator_agent_model",
        "orchestrator_agent_effort",
        "queue_agent_id",
        "queue_agent_model",
        "queue_agent_effort",
    ];

    /// Whether the patch sets no field.
    pub fn is_empty(&self) -> bool {
        self.orchestrator_enabled.is_none()
            && self.orchestrator_agent_id.is_none()
            && self.orchestrator_agent_model.is_none()
            && self.orchestrator_agent_effort.is_none()
            && self.queue_agent_id.is_none()
            && self.queue_agent_model.is_none()
            && self.queue_agent_effort.is_none()
    }
}

fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Some(Option::<T>::deserialize(deserializer)?))
}

/// Partial update of a project or group record.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProjectUpdatePatch {
    /// Display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Unique key; explicit `null` clears it (rejected for projects/sources by
    /// `plangent-projects` validation).
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub key: Option<Option<String>>,
    /// Parent group; explicit `null` removes the project from its group.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub group_id: Option<Option<String>>,
    /// Description for agents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Default agent; explicit `null` clears it.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub default_agent_id: Option<Option<String>>,
    /// Hide from Git operations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hide_from_git: Option<bool>,
    /// Partial merge of `project.config.extra_env`: `Some(value)` sets a key,
    /// `None` removes it. Unmentioned keys and other config fields survive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_env: Option<BTreeMap<String, Option<String>>>,
    /// Partial merge of `project.git_settings`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_settings: Option<GitSettingsPatch>,
    /// Git setting keys to reset to the inherited value.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub git_settings_reset: Vec<String>,
}

/// Partial update of a reference source record.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SourceUpdatePatch {
    /// Display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Unique key; explicit `null` clears it.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub key: Option<Option<String>>,
    /// Parent group; explicit `null` removes group binding.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub group_id: Option<Option<String>>,
    /// Description for agents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Integration connection; explicit `null` clears it.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub connection_id: Option<Option<String>>,
    /// Provider-specific documentation configuration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docs_config: Option<Value>,
    /// Selected documentation nodes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docs_selection: Option<Vec<DocsSelection>>,
}

fn deserialize_present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer)
        .map(Some)
        .map_err(D::Error::custom)
}

fn deserialize_option_null_default<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Option::<T>::deserialize(deserializer)
        .map(|value| Some(value.unwrap_or_default()))
        .map_err(D::Error::custom)
}

/// Partial update of a group repository link (`scope = 'group'`).
///
/// Absent fields keep stored values; explicit `null` clears `copy_files` to
/// an empty array and hooks to empty strings; `null` for an endpoint or
/// `position` is rejected.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GroupRepoLinkUpdatePatch {
    /// New upstream project identifier.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present"
    )]
    pub upstream_project_id: Option<String>,
    /// New target project identifier.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present"
    )]
    pub target_project_id: Option<String>,
    /// New position.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present"
    )]
    pub position: Option<i64>,
    /// New file copy rules; `null` clears them.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_option_null_default"
    )]
    pub copy_files: Option<Vec<GroupRepoLinkCopyRule>>,
    /// New upstream completion hook; `null` clears it.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_option_null_default"
    )]
    pub after_complete: Option<String>,
    /// New target start hook; `null` clears it.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_option_null_default"
    )]
    pub before_start: Option<String>,
    /// New target finish hook; `null` clears it.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_option_null_default"
    )]
    pub before_finish: Option<String>,
}

impl GroupRepoLinkUpdatePatch {
    /// Converts to the projects-domain patch used by validation and Level 3.
    pub fn to_project_patch(&self) -> GroupRepoLinkPatch {
        GroupRepoLinkPatch {
            upstream_project_id: self.upstream_project_id.clone(),
            target_project_id: self.target_project_id.clone(),
            position: self.position,
            copy_files: self.copy_files.clone(),
            after_complete: self.after_complete.clone(),
            before_start: self.before_start.clone(),
            before_finish: self.before_finish.clone(),
        }
    }
}

impl From<GroupRepoLinkPatch> for GroupRepoLinkUpdatePatch {
    fn from(patch: GroupRepoLinkPatch) -> Self {
        Self {
            upstream_project_id: patch.upstream_project_id,
            target_project_id: patch.target_project_id,
            position: patch.position,
            copy_files: patch.copy_files,
            after_complete: patch.after_complete,
            before_start: patch.before_start,
            before_finish: patch.before_finish,
        }
    }
}

/// Safe fields of an agent update (`scope = 'agent'` targets the card's agent).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentUpdatePatch {
    /// Display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Default model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Default reasoning effort.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Route connections through the global proxy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_proxy: Option<bool>,
    /// Whether the agent is active.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
}

impl AgentUpdatePatch {
    /// Converts to the settings-domain patch.
    pub fn to_agent_patch(&self) -> AgentPatch {
        AgentPatch {
            name: self.name.clone(),
            model: self.model.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
            use_proxy: self.use_proxy,
            active: self.active,
            ..AgentPatch::default()
        }
    }
}

/// One of the eleven allowed settings change operations (decision D5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SettingsChangeOp {
    /// Generic application setting (`global` only).
    AppSetting {
        /// One of `command_slots`, `agent_cli_install`, `improvement-notes`.
        key: String,
        /// New string value.
        value: String,
    },
    /// Partial merge/reset of global `git_settings` (`global` only).
    GlobalGitSettings {
        /// Fields to set.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        patch: Option<GitSettingsPatch>,
        /// Field names to reset to built-in values.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reset: Vec<String>,
    },
    /// Role agent assignments in `git_settings` (`global | group | project`).
    RoleAgentsUpdate {
        /// Fields to set.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        patch: Option<RoleAgentSettingsPatch>,
        /// Field names to reset to inheritance.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reset: Vec<String>,
    },
    /// Queue/orchestrator settings in `git_settings` (`global | group | project`).
    QueueOrchestratorUpdate {
        /// Fields to set.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        patch: Option<QueueOrchestratorSettingsPatch>,
        /// Field names to reset to inheritance.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reset: Vec<String>,
    },
    /// Feedback («Замечания») settings (`global | group | project`).
    FeedbackSettingsUpdate {
        /// Partial patch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        settings: Option<FeedbackSettingsPatch>,
        /// Feedback keys to reset to inheritance.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reset: Vec<String>,
    },
    /// Update of a group or project record.
    ProjectUpdate {
        /// Partial update.
        patch: ProjectUpdatePatch,
    },
    /// Update of a reference source.
    SourceUpdate {
        /// Partial update.
        patch: SourceUpdatePatch,
    },
    /// Create a group repository link (`scope = 'group'`).
    GroupRepoLinkCreate {
        /// Upstream project of the group.
        upstream_project_id: String,
        /// Target project of the group.
        target_project_id: String,
        /// Optional explicit position.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position: Option<i64>,
        /// File copy rules.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        copy_files: Option<Vec<GroupRepoLinkCopyRule>>,
        /// Hook executed in upstream after stage complete.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_complete: Option<String>,
        /// Hook executed in target before start.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_start: Option<String>,
        /// Hook executed in target before finish.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_finish: Option<String>,
    },
    /// Update a group repository link (`scope = 'group'`).
    GroupRepoLinkUpdate {
        /// Link belonging to the card's group.
        link_id: String,
        /// Partial patch.
        patch: GroupRepoLinkUpdatePatch,
    },
    /// Delete a group repository link (`scope = 'group'`).
    GroupRepoLinkDelete {
        /// Link belonging to the card's group.
        link_id: String,
    },
    /// Update safe fields of one agent (`scope = 'agent'`).
    AgentUpdate {
        /// Fields to set.
        patch: AgentUpdatePatch,
    },
}

/// Public «before → after» diff line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsDiffEntry {
    /// Human-readable field label.
    pub label: String,
    /// Stable field path.
    pub path: String,
    /// Previous value.
    pub before: Value,
    /// Next value.
    pub after: Value,
}

/// Public view of a settings proposal (MCP, HTTP, WS).
///
/// This DTO never contains `before_snapshot`; secret values in `diff` and
/// `operations` are masked by `redaction`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsProposalView {
    /// Proposal identifier.
    pub id: String,
    /// Owning assistant session identifier.
    pub session_id: String,
    /// Target scope.
    pub scope: SettingsProposalScope,
    /// Target identifier; `None` only for `global`.
    pub target_id: Option<String>,
    /// Human-readable target name.
    pub target_name: Option<String>,
    /// Developer-facing explanation.
    pub explanation: String,
    /// Public operations with masked secret values.
    pub operations: Vec<SettingsChangeOp>,
    /// Public «before → after» diff with masked secret values.
    pub diff: Vec<SettingsDiffEntry>,
    /// Lifecycle status.
    pub status: SettingsProposalStatus,
    /// Stale reason when `status = stale`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_reason: Option<String>,
    /// Creation timestamp.
    pub created_at: String,
    /// Last update timestamp.
    pub updated_at: String,
}

/// Internal proposal loaded by `AssistantWorkflows`.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredSettingsProposal {
    /// Public view (safe to serialize outwards).
    pub public: SettingsProposalView,
    /// Internal snapshot used for freshness verification.
    pub before_snapshot: Value,
    /// Raw operations with real secret values for application.
    pub internal_operations: Vec<SettingsChangeOp>,
}

/// Serialized shape of the `settings_proposals.data` JSON column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct StoredProposalData {
    pub target_name: Option<String>,
    pub explanation: String,
    pub internal_operations: Vec<SettingsChangeOp>,
    pub public_operations: Vec<SettingsChangeOp>,
    pub public_diff: Vec<SettingsDiffEntry>,
    pub before_snapshot: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_reason: Option<String>,
}

/// Input of `Assistant::create_proposal`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateSettingsProposalInput {
    /// Target scope.
    pub scope: SettingsProposalScope,
    /// Target identifier; required except for `global`.
    #[serde(default)]
    pub target_id: Option<String>,
    /// Developer-facing explanation.
    #[serde(default)]
    pub explanation: String,
    /// Operations to apply.
    #[serde(default)]
    pub operations: Vec<SettingsChangeOp>,
}

/// Input of `Assistant::create_session`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateAssistantSessionInput {
    /// Selected agent identifier.
    pub agent_id: String,
    /// Optional model override.
    pub model: Option<String>,
    /// Optional initial mode.
    pub mode: Option<String>,
    /// Optional initial config values.
    pub config: BTreeMap<String, String>,
    /// Optional session title.
    pub title: Option<String>,
}

/// Result of `check_proposal_freshness_in_tx`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProposalFreshness {
    /// The target still matches the stored `before_snapshot`.
    Fresh,
    /// The target changed after proposal creation.
    Stale {
        /// Human-readable reason.
        reason: String,
    },
}

impl ProposalFreshness {
    /// Whether the proposal is still fresh.
    pub fn is_fresh(&self) -> bool {
        matches!(self, Self::Fresh)
    }
}

/// Summary of one help topic shown in the table of contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelpTopicSummary {
    /// Exact topic slug.
    pub slug: String,
    /// Human-readable title.
    pub title: String,
    /// Short summary.
    pub summary: String,
    /// Search keywords.
    pub keywords: Vec<String>,
}

/// Loaded help topic document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelpTopicDocument {
    /// Topic slug.
    pub slug: String,
    /// Topic title.
    pub title: String,
    /// Short summary.
    pub summary: String,
    /// Search keywords.
    pub keywords: Vec<String>,
    /// Markdown content.
    pub content: String,
}

/// Safe metadata of the global agent proxy (never includes credentials).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeProxyMetadata {
    /// Proxy address.
    pub url: String,
    /// Whether an encrypted password is stored.
    #[serde(rename = "hasPassword")]
    pub has_password: bool,
}

/// Safe metadata of an integration connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionMetadata {
    /// Connection identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Service origin.
    pub base_url: String,
    /// Code-host adapter kind, when any.
    pub code_host: Option<String>,
    /// Account resolution mode.
    pub credential_mode: CredentialMode,
    /// Authentication strategy.
    pub auth_strategy: AuthStrategy,
}

/// Inspected agent record with secret environment values masked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInspection {
    /// Agent identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// ACP adapter command.
    pub acp_command: String,
    /// ACP adapter arguments.
    pub acp_args: Vec<String>,
    /// Environment overrides with secret values masked.
    pub env: BTreeMap<String, String>,
    /// Whether connections route through the global proxy.
    pub use_proxy: bool,
    /// CLI command.
    pub command: String,
    /// CLI update command.
    pub update_command: String,
    /// Instruction layout profile.
    pub layout_profile: Option<LayoutProfile>,
    /// Default model.
    pub model: String,
    /// Default reasoning effort.
    pub reasoning_effort: String,
    /// Whether the agent is active.
    pub active: bool,
    /// Creation timestamp.
    pub created_at: String,
}

impl AgentInspection {
    /// Builds a safe inspection view of an agent.
    pub fn from_agent(agent: &AgentRecord) -> Self {
        Self {
            id: agent.id.clone(),
            name: agent.name.clone(),
            acp_command: agent.acp_command.clone(),
            acp_args: agent.acp_args.clone(),
            env: crate::redaction::mask_env_map(&agent.env),
            use_proxy: agent.use_proxy,
            command: agent.command.clone(),
            update_command: agent.update_command.clone(),
            layout_profile: agent.layout_profile.clone(),
            model: agent.model.clone(),
            reasoning_effort: agent.reasoning_effort.clone(),
            active: agent.active,
            created_at: agent.created_at.clone(),
        }
    }
}

/// Inspected project/group/source record with secrets masked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectInspection {
    /// Identifier.
    pub id: String,
    /// Record kind.
    pub kind: ProjectKind,
    /// Display name.
    pub name: String,
    /// Unique key (projects/sources only).
    pub key: Option<String>,
    /// Absolute folder.
    pub repo_path: String,
    /// Parent group.
    pub group_id: Option<String>,
    /// Icon name.
    pub icon: String,
    /// Description for agents.
    pub description: String,
    /// Default agent.
    pub default_agent_id: Option<String>,
    /// Config with secret `extra_env` values masked.
    pub config: Value,
    /// Hide from Git operations.
    pub hide_from_git: bool,
    /// Normalized remote URL.
    pub clone_url: String,
    /// Code-host project path.
    pub host_project_path: String,
    /// Own Git settings.
    pub git_settings: PartialGitSettings,
    /// Source type.
    pub source_type: SourceType,
    /// Integration connection of a docs source.
    pub connection_id: Option<String>,
    /// Provider-specific docs config.
    pub docs_config: Value,
    /// Selected docs nodes.
    pub docs_selection: Vec<DocsSelection>,
    /// Documentation sync status.
    pub sync_status: String,
    /// Last documentation sync time.
    pub last_sync_at: Option<String>,
    /// Statistics of the last sync.
    pub sync_stats: Value,
    /// Effective feedback settings of a group/project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feedback_settings: Option<FeedbackSettingsState>,
    /// Creation timestamp.
    pub created_at: String,
}

/// Inspected group with links and member summaries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupInspection {
    /// Group record fields.
    #[serde(flatten)]
    pub project: ProjectInspection,
    /// Repository links of the group.
    pub repo_links: Vec<GroupRepoLink>,
    /// Member projects.
    pub members: Vec<ProjectInspection>,
}

/// Inspected generic application settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettingsInspection {
    /// `command_slots` value.
    pub command_slots: String,
    /// `agent_cli_install` value.
    pub agent_cli_install: String,
    /// `improvement-notes` value.
    pub improvement_notes: String,
}

/// Safe overview of Plangent configuration for the Assistant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlangentOverview {
    /// Registered projects.
    pub projects: Vec<ProjectInspection>,
    /// Registered groups with links and members.
    pub groups: Vec<GroupInspection>,
    /// Registered reference sources.
    pub sources: Vec<ProjectInspection>,
    /// Registered non-deleted agents.
    pub agents: Vec<AgentInspection>,
    /// Own global Git settings.
    pub global_git_settings: PartialGitSettings,
    /// Effective global Git settings including defaults.
    pub effective_git_settings: ResolvedGitSettings,
    /// Global feedback settings with sources.
    pub feedback_settings: FeedbackSettingsState,
    /// Generic application settings.
    pub app_settings: AppSettingsInspection,
    /// Safe proxy metadata.
    pub proxy: SafeProxyMetadata,
    /// Safe integration connection metadata.
    pub connections: Vec<ConnectionMetadata>,
}

/// Inspected settings of one target scope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlangentTargetSettings {
    /// Requested scope.
    pub scope: SettingsProposalScope,
    /// Requested target identifier.
    pub target_id: Option<String>,
    /// Human-readable target name.
    pub target_name: String,
    /// Project/group/source record when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectInspection>,
    /// Group repository links (`scope = 'group'`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_links: Option<Vec<GroupRepoLink>>,
    /// Group members (`scope = 'group'`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub members: Option<Vec<ProjectInspection>>,
    /// Agent record (`scope = 'agent'`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentInspection>,
    /// Own Git settings of the target scope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_settings: Option<PartialGitSettings>,
    /// Effective Git settings of the target scope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_git_settings: Option<ResolvedGitSettings>,
    /// Feedback settings of the target scope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feedback_settings: Option<FeedbackSettingsState>,
    /// Generic application settings (`scope = 'global'`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_settings: Option<AppSettingsInspection>,
    /// Safe proxy metadata (`scope = 'global'`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy: Option<SafeProxyMetadata>,
    /// Safe connection metadata (`scope = 'global'`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connections: Option<Vec<ConnectionMetadata>>,
    /// Agents list (`scope = 'global'`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<AgentInspection>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scopes_and_statuses_use_wire_names() {
        for (scope, text) in [
            (SettingsProposalScope::Global, "global"),
            (SettingsProposalScope::Group, "group"),
            (SettingsProposalScope::Project, "project"),
            (SettingsProposalScope::Source, "source"),
            (SettingsProposalScope::Agent, "agent"),
        ] {
            assert_eq!(scope.as_str(), text);
            assert_eq!(SettingsProposalScope::parse(text), Some(scope));
            assert_eq!(serde_json::to_value(scope).unwrap(), json!(text));
        }
        for (status, text) in [
            (SettingsProposalStatus::Pending, "pending"),
            (SettingsProposalStatus::Applied, "applied"),
            (SettingsProposalStatus::Rejected, "rejected"),
            (SettingsProposalStatus::Stale, "stale"),
        ] {
            assert_eq!(status.as_str(), text);
            assert_eq!(SettingsProposalStatus::parse(text), Some(status));
        }
        assert_eq!(SettingsProposalScope::parse("other"), None);
        assert_eq!(SettingsProposalStatus::parse("other"), None);
    }

    #[test]
    fn settings_change_ops_match_contract_json_and_reject_unknown_git_keys() {
        let op: SettingsChangeOp = serde_json::from_value(json!({
            "kind": "app_setting",
            "key": "agent_cli_install",
            "value": "auto"
        }))
        .unwrap();
        assert_eq!(
            op,
            SettingsChangeOp::AppSetting {
                key: "agent_cli_install".into(),
                value: "auto".into()
            }
        );

        let role: SettingsChangeOp = serde_json::from_value(json!({
            "kind": "role_agents_update",
            "patch": { "git_agent_id": "agent-1" },
            "reset": ["review_skill_id"]
        }))
        .unwrap();
        match role {
            SettingsChangeOp::RoleAgentsUpdate { patch, reset } => {
                assert_eq!(patch.unwrap().git_agent_id.as_deref(), Some("agent-1"));
                assert_eq!(reset, vec!["review_skill_id"]);
            }
            other => panic!("unexpected op: {other:?}"),
        }

        let rejected = serde_json::from_value::<SettingsChangeOp>(json!({
            "kind": "global_git_settings",
            "patch": { "proxy_url": "http://proxy" }
        }));
        assert!(rejected.is_err());
        let unknown_kind = serde_json::from_value::<SettingsChangeOp>(json!({
            "kind": "global_proxy_update",
            "url": "http://proxy"
        }));
        assert!(unknown_kind.is_err());
        let unknown_agent_field = serde_json::from_value::<SettingsChangeOp>(json!({
            "kind": "agent_update",
            "patch": { "use_proxy": true, "password": "secret" }
        }));
        assert!(unknown_agent_field.is_err());
    }

    #[test]
    fn patch_double_options_distinguish_null_from_absent() {
        let empty: ProjectUpdatePatch = serde_json::from_value(json!({})).unwrap();
        assert_eq!(empty.group_id, None);
        let cleared: ProjectUpdatePatch =
            serde_json::from_value(json!({ "group_id": null })).unwrap();
        assert_eq!(cleared.group_id, Some(None));
        let changed: ProjectUpdatePatch =
            serde_json::from_value(json!({ "group_id": "g1" })).unwrap();
        assert_eq!(changed.group_id, Some(Some("g1".into())));
        let env: ProjectUpdatePatch =
            serde_json::from_value(json!({ "extra_env": { "A": "1", "B": null } })).unwrap();
        let env = env.extra_env.unwrap();
        assert_eq!(env.get("A"), Some(&Some("1".to_string())));
        assert_eq!(env.get("B"), Some(&None));
    }

    #[test]
    fn proxy_metadata_uses_camel_case_has_password() {
        let value = serde_json::to_value(SafeProxyMetadata {
            url: "http://proxy.example:3128".into(),
            has_password: true,
        })
        .unwrap();
        assert_eq!(value["url"], json!("http://proxy.example:3128"));
        assert_eq!(value["hasPassword"], json!(true));
        assert!(value.get("has_password").is_none());
    }

    #[test]
    fn errors_preserve_codes_and_statuses() {
        assert_eq!(AssistantError::validation("bad").code(), "validation");
        assert_eq!(AssistantError::validation("bad").status(), 400);
        assert_eq!(AssistantError::not_found("gone").status(), 404);
        assert_eq!(AssistantError::conflict("busy").status(), 409);
        assert_eq!(AssistantError::internal("boom").status(), 500);
        let chat = ChatError::forbidden("no");
        let mapped: AssistantError = chat.into();
        assert_eq!(mapped.code(), "forbidden");
        assert_eq!(mapped.status(), 403);
        let converted: ChatError = mapped.into();
        assert_eq!(converted.code(), "forbidden");
    }
}
