//! Error contract of cross-domain workflows.

use plangent_agent_instructions::AgentInstructionsError;
use plangent_agents::models::AgentsError;
use plangent_assistant::AssistantError;
use plangent_integrations::IntegrationError;
use plangent_platform::db::DbError;
use plangent_projects::models::ProjectError;
use plangent_settings::SettingsError;
use serde_json::json;

/// Result alias used by workflow operations.
pub type WorkflowResult<T> = Result<T, WorkflowError>;

/// Domain error with a wire-compatible HTTP status and code.
#[derive(Debug, Clone, thiserror::Error)]
pub enum WorkflowError {
    /// Invalid workflow input (HTTP 400).
    #[error("{message}")]
    Validation { message: String },
    /// Missing workflow resource (HTTP 404).
    #[error("{message}")]
    NotFound { message: String },
    /// Conflicting workflow state (HTTP 409).
    #[error("{message}")]
    Conflict { message: String },
    /// Filesystem or Git failure outside the database (HTTP 500).
    #[error("{message}")]
    Io { message: String },
    /// Internal database or serialization failure (HTTP 500).
    #[error("{message}")]
    Internal { message: String },
    /// Original domain failure preserving its wire code, status, output and
    /// JSON details for the Node adapter.
    #[error("{message}")]
    Domain {
        code: String,
        message: String,
        status: u16,
        output: Option<String>,
        details: Option<String>,
    },
    /// The original failure together with a failed file restoration attempt.
    #[error("{original}; failed to restore library files: {rollback}")]
    RollbackFailed {
        original: Box<WorkflowError>,
        rollback: String,
    },
}

impl WorkflowError {
    /// Stable wire code restored by adapters.
    pub fn code(&self) -> &str {
        match self {
            Self::Validation { .. } => "validation",
            Self::NotFound { .. } => "not_found",
            Self::Conflict { .. } => "conflict",
            Self::Io { .. } | Self::Internal { .. } | Self::RollbackFailed { .. } => "internal",
            Self::Domain { code, .. } => code,
        }
    }

    /// HTTP status restored by adapters.
    pub fn status(&self) -> u16 {
        match self {
            Self::Validation { .. } => 400,
            Self::NotFound { .. } => 404,
            Self::Conflict { .. } => 409,
            Self::Io { .. } | Self::Internal { .. } => 500,
            Self::Domain { status, .. } => *status,
            Self::RollbackFailed { original, .. } => original.status(),
        }
    }

    /// Redacted command output preserved from a Git/domain failure.
    pub fn output(&self) -> Option<&str> {
        match self {
            Self::Domain { output, .. } => output.as_deref(),
            _ => None,
        }
    }

    /// Serialized JSON details preserved for the Node adapter.
    pub fn details(&self) -> Option<&str> {
        match self {
            Self::Domain { details, .. } => details.as_deref(),
            _ => None,
        }
    }

    /// Creates a validation error.
    pub fn validation(message: impl Into<String>) -> Self {
        Self::Validation {
            message: message.into(),
        }
    }

    /// Creates a conflict error.
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict {
            message: message.into(),
        }
    }

    /// Creates an internal error.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal {
            message: message.into(),
        }
    }
}

fn domain(
    code: &str,
    message: String,
    status: u16,
    output: Option<String>,
    details: Option<String>,
) -> WorkflowError {
    WorkflowError::Domain {
        code: code.to_string(),
        message,
        status,
        output,
        details,
    }
}

impl From<SettingsError> for WorkflowError {
    fn from(error: SettingsError) -> Self {
        match error {
            SettingsError::Validation { message } => Self::Validation { message },
            SettingsError::AgentNotConfigured { message } => {
                domain("agent_not_configured", message, 400, None, None)
            }
            SettingsError::NotFound { message } => Self::NotFound { message },
            SettingsError::Conflict { message } => Self::Conflict { message },
            SettingsError::VaultUnavailable { message } => {
                domain("vault_unavailable", message, 503, None, None)
            }
            SettingsError::Internal { message } => Self::Internal { message },
        }
    }
}

