//! Error contract of the integrations domain.
//!
//! `IntegrationError` mirrors the Node `IntegrationError` codes and HTTP
//! statuses one-to-one so the `plangent-node` bridge and the TypeScript
//! adapter can restore the exact public error shape. The `Http` variant wraps
//! another error with remote response context (URL, status, headers) and
//! delegates its code/status to the wrapped source, exactly like
//! `IntegrationHttpError` extends `IntegrationError` in TypeScript.

use plangent_platform::db::DbError;
use plangent_platform::secrets::SecretVaultError;

/// Result alias used by every integrations operation.
pub type IntegrationsResult<T> = Result<T, IntegrationError>;

/// Domain error with a stable wire `code` and HTTP `status`.
///
/// `Clone` lets concurrent logins (`SingleFlight`) share one outcome without
/// repeating the network exchange.
#[derive(Debug, Clone, thiserror::Error)]
pub enum IntegrationError {
    /// Invalid input data (HTTP 400, `validation`).
    #[error("{message}")]
    Validation {
        /// Human-readable description of the rejected input.
        message: String,
    },
    /// Entity not found (HTTP 404, `not_found`).
    #[error("{message}")]
    NotFound {
        /// Human-readable description.
        message: String,
    },
    /// Connection or own account is in use (HTTP 409, `in_use`).
    #[error("{message}")]
    InUse {
        /// Human-readable description.
        message: String,
    },
    /// Account requires a new password/token (HTTP 409, `needs_update`).
    #[error("{message}")]
    NeedsUpdate {
        /// Human-readable description.
        message: String,
    },
    /// Settings or revision changed mid-request (HTTP 409, `configuration_changed`).
    #[error("{message}")]
    ConfigurationChanged {
        /// Human-readable description.
        message: String,
    },
    /// Wrong credentials or token (HTTP 401, `invalid_credentials`).
    #[error("{message}")]
    InvalidCredentials {
        /// Human-readable description.
        message: String,
    },
    /// Access denied (HTTP 403, `forbidden`).
    #[error("{message}")]
    Forbidden {
        /// Human-readable description.
        message: String,
    },
    /// Unsupported login method or disallowed redirect (HTTP 422, `unsupported_auth`).
    #[error("{message}")]
    UnsupportedAuth {
        /// Human-readable description.
        message: String,
    },
    /// Network failure or timeout (HTTP 502, `network`).
    #[error("{message}")]
    Network {
        /// Human-readable description.
        message: String,
    },
    /// Remote service error (HTTP 502, `remote_error`).
    #[error("{message}")]
    RemoteError {
        /// Human-readable description.
        message: String,
    },
    /// HTTP error carrying remote response context; code/status come from `source`.
    #[error("{source}")]
    Http {
        /// Wrapped domain error providing the code and status.
        source: Box<IntegrationError>,
        /// Request URL the error relates to.
        url: String,
        /// Remote HTTP status, when a response was received.
        remote_status: Option<u16>,
        /// Remote response headers as (name, value) pairs.
        headers: Option<Vec<(String, String)>>,
    },
    /// Request cancelled through a `CancellationToken`; never invalidates the account.
    #[error("Request cancelled")]
    Cancelled,
    /// Secret storage unavailable (HTTP 503, `vault_unavailable`).
    #[error("Secret vault unavailable")]
    VaultUnavailable,
    /// Internal database or environment failure (HTTP 500, `internal`).
    #[error("{message}")]
    Internal {
        /// Human-readable description.
        message: String,
    },
}

impl IntegrationError {
    /// Stable wire code restored by the TypeScript adapter.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Validation { .. } => "validation",
            Self::NotFound { .. } => "not_found",
            Self::InUse { .. } => "in_use",
            Self::NeedsUpdate { .. } => "needs_update",
            Self::ConfigurationChanged { .. } => "configuration_changed",
            Self::InvalidCredentials { .. } => "invalid_credentials",
            Self::Forbidden { .. } => "forbidden",
            Self::UnsupportedAuth { .. } => "unsupported_auth",
            Self::Network { .. } => "network",
            Self::RemoteError { .. } => "remote_error",
            Self::Http { source, .. } => source.code(),
            Self::Cancelled => "cancelled",
            Self::VaultUnavailable => "vault_unavailable",
            Self::Internal { .. } => "internal",
        }
    }

    /// HTTP status restored by the TypeScript adapter.
    pub fn status(&self) -> u16 {
        match self {
            Self::Validation { .. } => 400,
            Self::NotFound { .. } => 404,
            Self::InUse { .. } | Self::NeedsUpdate { .. } | Self::ConfigurationChanged { .. } => {
                409
            }
            Self::InvalidCredentials { .. } => 401,
            Self::Forbidden { .. } => 403,
            Self::UnsupportedAuth { .. } => 422,
            Self::Network { .. } | Self::RemoteError { .. } => 502,
            Self::Http { source, .. } => source.status(),
            Self::Cancelled => 499,
            Self::VaultUnavailable => 503,
            Self::Internal { .. } => 500,
        }
    }
}

