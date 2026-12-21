//! Error contract of the agents domain.
//!
//! `AgentsError` mirrors the error shapes the Node.js bridge restores:
//! `CliMissing` carries the missing command and, when Plangent knows a managed
//! npm source, its install specification (`agent_cli_missing`); `Conflict`
//! maps to HTTP 409; `Proxy` and `Acp` describe transport failures without
//! leaking upstream credentials.

use plangent_platform::db::DbError;

use crate::models::AgentInstallSpec;

/// Result alias used by every agents domain operation.
pub type AgentsResult<T> = Result<T, AgentsError>;

/// Domain error with a stable wire `code` and HTTP `status`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AgentsError {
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
    /// Operation conflicts with active runtime work (HTTP 409, `conflict`).
    #[error("{message}")]
    Conflict {
        /// Human-readable description.
        message: String,
    },
    /// The adapter or CLI executable is missing (HTTP 400, `agent_cli_missing`).
    #[error("{message}")]
    CliMissing {
        /// Human-readable description.
        message: String,
        /// Missing command.
        command: String,
        /// Managed npm install source, when known.
        install: Option<AgentInstallSpec>,
    },
    /// Agent proxy configuration or transport failure (HTTP 502, `proxy`).
    #[error("{message}")]
    Proxy {
        /// Human-readable description without credentials.
        message: String,
    },
    /// ACP transport or protocol failure (HTTP 502, `acp`).
    #[error("{message}")]
    Acp {
        /// Human-readable description.
        message: String,
    },
    /// The operation was cancelled.
    #[error("cancelled")]
    Cancelled,
    /// Internal database, serialization or IO failure (HTTP 500, `internal`).
    #[error("{message}")]
    Internal {
        /// Human-readable description.
        message: String,
    },
}

impl AgentsError {
    /// Stable wire code restored by the TypeScript adapter.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Validation { .. } => "validation",
            Self::NotFound { .. } => "not_found",
            Self::Conflict { .. } => "conflict",
            Self::CliMissing { .. } => "agent_cli_missing",
            Self::Proxy { .. } => "proxy",
            Self::Acp { .. } => "acp",
            Self::Cancelled => "cancelled",
            Self::Internal { .. } => "internal",
        }
    }

    /// HTTP status restored by the TypeScript adapter.
    pub fn status(&self) -> u16 {
        match self {
            Self::Validation { .. } | Self::CliMissing { .. } => 400,
            Self::NotFound { .. } => 404,
            Self::Conflict { .. } => 409,
            Self::Proxy { .. } | Self::Acp { .. } => 502,
            Self::Cancelled => 499,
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

    /// Builds a conflict error.
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict {
            message: message.into(),
        }
    }

    /// Builds a proxy error.
    pub fn proxy(message: impl Into<String>) -> Self {
        Self::Proxy {
            message: message.into(),
        }
    }

    /// Builds an ACP error.
    pub fn acp(message: impl Into<String>) -> Self {
        Self::Acp {
            message: message.into(),
        }
    }

    /// Builds an internal error.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal {
            message: message.into(),
        }
    }

    /// Builds a missing CLI error with the same message wording as the Node
    /// `AgentCliMissingError`.
    pub fn cli_missing(command: impl Into<String>, install: Option<AgentInstallSpec>) -> Self {
        let command = command.into();
        let message = if install.is_none() && executable_name(&command) == "npx" {
            "Для запуска агента нужен Node.js/npm (npx). Установите Node.js и повторите."
                .to_string()
        } else if let Some(spec) = &install {
            format!(
                "CLI «{command}» не установлен. Установите: npm install -g {}",
                spec.package
            )
        } else {
            format!("CLI «{command}» не установлен. Установите его вручную.")
        };
        Self::CliMissing {
            message,
            command,
            install,
        }
    }
}

fn executable_name(command: &str) -> String {
    let base = command
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(command)
        .to_lowercase();
    for suffix in [".cmd", ".exe", ".bat"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            return stripped.to_string();
        }
    }
    base
}

impl From<DbError> for AgentsError {
    fn from(error: DbError) -> Self {
        Self::Internal {
            message: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_expose_stable_codes_statuses_and_messages() {
        let cases = [
            (
                AgentsError::validation("bad input"),
                "validation",
                400,
                "bad input",
            ),
            (AgentsError::not_found("gone"), "not_found", 404, "gone"),
            (AgentsError::conflict("busy"), "conflict", 409, "busy"),
            (AgentsError::proxy("no route"), "proxy", 502, "no route"),
            (
                AgentsError::acp("transport failed"),
                "acp",
                502,
                "transport failed",
            ),
            (AgentsError::Cancelled, "cancelled", 499, "cancelled"),
            (AgentsError::internal("boom"), "internal", 500, "boom"),
        ];
        for (error, code, status, message) in cases {
            assert_eq!(error.code(), code);
            assert_eq!(error.status(), status);
            assert_eq!(error.to_string(), message);
        }
    }

    #[test]
    fn cli_missing_maps_command_and_install_specification() {
        let install = AgentInstallSpec {
            package: "@openai/codex@latest".to_string(),
            command: "codex".to_string(),
            bin: "codex".to_string(),
        };
        let error = AgentsError::cli_missing("codex", Some(install.clone()));
        assert_eq!(error.code(), "agent_cli_missing");
        assert_eq!(error.status(), 400);
        assert_eq!(
            error.to_string(),
            "CLI «codex» не установлен. Установите: npm install -g @openai/codex@latest"
        );
        match &error {
            AgentsError::CliMissing {
                command,
                install: Some(found),
                ..
            } => {
                assert_eq!(command, "codex");
                assert_eq!(found, &install);
            }
            other => panic!("unexpected variant: {other:?}"),
        }

        let npx = AgentsError::cli_missing("npx", None);
        assert!(npx.to_string().contains("Node.js/npm"));
        let manual = AgentsError::cli_missing("C:\\tools\\custom.CMD", None);
        assert_eq!(
            manual.to_string(),
            "CLI «C:\\tools\\custom.CMD» не установлен. Установите его вручную."
        );
    }

    #[test]
    fn cancelled_error_displays_cancelled_and_database_errors_map_to_internal() {
        assert_eq!(AgentsError::Cancelled.to_string(), "cancelled");
        assert_eq!(AgentsError::Cancelled, AgentsError::Cancelled);

        let mapped: AgentsError = DbError::Closed.into();
        assert_eq!(mapped.code(), "internal");
        assert!(mapped.to_string().contains("closed"));
    }
}
