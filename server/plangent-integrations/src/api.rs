//! Public facade of the integrations domain.
//!
//! [`Integrations`] assembles the CRUD services, authentication, requests and
//! the network layer over caller-provided database, vault, usage-checker and
//! transport implementations. It contains no business logic and no SQL: every
//! method delegates to `services/`, exactly like the `Git` and `Terminals`
//! facades in `plangent-node`.

use std::sync::Arc;

use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::secrets::{SecretVault, VaultKind};
use serde_json::Value;

use crate::http::response_rules;
use crate::http::transport::{HttpTransport, ReqwestTransport};
use crate::models::{
    HttpReply, IntegrationConnection, IntegrationCredential, IntegrationOrganization,
    IntegrationPreset, IntegrationsResult, NormalizedBaseUrl, RequestOptions, ResponseRule,
    SecretStorageStatus,
};
use crate::repositories::sqlite::{init_sqlite_schema, SqliteIntegrationsRepository};
use crate::repositories::IntegrationsRepository;
use crate::services::auth::AuthService;
use crate::services::connections::ConnectionsService;
use crate::services::credentials::CredentialsService;
use crate::services::organizations::OrganizationsService;
use crate::services::requests::RequestsService;
use crate::services::{presets, validation};
use plangent_platform::db::sqlite::SqliteTransaction;

/// Fully assembled integrations domain.
pub struct Integrations {
    repo: Arc<dyn IntegrationsRepository>,
    organizations: OrganizationsService,
    credentials: CredentialsService,
    connections: Arc<ConnectionsService>,
    auth: Arc<AuthService>,
    requests: RequestsService,
    vault: Arc<dyn SecretVault>,
}

impl Integrations {
    /// Builds the facade for any database, vault and transport
    /// (SQLite and `reqwest` today; mocks and PostgreSQL later).
    pub fn new(
        repo: Arc<dyn IntegrationsRepository>,
        vault: Arc<dyn SecretVault>,
        transport: Arc<dyn HttpTransport>,
    ) -> Self {
        let connections = Arc::new(ConnectionsService::new(repo.clone()));
        let auth = Arc::new(AuthService::new(
            repo.clone(),
            vault.clone(),
            transport,
            connections.clone(),
        ));
        let requests = RequestsService::new(repo.clone(), auth.clone(), connections.clone());
        Self {
            repo: repo.clone(),
            organizations: OrganizationsService::new(repo.clone()),
            credentials: CredentialsService::new(repo, vault.clone()),
            connections,
            auth,
            requests,
            vault,
        }
    }

    /// Convenience factory for the standard SQLite + `reqwest` setup.
    pub fn with_sqlite(
        db: SqliteDatabase,
        vault: Arc<dyn SecretVault>,
    ) -> IntegrationsResult<Self> {
        let repo = Arc::new(SqliteIntegrationsRepository::new(db));
        let transport = Arc::new(ReqwestTransport::new()?);
        Ok(Self::new(repo, vault, transport))
    }

    /// Applies the minimal DDL of the four `integration_*` tables (standalone
    /// SQLite tests only; Node owns production migrations).
    pub fn init_sqlite_schema(db: &SqliteDatabase) -> IntegrationsResult<()> {
        init_sqlite_schema(db)
    }

    /// Availability and kind of the facade's vault.
    pub fn storage_status(&self) -> SecretStorageStatus {
        self.storage_status_with(self.vault.as_ref())
    }

    /// Availability and kind of an explicitly given vault (the synchronous
    /// N-API path passes a vault bound to the calling JS thread).
    pub fn storage_status_with(&self, vault: &dyn SecretVault) -> SecretStorageStatus {
        let kind = vault.kind();
        SecretStorageStatus {
            kind,
            available: vault.is_available(),
            insecure_dev_storage: kind == VaultKind::DevFile,
        }
    }

    // Organizations

    /// All organizations ordered by name.
    pub fn list_organizations(&self) -> IntegrationsResult<Vec<IntegrationOrganization>> {
        self.organizations.list()
    }

    /// One organization, when it exists.
    pub fn get_organization(
        &self,
        id: &str,
    ) -> IntegrationsResult<Option<IntegrationOrganization>> {
        self.organizations.get(id)
    }

    /// Creates or updates an organization.
    pub fn save_organization(
        &self,
        input: Value,
        id: Option<&str>,
    ) -> IntegrationsResult<IntegrationOrganization> {
        self.organizations.save(&input, id)
    }

    /// Deletes an organization and invalidates its dependents.
    pub fn delete_organization(&self, id: &str) -> IntegrationsResult<()> {
        self.organizations.delete(id)
    }

    // Credentials

    /// All shared accounts (private `own` accounts are hidden).
    pub fn list_credentials(&self) -> IntegrationsResult<Vec<IntegrationCredential>> {
        self.credentials.list()
    }