impl From<SecretVaultError> for IntegrationError {
    fn from(_: SecretVaultError) -> Self {
        Self::VaultUnavailable
    }
}

impl From<DbError> for IntegrationError {
    fn from(error: DbError) -> Self {
        Self::Internal {
            message: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message_of(error: &IntegrationError) -> String {
        error.to_string()
    }

    #[test]
    fn codes_and_statuses_match_the_node_contract() {
        let cases: Vec<(IntegrationError, &str, u16)> = vec![
            (
                IntegrationError::Validation {
                    message: "bad".into(),
                },
                "validation",
                400,
            ),
            (
                IntegrationError::NotFound {
                    message: "gone".into(),
                },
                "not_found",
                404,
            ),
            (
                IntegrationError::InUse {
                    message: "used".into(),
                },
                "in_use",
                409,
            ),
            (
                IntegrationError::NeedsUpdate {
                    message: "update".into(),
                },
                "needs_update",
                409,
            ),
            (
                IntegrationError::ConfigurationChanged {
                    message: "changed".into(),
                },
                "configuration_changed",
                409,
            ),
            (
                IntegrationError::InvalidCredentials {
                    message: "wrong".into(),
                },
                "invalid_credentials",
                401,
            ),
            (
                IntegrationError::Forbidden {
                    message: "denied".into(),
                },
                "forbidden",
                403,
            ),
            (
                IntegrationError::UnsupportedAuth {
                    message: "unsupported".into(),
                },
                "unsupported_auth",
                422,
            ),
            (
                IntegrationError::Network {
                    message: "offline".into(),
                },
                "network",
                502,
            ),
            (
                IntegrationError::RemoteError {
                    message: "remote".into(),
                },
                "remote_error",
                502,
            ),
            (IntegrationError::Cancelled, "cancelled", 499),
            (IntegrationError::VaultUnavailable, "vault_unavailable", 503),
            (
                IntegrationError::Internal {
                    message: "boom".into(),
                },
                "internal",
                500,
            ),
        ];
        for (error, code, status) in cases {
            assert_eq!(error.code(), code);
            assert_eq!(error.status(), status);
        }
    }

    #[test]
    fn display_carries_the_message() {
        let error = IntegrationError::Validation {
            message: "Expected an object".into(),
        };
        assert_eq!(message_of(&error), "Expected an object");
        assert_eq!(
            message_of(&IntegrationError::Cancelled),
            "Request cancelled"
        );
        assert_eq!(
            message_of(&IntegrationError::VaultUnavailable),
            "Secret vault unavailable"
        );
    }

    #[test]
    fn http_variant_delegates_code_status_and_display_to_source() {
        let source = IntegrationError::Forbidden {
            message: "Нет прав доступа".into(),
        };
        let error = IntegrationError::Http {
            source: Box::new(source),
            url: "http://service/api".into(),
            remote_status: Some(403),
            headers: Some(vec![("X-Session".into(), "expired".into())]),
        };
        assert_eq!(error.code(), "forbidden");
        assert_eq!(error.status(), 403);
        assert_eq!(message_of(&error), "Нет прав доступа");
        // The wrapped source remains reachable through std::error::Error.
        assert!(std::error::Error::source(&error).is_some());
    }

    #[test]
    fn http_variant_can_wrap_a_network_error_without_remote_status() {
        let error = IntegrationError::Http {
            source: Box::new(IntegrationError::Network {
                message: "Нет связи с сервисом. VPN подключён?".into(),
            }),
            url: "http://service/login".into(),
            remote_status: None,
            headers: None,
        };
        assert_eq!(error.code(), "network");
        assert_eq!(error.status(), 502);
    }

    #[test]
    fn secret_vault_error_maps_to_vault_unavailable() {
        let error: IntegrationError = SecretVaultError.into();
        assert_eq!(error.code(), "vault_unavailable");
        assert_eq!(error.status(), 503);
    }

    #[test]
    fn db_error_maps_to_internal() {
        let error: IntegrationError = DbError::Closed.into();
        assert_eq!(error.code(), "internal");
        assert_eq!(error.status(), 500);
        assert!(message_of(&error).contains("closed"));
    }

    #[test]
    fn result_alias_carries_integration_error() {
        let value: IntegrationsResult<u8> = Err(IntegrationError::Cancelled);
        assert!(matches!(value, Err(IntegrationError::Cancelled)));
        let value: IntegrationsResult<u8> = Ok(3);
        assert!(matches!(value, Ok(3)));
    }
}
