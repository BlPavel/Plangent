//! Error contract of the projects domain.
//!
//! The variants and their wire codes mirror the Node error classes so the
//! `plangent-node` bridge and the TypeScript adapter can restore the exact
//! public errors: `validation` becomes `ProjectError`, `reuse_existing` an
//! `ExistingCloneError`, `git_*` a `GitOperationError`, `integration_*` an
//! `IntegrationError`, `cancelled` an `AbortError` and `internal` an HTTP 500.

use plangent_platform::db::DbError;

/// Result alias used by every projects operation.
pub type ProjectsResult<T> = Result<T, ProjectError>;

/// Domain error with a stable wire `code` and HTTP `status`.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ProjectError {
    /// A user-facing validation problem (HTTP 400, `validation`).
    #[error("{message}")]
    Validation {
        /// Human-readable description of the rejected input.
        message: String,
    },
    /// The destination already contains the same repository and the caller did
    /// not ask to reuse it (HTTP 409, `reuse_existing`).
    #[error("{message}")]
    ExistingClone {
        /// Human-readable description.
        message: String,
    },
    /// The project cannot be changed or deleted because it belongs to an open
    /// multitask (HTTP 409, `conflict`).
    #[error("{message}")]
    Conflict {
        /// Human-readable description, including active multitask keys.
        message: String,
    },
    /// A requested project, group or repository link does not exist
    /// (HTTP 404, `not_found`).
    #[error("{message}")]
    NotFound {
        /// Human-readable description.
        message: String,
    },
    /// A clone was cancelled through its cancellation token.
    #[error("Операция отменена")]
    Cancelled,
    /// A failed Git operation with the original code, output and HTTP status.
    #[error("{message}")]
    Git {
        /// Machine-readable Git error code.
        code: String,
        /// Human-readable description.
        message: String,
        /// Redacted command output, when available.
        output: Option<String>,
        /// HTTP status of the original Git error.
        status: u16,
    },
    /// A failed integrations operation (unknown connection and similar).
    #[error("{message}")]
    Integration {
        /// Machine-readable integration error code.
        code: String,
        /// Human-readable description.
        message: String,
        /// HTTP status of the original error.
        status: u16,
    },
    /// Internal database, filesystem or serialization failure (HTTP 500).
    #[error("{message}")]
    Internal {
        /// Human-readable description.
        message: String,
    },
}

impl ProjectError {
    /// Stable wire code restored by the TypeScript adapter.
    pub fn code(&self) -> &str {
        match self {
            Self::Validation { .. } => "validation",
            Self::ExistingClone { .. } => "reuse_existing",
            Self::Conflict { .. } => "conflict",
            Self::NotFound { .. } => "not_found",
            Self::Cancelled => "cancelled",
            Self::Git { code, .. } => code,
            Self::Integration { code, .. } => code,
            Self::Internal { .. } => "internal",
        }
    }

    /// HTTP status restored by the TypeScript adapter.
    pub fn status(&self) -> u16 {
        match self {
            Self::Validation { .. } => 400,
            Self::ExistingClone { .. } => 409,
            Self::Conflict { .. } => 409,
            Self::NotFound { .. } => 404,
            Self::Cancelled => 499,
            Self::Git { status, .. } => *status,
            Self::Integration { status, .. } => *status,
            Self::Internal { .. } => 500,
        }
    }

    /// The redacted Git output, when the error carries it.
    pub fn output(&self) -> Option<&str> {
        match self {
            Self::Git { output, .. } => output.as_deref(),
            _ => None,
        }
    }

    /// Shortcut for a validation error.
    pub fn validation(message: impl Into<String>) -> Self {
        Self::Validation {
            message: message.into(),
        }
    }

    /// Shortcut for a missing resource error.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound {
            message: message.into(),
        }
    }

    /// Shortcut for an internal error.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal {
            message: message.into(),
        }
    }
}

impl From<DbError> for ProjectError {
    fn from(error: DbError) -> Self {
        Self::Internal {
            message: error.to_string(),
        }
    }
}

impl From<std::io::Error> for ProjectError {
    fn from(error: std::io::Error) -> Self {
        Self::Internal {
            message: error.to_string(),
        }
    }
}

impl From<serde_json::Error> for ProjectError {
    fn from(error: serde_json::Error) -> Self {
        Self::Internal {
            message: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_statuses_match_the_node_contract() {
        let cases = [
            (ProjectError::validation("bad"), "validation", 400),
            (
                ProjectError::ExistingClone {
                    message: "clone".into(),
                },
                "reuse_existing",
                409,
            ),
            (
                ProjectError::Conflict {
                    message: "M-1".into(),
                },
                "conflict",
                409,
            ),
            (
                ProjectError::NotFound {
                    message: "missing".into(),
                },
                "not_found",
                404,
            ),
            (ProjectError::Cancelled, "cancelled", 499),
            (
                ProjectError::Git {
                    code: "git_failed".into(),
                    message: "git".into(),
                    output: Some("out".into()),
                    status: 409,
                },
                "git_failed",
                409,
            ),
            (
                ProjectError::Git {
                    code: "git_unavailable".into(),
                    message: "git".into(),
                    output: None,
                    status: 500,
                },
                "git_unavailable",
                500,
            ),
            (
                ProjectError::Integration {
                    code: "not_found".into(),
                    message: "connection".into(),
                    status: 404,
                },
                "not_found",
                404,
            ),
            (ProjectError::internal("boom"), "internal", 500),
        ];
        for (error, code, status) in cases {
            assert_eq!(error.code(), code);
            assert_eq!(error.status(), status);
        }
    }

    #[test]
    fn git_output_is_exposed_only_for_git_errors() {
        let error = ProjectError::Git {
            code: "git_failed".into(),
            message: "failed".into(),
            output: Some("fatal".into()),
            status: 409,
        };
        assert_eq!(error.output(), Some("fatal"));
        assert_eq!(ProjectError::Cancelled.output(), None);
    }

    #[test]
    fn database_failures_become_internal_errors() {
        let error: ProjectError = DbError::Closed.into();
        assert_eq!(error.code(), "internal");
        assert!(error.to_string().contains("closed"));
    }
}