    /// One shared account, when it exists.
    pub fn get_credential(&self, id: &str) -> IntegrationsResult<Option<IntegrationCredential>> {
        self.credentials.get(id)
    }

    /// Creates or updates a credential.
    pub fn save_credential(
        &self,
        input: Value,
        id: Option<&str>,
    ) -> IntegrationsResult<IntegrationCredential> {
        self.credentials.save(&input, id)
    }

    /// Replaces the secret through the facade's vault.
    pub fn set_password(
        &self,
        id: &str,
        password: &str,
    ) -> IntegrationsResult<IntegrationCredential> {
        self.credentials.set_password(id, password)
    }

    /// Replaces the secret through an explicitly given vault.
    pub fn set_password_with(
        &self,
        id: &str,
        password: &str,
        vault: &dyn SecretVault,
    ) -> IntegrationsResult<IntegrationCredential> {
        self.credentials.set_password_with(id, password, vault)
    }

    /// Deletes a credential unless a connection owns it.
    pub fn delete_credential(&self, id: &str) -> IntegrationsResult<()> {
        self.credentials.delete(id)
    }

    // Connections

    /// All connections ordered by name.
    pub fn list_connections(&self) -> IntegrationsResult<Vec<IntegrationConnection>> {
        self.connections.list()
    }

    /// One connection, when it exists.
    pub fn get_connection(&self, id: &str) -> IntegrationsResult<Option<IntegrationConnection>> {
        self.connections.get(id)
    }

    /// One connection or a 404 `Not found` error.
    pub fn require_connection(&self, id: &str) -> IntegrationsResult<IntegrationConnection> {
        self.connections.require(id)
    }

    /// Resolves the account a connection effectively uses.
    pub fn effective_credential(
        &self,
        connection: &IntegrationConnection,
    ) -> IntegrationsResult<Option<IntegrationCredential>> {
        self.connections.effective_credential(connection)
    }

    /// Creates or updates a connection, including its `own` account lifecycle.
    pub fn save_connection(
        &self,
        input: Value,
        id: Option<&str>,
    ) -> IntegrationsResult<IntegrationConnection> {
        self.connections.save(&input, id)
    }

    /// Whether a connection still exists, checked inside an active transaction.
    pub fn connection_exists_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        connection_id: &str,
    ) -> IntegrationsResult<bool> {
        self.repo.connection_exists_in_tx(tx, connection_id)
    }

    /// Reads one connection inside an active transaction (workflow use only).
    pub(crate) fn get_connection_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
    ) -> IntegrationsResult<Option<IntegrationConnection>> {
        self.repo.get_connection_in_tx(tx, id)
    }

    /// Deletes one connection inside an active transaction (workflow use only).
    pub(crate) fn delete_connection_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        id: &str,
        own_credential_id: Option<&str>,
    ) -> IntegrationsResult<()> {
        self.repo.delete_connection_in_tx(tx, id, own_credential_id)
    }

    // Requests and checks

    /// Sends an authenticated request with one relogin on an expired session.
    pub async fn authenticated_request(
        &self,
        connection_id: &str,
        path: &str,
        options: RequestOptions,
    ) -> IntegrationsResult<HttpReply> {
        self.requests
            .authenticated_request(connection_id, path, options)
            .await
    }

    /// Checks a connection and records the result.
    pub async fn check_connection(
        &self,
        connection_id: &str,
    ) -> IntegrationsResult<crate::models::ConnectionCheck> {
        self.requests.check_connection(connection_id).await
    }

    /// Current authentication context (connection settings and secret).
    pub fn auth_context(
        &self,
        connection_id: &str,
    ) -> IntegrationsResult<crate::services::auth::AuthContext> {
        self.auth.auth_context(connection_id)
    }

    /// Built-in connection presets.
    pub fn list_presets() -> Vec<IntegrationPreset> {
        presets::list_presets()
    }

    /// Normalizes a service URL to its HTTP(S) origin.
    pub fn normalize_base_url(value: &Value) -> IntegrationsResult<NormalizedBaseUrl> {
        validation::normalize_base_url(value)
    }

    /// Validates and normalizes a path relative to the service root.
    pub fn relative_path(value: &Value) -> IntegrationsResult<String> {
        validation::relative_path(value)
    }

    /// Resolves a relative path against a service origin.
    pub fn request_url(base: &str, path: &str) -> IntegrationsResult<String> {
        validation::request_url(base, path)
    }

    /// Validates authentication settings for a login strategy.
    pub fn validate_auth_config(
        strategy: crate::models::AuthStrategy,
        value: &Value,
    ) -> IntegrationsResult<crate::models::AuthConfig> {
        validation::validate_auth_config(strategy, value)
    }

    /// Whether an HTTP reply matches a response rule.
    pub fn matches(reply: &HttpReply, rule: Option<&ResponseRule>) -> IntegrationsResult<bool> {
        response_rules::matches(reply, rule)
    }

    /// Recursively masks secret-bearing values for diagnostics.
    pub fn redact(value: &Value, secret_headers: &[String]) -> Value {
        validation::redact(value, secret_headers)
    }
}

