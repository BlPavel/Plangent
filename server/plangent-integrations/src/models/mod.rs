//! Data models and the error contract of the integrations domain.
//!
//! The layer holds only structures, enums and error types; validation rules,
//! presets, storage and networking live in `services/`, `repositories/` and
//! `http/`.

pub mod error;
pub mod types;

pub use error::{IntegrationError, IntegrationsResult};
pub use types::{
    AuthConfig, AuthSession, AuthStrategy, CancellationToken, CheckDetail, CheckResultKey,
    ConnectionCheck, ConnectionCheckStatus, Cookie, CredentialMode, CredentialStatus, HeaderRule,
    HttpReply, IntegrationConnection, IntegrationCredential, IntegrationOrganization,
    IntegrationPreset, NormalizedBaseUrl, RequestOptions, ResponseRule, SecretStorageStatus,
    SessionStrategy,
};
