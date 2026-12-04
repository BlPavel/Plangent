//! Storage contracts of the integrations domain.
//!
//! The traits and record types here are database-independent: services work
//! only through [`IntegrationsRepository`] and [`ConnectionUsageChecker`], so
//! a future `postgres.rs` can replace `sqlite.rs` without touching business
//! rules. Internal records carry encrypted secret blobs and never leave the
//! domain boundary; public models expose only the `hasSecret` flag.

pub mod sqlite;

use crate::models::{
    AuthConfig, AuthStrategy, ConnectionCheckStatus, CredentialMode, IntegrationConnection,
    IntegrationCredential, IntegrationOrganization, IntegrationsResult,
};

/// Internal credential row including the encrypted secret blob.
///
/// The blob is decrypted only by services, strictly outside repository calls
/// and database transactions.
#[derive(Debug, Clone)]
pub struct CredentialRecord {
    /// Public credential model (with the `hasSecret` flag).
    pub credential: IntegrationCredential,
    /// Encrypted secret, when one is stored.
    pub secret_blob: Option<Vec<u8>>,
}

/// Internal row of an encrypted cached session.
#[derive(Debug, Clone)]
pub struct SessionRecord {
    /// Connection the session belongs to.
    pub connection_id: String,
    /// Credential that produced the session.
    pub credential_id: String,
    /// Credential revision the session was created with.
    pub credential_revision: i64,
    /// Encrypted `AuthSession` payload.
    pub secret_blob: Vec<u8>,
    /// Expiration timestamp, when set.
    pub expires_at: Option<String>,
}

/// Own-account write applied atomically with its connection save.
///
/// The service resolves the identifier (the existing own account or a fresh
/// UUID) and detects username changes; the repository only stores the row.
#[derive(Debug, Clone)]
pub struct OwnCredentialWrite {
    /// Identifier of the own account to create or update.
    pub id: String,
    /// Display name of the own account.
    pub name: String,
    /// Login username.
    pub username: String,
    /// Whether the username changed: bumps `revision`, sets `needs_update`
    /// and invalidates dependent sessions and check statuses.
    pub username_changed: bool,
}

/// Full atomic write of a connection, including its own-account lifecycle.
#[derive(Debug, Clone)]
pub struct SaveConnectionWrite {
    /// Connection identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Normalized service origin.
    pub base_url: String,
    /// Owning organization, if any.
    pub organization_id: Option<String>,
    /// Code-host adapter kind (`gitlab`/`github`), if any.
    pub code_host: Option<String>,
    /// Account resolution mode.
    pub credential_mode: CredentialMode,
    /// Resolved account identifier (explicit or own), if any.
    pub credential_id: Option<String>,
    /// Configured login method.
    pub auth_strategy: AuthStrategy,
    /// Validated authentication settings, stored as JSON.
    pub auth_config: AuthConfig,
    /// Own account to create or update (only for `own` mode).
    pub own_credential: Option<OwnCredentialWrite>,
    /// Previous own account to delete when the connection leaves `own` mode.
    pub remove_own_credential_id: Option<String>,
}

/// Database-independent storage contract of the integrations domain.
///
/// Every multi-write operation is atomic. Implementations live in
/// [`sqlite`] (today) and a future `postgres` module; services never see SQL.
pub trait IntegrationsRepository: Send + Sync {
    // Organizations

    /// All organizations ordered by name.
    fn list_organizations(&self) -> IntegrationsResult<Vec<IntegrationOrganization>>;
    /// One organization, when it exists.
    fn get_organization(&self, id: &str) -> IntegrationsResult<Option<IntegrationOrganization>>;
    /// Atomically saves an organization; with `invalidate_inherited` also
    /// clears sessions and last-check fields of its `inherit` connections
    /// (used when the default `credential_id` changes).
    fn save_organization(
        &self,
        id: &str,
        name: &str,
        credential_id: Option<&str>,
        invalidate_inherited: bool,
    ) -> IntegrationsResult<IntegrationOrganization>;
    /// Atomically invalidates dependent connections/credentials and deletes
    /// the organization.
    fn delete_organization(&self, id: &str) -> IntegrationsResult<()>;

    // Credentials