impl std::fmt::Debug for Integrations {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Integrations")
            .field("storage", &self.storage_status())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plangent_platform::secrets::{InMemoryVault, SecretResult, SecretVaultError};
    use serde_json::json;

    struct FixedVault {
        kind: VaultKind,
        available: bool,
    }

    impl SecretVault for FixedVault {
        fn kind(&self) -> VaultKind {
            self.kind
        }
        fn is_available(&self) -> bool {
            self.available
        }
        fn encrypt(&self, _plain: &str) -> SecretResult<Vec<u8>> {
            Err(SecretVaultError)
        }
        fn decrypt(&self, _blob: &[u8]) -> SecretResult<String> {
            Err(SecretVaultError)
        }
    }

    #[test]
    fn storage_status_reports_kind_availability_and_dev_storage() {
        let vault = Arc::new(InMemoryVault::new());
        let facade =
            Integrations::with_sqlite(SqliteDatabase::open_in_memory().expect("database"), vault)
                .expect("facade");
        let status = facade.storage_status();
        assert_eq!(status.kind, VaultKind::InMemory);
        assert!(status.available);
        assert!(!status.insecure_dev_storage);

        let dev_file = FixedVault {
            kind: VaultKind::DevFile,
            available: true,
        };
        let status = facade.storage_status_with(&dev_file);
        assert_eq!(status.kind, VaultKind::DevFile);
        assert!(status.insecure_dev_storage);

        let unavailable = FixedVault {
            kind: VaultKind::SafeStorage,
            available: false,
        };
        let status = facade.storage_status_with(&unavailable);
        assert_eq!(status.kind, VaultKind::SafeStorage);
        assert!(!status.available);
        assert!(!status.insecure_dev_storage);
    }

    #[test]
    fn facade_delegates_crud_and_static_helpers() {
        let db = SqliteDatabase::open_in_memory().expect("database");
        Integrations::init_sqlite_schema(&db).expect("schema");
        // Applying the DDL twice must stay a no-op.
        Integrations::init_sqlite_schema(&db).expect("schema again");
        let facade =
            Integrations::with_sqlite(db.clone(), Arc::new(InMemoryVault::new())).expect("facade");

        let organization = facade
            .save_organization(json!({ "name": "Org" }), Some("org"))
            .expect("organization");
        assert_eq!(
            facade.get_organization("org").expect("get"),
            Some(organization.clone())
        );
        let credential = facade
            .save_credential(
                json!({ "name": "Account", "username": "alice", "organization_id": "org" }),
                None,
            )
            .expect("credential");
        facade
            .set_password(&credential.id, "secret")
            .expect("password");
        let connection = facade
            .save_connection(
                json!({
                    "name": "Service",
                    "base_url": "http://service",
                    "organization_id": "org",
                    "credential_mode": "credential",
                    "credential_id": credential.id,
                    "auth_strategy": "token",
                    "auth_config": { "check_path": "/user", "token_header": "X-Token" }
                }),
                None,
            )
            .expect("connection");
        assert_eq!(facade.list_connections().expect("list").len(), 1);
        assert_eq!(
            facade
                .effective_credential(&connection)
                .expect("effective")
                .expect("credential")
                .id,
            credential.id
        );
        assert_eq!(Integrations::list_presets().len(), 3);
        assert_eq!(
            Integrations::normalize_base_url(&json!("http://service/page"))
                .expect("normalize")
                .base_url,
            "http://service"
        );
        assert_eq!(
            Integrations::relative_path(&json!("a")).expect("relative path"),
            "/a"
        );
        assert_eq!(
            Integrations::request_url("http://service", "/a").expect("url"),
            "http://service/a"
        );
        assert_eq!(
            Integrations::redact(&json!({ "password": "x", "name": "n" }), &[]),
            json!({ "password": "[REDACTED]", "name": "n" })
        );
        assert!(!Integrations::matches(
            &HttpReply {
                status: 200,
                headers: Vec::new(),
                body: String::new(),
                url: "http://service".into(),
                redirects: Vec::new(),
            },
            None
        )
        .expect("matches"));
        db.in_transaction(|tx| {
            crate::unchecked::delete_connection_in_tx(&facade, tx, &connection.id).map_err(
                |error| plangent_platform::db::DbError::Query {
                    message: error.to_string(),
                },
            )
        })
        .expect("delete");
        assert!(facade.list_connections().expect("list").is_empty());
    }
}
