//! Integrations domain module of the Plangent server.
//!
//! The crate owns integration organizations, credentials and connections,
//! their storage, sessions and the authenticated HTTP client. Consumers keep
//! their own HTTP contracts; this module owns the integration state. It
//! depends only on the platform crate, never on other domain crates.
//!
//! Low-level write primitives live in [`unchecked`] and are intended for
//! `plangent-workflows` only.
//!
//! Layers follow the standard database-domain layout: `models/` (data types
//! and errors), `services/` (business rules), `repositories/` (storage) and
//! `http/` (network). The public facade is [`api::Integrations`], assembled
//! from the CRUD services, authentication, requests and the HTTP transport.

#![forbid(unsafe_code)]

pub mod api;
pub mod http;
pub mod models;
pub mod repositories;
pub mod services;
pub mod unchecked;

#[cfg(test)]
mod test_support;

pub use api::Integrations;
pub use models::{
    AuthConfig, AuthSession, AuthStrategy, CancellationToken, CheckDetail, CheckResultKey,
    ConnectionCheck, ConnectionCheckStatus, Cookie, CredentialMode, CredentialStatus, HeaderRule,
    HttpReply, IntegrationConnection, IntegrationCredential, IntegrationError,
    IntegrationOrganization, IntegrationPreset, IntegrationsResult, NormalizedBaseUrl,
    RequestOptions, ResponseRule, SecretStorageStatus, SessionStrategy,
};
pub use services::auth::{AuthContext, AuthService};
pub use services::presets::list_presets;
pub use services::requests::RequestsService;
pub use services::validation::{
    normalize_base_url, redact, relative_path, request_url, validate_auth_config,
};