    /// All credentials except the `own` accounts of concrete connections,
    /// ordered by name.
    fn list_public_credentials(&self) -> IntegrationsResult<Vec<IntegrationCredential>>;
    /// Internal credential row with the encrypted secret, when it exists.
    fn get_credential_record(&self, id: &str) -> IntegrationsResult<Option<CredentialRecord>>;
    /// Atomically saves a credential; with `username_changed` bumps
    /// `revision`, sets `needs_update`, deletes the credential's sessions and
    /// resets the last-check fields of every dependent connection.
    fn save_credential(
        &self,
        id: &str,
        organization_id: Option<&str>,
        name: &str,
        username: &str,
        username_changed: bool,
    ) -> IntegrationsResult<IntegrationCredential>;
    /// Atomically stores the encrypted secret, sets `ready`, bumps `revision`
    /// and invalidates dependent sessions and check statuses.
    fn set_credential_secret(
        &self,
        id: &str,
        secret_blob: &[u8],
    ) -> IntegrationsResult<IntegrationCredential>;
    /// Optimistically sets `needs_update` on the credential and its dependent
    /// connections only while `revision` still matches; clears their sessions.
    /// Returns whether the revision matched.
    fn mark_credential_needs_update_if_revision_matches(
        &self,
        id: &str,
        revision: i64,
    ) -> IntegrationsResult<bool>;
    /// Marks a rejected credential and invalidates its dependents only while
    /// the effective credential and authentication settings still match.
    fn reject_credential_if_current(
        &self,
        connection: &IntegrationConnection,
        credential_id: &str,
        revision: i64,
    ) -> IntegrationsResult<bool>;
    /// Atomically invalidates dependents and deletes the credential.
    fn delete_credential(&self, id: &str) -> IntegrationsResult<()>;

    // Connections

    /// All connections ordered by name.
    fn list_connections(&self) -> IntegrationsResult<Vec<IntegrationConnection>>;
    /// One connection, when it exists.
    fn get_connection(&self, id: &str) -> IntegrationsResult<Option<IntegrationConnection>>;
    /// Atomically saves a connection, including creating/updating its `own`
    /// account, clearing the session and last-check fields, and deleting the
    /// previous `own` account when the mode changed.
    fn save_connection(
        &self,
        write: SaveConnectionWrite,
    ) -> IntegrationsResult<IntegrationConnection>;
    /// Atomically deletes a connection and, in `own` mode, its own account.
    fn delete_connection(
        &self,
        id: &str,
        own_credential_id: Option<&str>,
    ) -> IntegrationsResult<()>;
    /// Stores the result of the last connection check with a fresh timestamp.
    fn record_connection_check(
        &self,
        id: &str,
        status: ConnectionCheckStatus,
        message: &str,
    ) -> IntegrationsResult<()>;
    /// Records a check only while the settings and credential it checked match.
    fn record_connection_check_if_current(
        &self,
        connection: &IntegrationConnection,
        credential_id: &str,
        revision: i64,
        status: ConnectionCheckStatus,
        message: &str,
    ) -> IntegrationsResult<bool>;

    // Sessions

    /// Encrypted session of a connection, when cached.
    fn load_session(&self, connection_id: &str) -> IntegrationsResult<Option<SessionRecord>>;
    /// Checks the current configuration without decrypting the credential.
    fn auth_is_current(
        &self,
        connection: &IntegrationConnection,
        credential_id: &str,
        revision: i64,
    ) -> IntegrationsResult<bool>;
    /// Inserts or replaces the cached session only for the current configuration.
    fn save_session_if_current(
        &self,
        connection: &IntegrationConnection,
        credential_id: &str,
        revision: i64,
        secret_blob: &[u8],
    ) -> IntegrationsResult<bool>;
    /// Seeds a cached session for repository and service tests.
    #[cfg(test)]
    fn save_session(
        &self,
        connection_id: &str,
        credential_id: &str,
        credential_revision: i64,
        secret_blob: &[u8],
    ) -> IntegrationsResult<()>;
    /// Deletes the cached session of a connection.
    #[cfg(test)]
    fn delete_session(&self, connection_id: &str) -> IntegrationsResult<()>;
    /// Deletes the exact cached record previously read by a caller.
    fn clear_session_if_matches(&self, session: &SessionRecord) -> IntegrationsResult<bool>;
}

/// Cross-domain check of connection usage (for example by `projects`).
///
/// The concrete implementation lives at the composition level
/// (`plangent-node`); the domain itself never queries foreign tables.
pub trait ConnectionUsageChecker: Send + Sync {
    /// Whether an external domain still references the connection.
    fn is_connection_in_use(&self, connection_id: &str) -> IntegrationsResult<bool>;
}

/// Default checker for standalone tests: no external domain exists.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopUsageChecker;

impl ConnectionUsageChecker for NoopUsageChecker {
    fn is_connection_in_use(&self, _connection_id: &str) -> IntegrationsResult<bool> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noop_usage_checker_reports_every_connection_free() {
        let checker = NoopUsageChecker;
        assert!(!checker.is_connection_in_use("conn-1").unwrap());
        assert!(!checker.is_connection_in_use("").unwrap());
    }

    #[test]
    fn contracts_are_object_safe_and_thread_safe() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<NoopUsageChecker>();
        let _: Option<&dyn ConnectionUsageChecker> = Some(&NoopUsageChecker);
        // The repository trait stays usable behind an Arc for the facade.
        fn accepts_repository(_repo: std::sync::Arc<dyn IntegrationsRepository>) {}
        fn accepts_checker(_checker: std::sync::Arc<dyn ConnectionUsageChecker>) {}
        let _ = accepts_repository;
        let _ = accepts_checker;
    }
}