impl From<ProjectError> for WorkflowError {
    fn from(error: ProjectError) -> Self {
        match error {
            ProjectError::Validation { message } => Self::Validation { message },
            ProjectError::ExistingClone { message } => {
                domain("reuse_existing", message, 409, None, None)
            }
            ProjectError::Conflict { message } => Self::Conflict { message },
            ProjectError::NotFound { message } => Self::NotFound { message },
            ProjectError::Cancelled => domain("cancelled", error.to_string(), 499, None, None),
            ProjectError::Git {
                code,
                message,
                output,
                status,
            } => domain(
                &code,
                message,
                status,
                output,
                Some(json!({ "kind": "git" }).to_string()),
            ),
            ProjectError::Integration {
                code,
                message,
                status,
            } => domain(
                &format!("integration_{code}"),
                message,
                status,
                None,
                Some(
                    json!({
                        "kind": "integration",
                        "code": code,
                        "status": status,
                    })
                    .to_string(),
                ),
            ),
            ProjectError::Internal { message } => Self::Internal { message },
        }
    }
}

impl From<IntegrationError> for WorkflowError {
    fn from(error: IntegrationError) -> Self {
        let error_code = error.code();
        let error_status = error.status();
        match error {
            IntegrationError::Validation { message } => Self::Validation { message },
            IntegrationError::NotFound { message } => Self::NotFound { message },
            IntegrationError::InUse { message } => Self::Conflict { message },
            IntegrationError::NeedsUpdate { message }
            | IntegrationError::ConfigurationChanged { message } => Self::Conflict { message },
            IntegrationError::InvalidCredentials { message }
            | IntegrationError::Forbidden { message }
            | IntegrationError::UnsupportedAuth { message }
            | IntegrationError::Network { message }
            | IntegrationError::RemoteError { message } => {
                domain(error_code, message, error_status, None, None)
            }
            IntegrationError::Http {
                source,
                url,
                remote_status,
                headers,
            } => {
                let code = source.code().to_string();
                let status = source.status();
                let message = source.to_string();
                let details = json!({
                    "http": true,
                    "url": url,
                    "remote_status": remote_status,
                    "headers": headers,
                })
                .to_string();
                domain(&code, message, status, None, Some(details))
            }
            IntegrationError::Cancelled => domain("cancelled", error.to_string(), 499, None, None),
            IntegrationError::VaultUnavailable => {
                domain("vault_unavailable", error.to_string(), 503, None, None)
            }
            IntegrationError::Internal { message } => Self::Internal { message },
        }
    }
}

impl From<AgentsError> for WorkflowError {
    fn from(error: AgentsError) -> Self {
        let code = error.code().to_string();
        let status = error.status();
        let message = error.to_string();
        let details = match &error {
            AgentsError::CliMissing {
                command, install, ..
            } => Some(
                json!({
                    "command": command,
                    "install": install,
                })
                .to_string(),
            ),
            _ => None,
        };
        match status {
            400 => Self::Validation { message },
            404 => Self::NotFound { message },
            409 => Self::Conflict { message },
            500 => Self::Internal { message },
            _ => domain(&code, message, status, None, details),
        }
    }
}

impl From<AgentInstructionsError> for WorkflowError {
    fn from(error: AgentInstructionsError) -> Self {
        match error {
            AgentInstructionsError::Validation { message } => Self::Validation { message },
            AgentInstructionsError::Conflict { message } => Self::Conflict { message },
            AgentInstructionsError::Io { message } | AgentInstructionsError::Git { message } => {
                Self::Io { message }
            }
        }
    }
}

impl From<DbError> for WorkflowError {
    fn from(error: DbError) -> Self {
        Self::Internal {
            message: error.to_string(),
        }
    }
}

impl From<AssistantError> for WorkflowError {
    fn from(error: AssistantError) -> Self {
        match error {
            AssistantError::Validation { message } => Self::Validation { message },
            AssistantError::NotFound { message } => Self::NotFound { message },
            AssistantError::Forbidden { message } => Self::Domain {
                code: "forbidden".to_string(),
                message,
                status: 403,
                output: None,
                details: None,
            },
            AssistantError::Conflict { message } => Self::Conflict { message },
            AssistantError::Domain {
                code,
                message,
                status,
            } => Self::Domain {
                code,
                message,
                status,
                output: None,
                details: None,
            },
            AssistantError::Internal { message } => Self::Internal { message },
        }
    }
}
