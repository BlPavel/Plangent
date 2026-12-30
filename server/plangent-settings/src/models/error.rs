//! Error contract of the settings domain.
//!
//! `SettingsError` mirrors the Node error shapes so the `plangent-node` bridge
//! and the TypeScript adapter can restore the exact public error classes:
//! `validation` becomes `Error`/`ProjectError`, `not_found` a 404,
//! `agent_not_configured` a `DomainError`, `conflict` a 409 `DomainError`,
//! `vault_unavailable` a `SecretVaultError` and `internal` an HTTP 500.

use plangent_platform::db::DbError;
use plangent_platform::secrets::SecretVaultError;
use plangent_projects::models::ProjectError;

/// Result alias used by every settings operation.
pub type SettingsResult<T> = Result<T, SettingsError>;

/// Domain error with a stable wire `code` and HTTP `status`.
#[derive(Debug, Clone, thiserror::Error)]
pub enum SettingsError {
    /// Invalid key, value format, URL, PEM certificate or git setting
    /// (HTTP 400, `validation`).
    #[error("{message}")]
    Validation {
        /// Human-readable description of the rejected input.
        message: String,
    },
    /// Unknown setting key or missing project (HTTP 404, `not_found`).
    #[error("{message}")]
    NotFound {
        /// Human-readable description.
        message: String,
    },
    /// No agent is configured for the requested role (HTTP 400,
    /// `agent_not_configured`).
    #[error("{message}")]
    AgentNotConfigured {
        /// Human-readable description.
        message: String,
    },
    /// The operation conflicts with active agent runtime work (HTTP 409,
    /// `conflict`).
    #[error("{message}")]
    Conflict {
        /// Human-readable description.
        message: String,
    },
    /// Secret storage is unavailable or the ciphertext cannot be decrypted
    /// (HTTP 503, `vault_unavailable`).
    #[error("{message}")]
    VaultUnavailable {
        /// Human-readable description.
        message: String,
    },
    /// Internal database or serialization failure (HTTP 500, `internal`).
    #[error("{message}")]
    Internal {
        /// Human-readable description.
        message: String,
    },
}

impl SettingsError {
    /// Stable wire code restored by the TypeScript adapter.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Validation { .. } => "validation",
            Self::NotFound { .. } => "not_found",
            Self::AgentNotConfigured { .. } => "agent_not_configured",
            Self::Conflict { .. } => "conflict",
            Self::VaultUnavailable { .. } => "vault_unavailable",
            Self::Internal { .. } => "internal",
        }
    }

    /// HTTP status restored by the TypeScript adapter.
    pub fn status(&self) -> u16 {
        match self {
            Self::Validation { .. } | Self::AgentNotConfigured { .. } => 400,
            Self::NotFound { .. } => 404,
            Self::Conflict { .. } => 409,
            Self::VaultUnavailable { .. } => 503,
            Self::Internal { .. } => 500,
        }
    }
}

impl From<DbError> for SettingsError {
    fn from(error: DbError) -> Self {
        Self::Internal {
            message: error.to_string(),
        }
    }
}

impl From<rusqlite::Error> for SettingsError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Internal {
            message: error.to_string(),
        }
    }
}

impl From<SecretVaultError> for SettingsError {
    fn from(error: SecretVaultError) -> Self {
        Self::VaultUnavailable {
            message: error.to_string(),
        }
    }
}

impl From<ProjectError> for SettingsError {
    fn from(error: ProjectError) -> Self {
        match error {
            ProjectError::Validation { message } => Self::Validation { message },
            ProjectError::ExistingClone { message } | ProjectError::Conflict { message } => {
                Self::Conflict { message }
            }
            ProjectError::NotFound { message } => Self::NotFound { message },
            ProjectError::Cancelled => Self::Internal {
                message: error.to_string(),
            },
            ProjectError::Git { message, .. }
            | ProjectError::Integration { message, .. }
            | ProjectError::Internal { message } => Self::Internal { message },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_statuses_match_the_node_contract() {
        let cases = [
            (
                SettingsError::Validation {
                    message: "bad".into(),
                },
                "validation",
                400,
            ),
            (
                SettingsError::NotFound {
                    message: "gone".into(),
                },
                "not_found",
                404,
            ),
            (
                SettingsError::AgentNotConfigured {
                    message: "none".into(),
                },
                "agent_not_configured",
                400,
            ),
            (
                SettingsError::Conflict {
                    message: "busy".into(),
                },
                "conflict",
                409,
            ),
            (
                SettingsError::VaultUnavailable {
                    message: "vault".into(),
                },
                "vault_unavailable",
                503,
            ),
            (
                SettingsError::Internal {
                    message: "boom".into(),
                },
                "internal",
                500,
            ),
        ];
        for (error, code, status) in cases {
            assert_eq!(error.code(), code);
            assert_eq!(error.status(), status);
            assert_eq!(
                error.to_string(),
                match code {
                    "validation" => "bad",
                    "not_found" => "gone",
                    "agent_not_configured" => "none",
                    "conflict" => "busy",
                    "vault_unavailable" => "vault",
                    _ => "boom",
                }
            );
        }
    }

    #[test]
    fn vault_and_database_errors_map_to_domain_errors() {
        let vault: SettingsError = SecretVaultError.into();
        assert_eq!(vault.code(), "vault_unavailable");
        assert_eq!(
            vault.to_string(),
            "Secret vault unavailable or ciphertext cannot be decrypted"
        );

        let db: SettingsError = DbError::Closed.into();
        assert_eq!(db.code(), "internal");
        assert!(db.to_string().contains("closed"));
    }
}
