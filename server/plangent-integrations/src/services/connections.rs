//! CRUD of integration connections and their private (`own`) accounts.
//!
//! Ported one-to-one from `saveConnection`, `getConnection`, `listConnections`,
//! `requireConnection`, `effectiveCredential` and `deleteConnection` in
//! `server/core/integrations/index.ts`. The service resolves and validates the
//! input; the atomic write (including the own-account lifecycle and the reset
//! of the cached session and last-check fields) lives in the repository.
//! Cross-domain usage is checked through [`ConnectionUsageChecker`] only.

use std::sync::Arc;

use serde_json::{json, Value};
use uuid::Uuid;

use crate::models::{
    AuthStrategy, CredentialMode, IntegrationConnection, IntegrationCredential, IntegrationError,
    IntegrationsResult,
};
use crate::repositories::{
    ConnectionUsageChecker, IntegrationsRepository, OwnCredentialWrite, SaveConnectionWrite,
};
use crate::services::credentials::reject_secret_fields;
use crate::services::organizations::resolve_organization_id;
use crate::services::validation::{
    defined_field, normalize_base_url, nullish_field, object, required, text, validate_auth_config,
    validation,
};

/// Connections CRUD on top of the storage and usage-check contracts.
pub struct ConnectionsService {
    repo: Arc<dyn IntegrationsRepository>,
    usage_checker: Arc<dyn ConnectionUsageChecker>,
}

impl ConnectionsService {
    /// Wraps the shared repository and the cross-domain usage checker.
    pub fn new(
        repo: Arc<dyn IntegrationsRepository>,
        usage_checker: Arc<dyn ConnectionUsageChecker>,
    ) -> Self {
        Self {
            repo,
            usage_checker,
        }
    }

    /// All connections ordered by name.
    pub fn list(&self) -> IntegrationsResult<Vec<IntegrationConnection>> {
        self.repo.list_connections()
    }

    /// One connection, when it exists.
    pub fn get(&self, id: &str) -> IntegrationsResult<Option<IntegrationConnection>> {
        self.repo.get_connection(id)
    }

    /// One connection or a 404 `Not found` error.
    pub fn require(&self, id: &str) -> IntegrationsResult<IntegrationConnection> {
        required(self.repo.get_connection(id)?)
    }

    /// Resolves the account a connection effectively uses: the organization
    /// default for `inherit`, the explicit account for `credential`/`own`.
    pub fn effective_credential(
        &self,
        connection: &IntegrationConnection,
    ) -> IntegrationsResult<Option<IntegrationCredential>> {
        let credential_id = match connection.credential_mode {
            CredentialMode::Inherit => match &connection.organization_id {
                Some(organization_id) => self
                    .repo
                    .get_organization(organization_id)?
                    .and_then(|organization| organization.credential_id),
                None => None,
            },
            CredentialMode::Credential | CredentialMode::Own => connection.credential_id.clone(),
        };
        match credential_id {
            Some(id) => Ok(self
                .repo
                .get_credential_record(&id)?
                .map(|record| record.credential)),
            None => Ok(None),
        }
    }

    /// Creates or updates a connection, including its `own` account lifecycle.
    pub fn save(
        &self,
        input: &Value,
        id: Option<&str>,
    ) -> IntegrationsResult<IntegrationConnection> {
        let data = object(input)?;
        let id = id
            .map(String::from)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let old = self.repo.get_connection(&id)?;
        reject_secret_fields(data)?;

        let name = text(
            &nullish_field(
                data,
                "name",
                old.as_ref().map(|c| json!(c.name)).unwrap_or(Value::Null),
            ),
            "name",
        )?;
        let base_url = normalize_base_url(&nullish_field(
            data,
            "base_url",
            old.as_ref()
                .map(|c| json!(c.base_url))
                .unwrap_or(Value::Null),
        ))?
        .base_url;

        let org_value = defined_field(
            data,
            "organization_id",
            old.as_ref()
                .and_then(|c| c.organization_id.clone())
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        let organization_id = resolve_organization_id(self.repo.as_ref(), &org_value)?;

        let mode = parse_mode(&nullish_field(
            data,
            "credential_mode",
            old.as_ref()
                .map(|c| json!(c.credential_mode))
                .unwrap_or(json!("inherit")),
        ))?;

        let host_value = defined_field(
            data,
            "code_host",
            old.as_ref()
                .and_then(|c| c.code_host.clone())
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        let code_host = match &host_value {
            Value::Null => None,
            Value::String(host) if host == "gitlab" || host == "github" => Some(host.clone()),
            _ => return Err(validation("Unsupported code host")),
        };

        let strategy = parse_strategy(&nullish_field(
            data,
            "auth_strategy",
            old.as_ref()
                .map(|c| json!(c.auth_strategy))
                .unwrap_or(json!("auto")),
        ))?;
        let config_value = nullish_field(
            data,
            "auth_config",
            old.as_ref()
                .map(|c| json!(c.auth_config))
                .unwrap_or(json!({})),
        );
        let auth_config = validate_auth_config(strategy, &config_value)?;

        let cid_value = defined_field(
            data,
            "credential_id",
            old.as_ref()
                .and_then(|c| c.credential_id.clone())
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        let mut credential_id = match &cid_value {
            Value::String(cid) => Some(cid.clone()),
            _ => None,
        };
        match mode {
            CredentialMode::Inherit => credential_id = None,
            CredentialMode::Credential => {
                // Only public accounts of the same organization are allowed;
                // `own` accounts of other connections are hidden from the list.
                let chosen = match &cid_value {
                    Value::String(cid) => self
                        .repo
                        .list_public_credentials()?
                        .into_iter()
                        .find(|c| &c.id == cid && c.organization_id == organization_id),
                    _ => None,
                };
                match chosen {
                    Some(credential) => credential_id = Some(credential.id),
                    None => {
                        return Err(validation("Choose an account from this organization"));
                    }
                }
            }
            CredentialMode::Own => {
                if !old
                    .as_ref()
                    .is_some_and(|c| c.credential_mode == CredentialMode::Own)
                {
                    credential_id = None;
                }
            }
        }

        let mut own_credential = None;
        if mode == CredentialMode::Own {
            let existing_own_id = old
                .as_ref()
                .filter(|c| c.credential_mode == CredentialMode::Own)
                .and_then(|c| c.credential_id.clone());
            let existing = match &existing_own_id {
                Some(own_id) => self.repo.get_credential_record(own_id)?,
                None => None,
            };
            // `data.own_credential ?? (cid ? getCredential(cid) : {})`: a
            // present id with a missing row yields null and fails `object()`.
            let fallback = match &existing_own_id {
                Some(_) => existing
                    .as_ref()
                    .map(|r| json!(r.credential))
                    .unwrap_or(Value::Null),
                None => json!({}),
            };
            let own_value = nullish_field(data, "own_credential", fallback);
            let own = object(&own_value)?;
            reject_secret_fields(own)?;
            let username = text(
                &nullish_field(
                    own,
                    "username",
                    existing
                        .as_ref()
                        .map(|r| json!(r.credential.username))
                        .unwrap_or(Value::Null),
                ),
                "username",
            )?;
            let username_changed = existing
                .as_ref()
                .is_some_and(|r| r.credential.username != username);
            let own_id = existing_own_id.unwrap_or_else(|| Uuid::new_v4().to_string());
            credential_id = Some(own_id.clone());
            own_credential = Some(OwnCredentialWrite {
                id: own_id,
                name: format!("{name} account"),
                username,
                username_changed,
            });
        }

        let remove_own_credential_id = old
            .as_ref()
            .filter(|c| c.credential_mode == CredentialMode::Own)
            .and_then(|c| c.credential_id.clone())
            .filter(|old_own| Some(old_own) != credential_id.as_ref());

        self.repo.save_connection(SaveConnectionWrite {
            id,
            name,
            base_url,
            organization_id,
            code_host,
            credential_mode: mode,
            credential_id,
            auth_strategy: strategy,
            auth_config,
            own_credential,
            remove_own_credential_id,
        })
    }

    /// Deletes a connection unless an external domain still uses it; in `own`
    /// mode the private account is deleted with it.
    pub fn delete(&self, id: &str) -> IntegrationsResult<()> {
        let connection = required(self.repo.get_connection(id)?)?;
        if self.usage_checker.is_connection_in_use(id)? {
            return Err(IntegrationError::InUse {
                message: "Connection is used by a source".into(),
            });
        }
        let own_credential_id = match connection.credential_mode {
            CredentialMode::Own => connection.credential_id.as_deref(),
            _ => None,
        };
        self.repo.delete_connection(id, own_credential_id)
    }
}

/// Parses `credential_mode` exactly like the Node membership check.
fn parse_mode(value: &Value) -> IntegrationsResult<CredentialMode> {
    match value.as_str() {
        Some("inherit") => Ok(CredentialMode::Inherit),
        Some("credential") => Ok(CredentialMode::Credential),
        Some("own") => Ok(CredentialMode::Own),
        _ => Err(validation("Invalid account mode")),
    }
}

/// Parses `auth_strategy` exactly like the Node membership check.
fn parse_strategy(value: &Value) -> IntegrationsResult<AuthStrategy> {
    match value.as_str() {
        Some("basic") => Ok(AuthStrategy::Basic),
        Some("form") => Ok(AuthStrategy::Form),
        Some("auto") => Ok(AuthStrategy::Auto),
        Some("token") => Ok(AuthStrategy::Token),
        Some("browser") => Ok(AuthStrategy::Browser),
        Some("api-login") => Ok(AuthStrategy::ApiLogin),
        _ => Err(validation("Invalid login strategy")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ConnectionCheckStatus, CredentialStatus};
    use crate::repositories::sqlite::{init_sqlite_schema, SqliteIntegrationsRepository};
    use crate::repositories::NoopUsageChecker;
    use crate::services::credentials::CredentialsService;
    use crate::services::organizations::OrganizationsService;
    use plangent_platform::db::sqlite::SqliteDatabase;
    use plangent_platform::secrets::InMemoryVault;
    use serde_json::json;

    struct Fixture {
        db: SqliteDatabase,
        repo: Arc<SqliteIntegrationsRepository>,
        organizations: OrganizationsService,
        credentials: CredentialsService,
        connections: ConnectionsService,
    }

    fn setup() -> Fixture {
        setup_with_checker(Arc::new(NoopUsageChecker))
    }

    fn setup_with_checker(usage_checker: Arc<dyn ConnectionUsageChecker>) -> Fixture {
        let db = SqliteDatabase::open_in_memory().unwrap();
        init_sqlite_schema(&db).unwrap();
        let repo = Arc::new(SqliteIntegrationsRepository::new(db.clone()));
        let organizations = OrganizationsService::new(repo.clone());
        let credentials = CredentialsService::new(repo.clone(), Arc::new(InMemoryVault::new()));
        let connections = ConnectionsService::new(repo.clone(), usage_checker);
        Fixture {
            db,
            repo,
            organizations,
            credentials,
            connections,
        }
    }

    /// A checker that reports the listed connections as used by projects.
    struct UsedConnections(Vec<&'static str>);

    impl ConnectionUsageChecker for UsedConnections {
        fn is_connection_in_use(&self, connection_id: &str) -> IntegrationsResult<bool> {
            Ok(self.0.contains(&connection_id))
        }
    }

    /// A checker whose query fails; the error must reach the caller.
    struct FailingChecker;

    impl ConnectionUsageChecker for FailingChecker {
        fn is_connection_in_use(&self, _connection_id: &str) -> IntegrationsResult<bool> {
            Err(IntegrationError::Internal {
                message: "usage check failed".into(),
            })
        }
    }

    fn connection_input(name: &str) -> Value {
        json!({
            "name": name,
            "base_url": "http://service",
            "auth_strategy": "basic",
            "auth_config": { "check_path": "/user" }
        })
    }

    fn seed_credential(f: &Fixture, id: &str, organization_id: Option<&str>) {
        f.repo
            .save_credential(id, organization_id, id, "alice", false)
            .unwrap();
    }

    fn mark_checked(repo: &SqliteIntegrationsRepository, connection_id: &str) {
        repo.record_connection_check(connection_id, ConnectionCheckStatus::Ok, "works")
            .unwrap();
    }

    fn seed_session(repo: &SqliteIntegrationsRepository, connection_id: &str, credential_id: &str) {
        repo.save_session(connection_id, credential_id, 1, b"encrypted-session")
            .unwrap();
    }

    fn last_check(db: &SqliteDatabase, connection_id: &str) -> (String, Option<String>, String) {
        db.with_connection(|conn| {
            Ok(conn.query_row(
                "SELECT last_check_status, last_check_at, last_check_message \
                 FROM integration_connections WHERE id=?1",
                rusqlite::params![connection_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?)
        })
        .unwrap()
    }

    fn unchecked() -> (String, Option<String>, String) {
        ("unchecked".into(), None, String::new())
    }

    fn assert_validation<T: std::fmt::Debug>(result: IntegrationsResult<T>, message: &str) {
        match result {
            Err(error) => {
                assert_eq!(error.code(), "validation", "unexpected code for {error}");
                assert_eq!(error.status(), 400);
                assert_eq!(error.to_string(), message);
            }
            Ok(value) => panic!("expected Validation({message:?}), got {value:?}"),
        }
    }

    fn assert_not_found<T: std::fmt::Debug>(result: IntegrationsResult<T>) {
        match result {
            Err(error) => {
                assert_eq!(error.code(), "not_found");
                assert_eq!(error.status(), 404);
                assert_eq!(error.to_string(), "Not found");
            }
            Ok(value) => panic!("expected NotFound, got {value:?}"),
        }
    }

    #[test]
    fn list_get_require_start_empty() {
        let f = setup();
        assert!(f.connections.list().unwrap().is_empty());
        assert!(f.connections.get("missing").unwrap().is_none());
        assert_not_found(f.connections.require("missing"));
    }

    #[test]
    fn save_creates_with_uuid_and_defaults() {
        let f = setup();
        let connection = f
            .connections
            .save(&connection_input("Service"), None)
            .unwrap();
        assert!(Uuid::parse_str(&connection.id).is_ok());
        assert_eq!(connection.name, "Service");
        assert_eq!(connection.base_url, "http://service");
        assert_eq!(connection.organization_id, None);
        assert_eq!(connection.code_host, None);
        assert_eq!(connection.credential_mode, CredentialMode::Inherit);
        assert_eq!(connection.credential_id, None);
        assert_eq!(connection.auth_strategy, AuthStrategy::Basic);
        assert_eq!(connection.auth_config.check_path, "/user");
        assert_eq!(
            connection.last_check_status,
            ConnectionCheckStatus::Unchecked
        );
        assert_eq!(connection.last_check_at, None);
        assert_eq!(connection.last_check_message, "");
        assert_eq!(
            f.connections.get(&connection.id).unwrap(),
            Some(connection.clone())
        );
        assert_eq!(f.connections.require(&connection.id).unwrap(), connection);
        assert_eq!(f.connections.list().unwrap().len(), 1);
    }

    #[test]
    fn save_defaults_strategy_to_auto() {
        let f = setup();
        let input = json!({
            "name": "Service",
            "base_url": "http://service",
            "auth_config": { "check_path": "/user", "strategies": ["basic", "form"],
                "login_path": "/login", "username_field": "u", "password_field": "p" }
        });
        let connection = f.connections.save(&input, None).unwrap();
        assert_eq!(connection.auth_strategy, AuthStrategy::Auto);
    }

    #[test]
    fn save_rejects_secret_fields() {
        let f = setup();
        for key in ["password", "secret", "secret_blob"] {
            let mut input = connection_input("Service");
            input[key] = json!("x");
            assert_validation(
                f.connections.save(&input, None),
                "Use the password endpoint",
            );
        }
    }

    #[test]
    fn save_requires_and_trims_name_and_keeps_old_on_update() {
        let f = setup();
        assert_validation(
            f.connections
                .save(&json!({ "base_url": "http://service" }), None),
            "name is required",
        );
        let connection = f.connections.save(&json!({ "name": "  Service  ", "base_url": "http://service", "auth_strategy": "basic", "auth_config": { "check_path": "/user" } }), None).unwrap();
        assert_eq!(connection.name, "Service");
        let kept = f
            .connections
            .save(&json!({ "name": null }), Some(&connection.id))
            .unwrap();
        assert_eq!(kept.name, "Service");
        for input in [json!(null), json!([]), json!("text")] {
            assert_validation(f.connections.save(&input, None), "Expected an object");
        }
    }

    #[test]
    fn save_normalizes_and_validates_base_url() {
        let f = setup();
        let mut input = connection_input("Service");
        input["base_url"] = json!("  http://service/path?q=1  ");
        let connection = f.connections.save(&input, None).unwrap();
        assert_eq!(connection.base_url, "http://service");

        assert_validation(
            f.connections.save(&json!({ "name": "S", "auth_strategy": "basic", "auth_config": { "check_path": "/user" } }), None),
            "base_url is required",
        );
        for (url, message) in [
            ("not a url", "Invalid service URL"),
            (
                "ftp://service",
                "Use an HTTP(S) service URL without credentials",
            ),
            (
                "http://user:pass@service",
                "Use an HTTP(S) service URL without credentials",
            ),
        ] {
            let mut bad = connection_input("Service");
            bad["base_url"] = json!(url);
            assert_validation(f.connections.save(&bad, None), message);
        }
        // Absent or null base_url keeps the stored one on update.
        let kept = f
            .connections
            .save(&json!({ "base_url": null }), Some(&connection.id))
            .unwrap();
        assert_eq!(kept.base_url, "http://service");
        let kept = f
            .connections
            .save(&json!({}), Some(&connection.id))
            .unwrap();
        assert_eq!(kept.base_url, "http://service");
    }

    #[test]
    fn save_validates_organization() {
        let f = setup();
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        assert_validation(
            f.connections.save(&json!({ "name": "S", "base_url": "http://service", "organization_id": "missing", "auth_strategy": "basic", "auth_config": { "check_path": "/user" } }), None),
            "Organization not found",
        );
        let mut input = connection_input("Service");
        input["organization_id"] = json!("org");
        let connection = f.connections.save(&input, None).unwrap();
        assert_eq!(connection.organization_id.as_deref(), Some("org"));
        // Absent keeps, explicit null clears.
        let kept = f
            .connections
            .save(&json!({}), Some(&connection.id))
            .unwrap();
        assert_eq!(kept.organization_id.as_deref(), Some("org"));
        let cleared = f
            .connections
            .save(&json!({ "organization_id": null }), Some(&connection.id))
            .unwrap();
        assert_eq!(cleared.organization_id, None);
    }

    #[test]
    fn save_validates_credential_mode_and_null_falls_back_to_old() {
        let f = setup();
        for mode in [json!("bad"), json!(5), json!(true)] {
            let mut input = connection_input("Service");
            input["credential_mode"] = mode;
            assert_validation(f.connections.save(&input, None), "Invalid account mode");
        }
        // An own connection stays own when credential_mode is null (?? semantics).
        let mut input = connection_input("Service");
        input["credential_mode"] = json!("own");
        input["own_credential"] = json!({ "username": "bob" });
        let connection = f.connections.save(&input, None).unwrap();
        let kept = f
            .connections
            .save(&json!({ "credential_mode": null }), Some(&connection.id))
            .unwrap();
        assert_eq!(kept.credential_mode, CredentialMode::Own);
        assert_eq!(kept.credential_id, connection.credential_id);
    }

    #[test]
    fn save_validates_code_host() {
        let f = setup();
        for host in [json!("bitbucket"), json!(5), json!("")] {
            let mut input = connection_input("Service");
            input["code_host"] = host;
            assert_validation(f.connections.save(&input, None), "Unsupported code host");
        }
        for host in ["gitlab", "github"] {
            let mut input = connection_input("Service");
            input["code_host"] = json!(host);
            let connection = f.connections.save(&input, None).unwrap();
            assert_eq!(connection.code_host.as_deref(), Some(host));
            // Absent keeps, explicit null clears.
            let kept = f
                .connections
                .save(&json!({}), Some(&connection.id))
                .unwrap();
            assert_eq!(kept.code_host.as_deref(), Some(host));
            let cleared = f
                .connections
                .save(&json!({ "code_host": null }), Some(&connection.id))
                .unwrap();
            assert_eq!(cleared.code_host, None);
        }
    }

    #[test]
    fn save_validates_auth_strategy_and_null_falls_back_to_old() {
        let f = setup();
        for strategy in [json!("bad"), json!(5)] {
            let mut input = connection_input("Service");
            input["auth_strategy"] = strategy;
            assert_validation(f.connections.save(&input, None), "Invalid login strategy");
        }
        let connection = f
            .connections
            .save(&connection_input("Service"), None)
            .unwrap();
        let kept = f
            .connections
            .save(&json!({ "auth_strategy": null }), Some(&connection.id))
            .unwrap();
        assert_eq!(kept.auth_strategy, AuthStrategy::Basic);
    }

    #[test]
    fn save_validates_auth_config_and_reuses_old_when_absent_or_null() {
        let f = setup();
        let mut input = connection_input("Service");
        input["auth_config"] = json!({ "check_path": "/user", "unknown": 1 });
        assert_validation(
            f.connections.save(&input, None),
            "Unknown auth setting: unknown",
        );
        // A new connection without auth_config fails on the required check_path.
        assert_validation(
            f.connections.save(
                &json!({ "name": "S", "base_url": "http://service", "auth_strategy": "basic" }),
                None,
            ),
            "relative path is required",
        );
        let connection = f
            .connections
            .save(&connection_input("Service"), None)
            .unwrap();
        for input in [json!({}), json!({ "auth_config": null })] {
            let kept = f.connections.save(&input, Some(&connection.id)).unwrap();
            assert_eq!(kept.auth_config.check_path, "/user");
        }
    }

    #[test]
    fn credential_mode_requires_a_public_account_of_the_same_organization() {
        let f = setup();
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        f.organizations
            .save(&json!({ "name": "Other" }), Some("org2"))
            .unwrap();
        seed_credential(&f, "cred-org", Some("org"));
        seed_credential(&f, "cred-org2", Some("org2"));
        seed_credential(&f, "cred-free", None);
        seed_credential(&f, "own-cred", None);
        // Reuse the seeded own account through a direct write to keep it hidden.
        f.repo
            .save_connection(SaveConnectionWrite {
                id: "own-conn".into(),
                name: "Own".into(),
                base_url: "http://service".into(),
                organization_id: None,
                code_host: None,
                credential_mode: CredentialMode::Own,
                credential_id: Some("own-cred".into()),
                auth_strategy: AuthStrategy::Basic,
                auth_config: serde_json::from_value(json!({ "check_path": "/user" })).unwrap(),
                own_credential: None,
                remove_own_credential_id: None,
            })
            .unwrap();

        let mut input = connection_input("Service");
        input["organization_id"] = json!("org");
        input["credential_mode"] = json!("credential");
        input["credential_id"] = json!("cred-org");
        let connection = f.connections.save(&input, None).unwrap();
        assert_eq!(connection.credential_id.as_deref(), Some("cred-org"));

        for cid in [
            json!("cred-org2"),
            json!("cred-free"),
            json!("own-cred"),
            json!("missing"),
            json!(null),
            json!(5),
        ] {
            let mut bad = input.clone();
            bad["credential_id"] = cid;
            assert_validation(
                f.connections.save(&bad, None),
                "Choose an account from this organization",
            );
        }
        // A connection without an organization may use a free account only.
        let mut free_input = connection_input("Free");
        free_input["credential_mode"] = json!("credential");
        free_input["credential_id"] = json!("cred-free");
        let free = f.connections.save(&free_input, None).unwrap();
        assert_eq!(free.credential_id.as_deref(), Some("cred-free"));
        let mut bad_free = free_input.clone();
        bad_free["credential_id"] = json!("cred-org");
        assert_validation(
            f.connections.save(&bad_free, None),
            "Choose an account from this organization",
        );
    }

    #[test]
    fn inherit_mode_forces_null_credential() {
        let f = setup();
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        seed_credential(&f, "cred", Some("org"));
        let mut input = connection_input("Service");
        input["organization_id"] = json!("org");
        input["credential_id"] = json!("cred");
        let connection = f.connections.save(&input, None).unwrap();
        assert_eq!(connection.credential_mode, CredentialMode::Inherit);
        assert_eq!(connection.credential_id, None);
    }

    #[test]
    fn effective_credential_resolves_all_modes() {
        let f = setup();
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        f.organizations
            .save(&json!({ "name": "Empty" }), Some("org-empty"))
            .unwrap();
        seed_credential(&f, "shared", Some("org"));
        f.organizations
            .save(&json!({ "credential_id": "shared" }), Some("org"))
            .unwrap();

        let mut inherit_input = connection_input("Inherit");
        inherit_input["organization_id"] = json!("org");
        let inherit = f.connections.save(&inherit_input, None).unwrap();
        assert_eq!(
            f.connections
                .effective_credential(&inherit)
                .unwrap()
                .unwrap()
                .id,
            "shared"
        );

        let mut explicit_input = connection_input("Explicit");
        explicit_input["organization_id"] = json!("org");
        explicit_input["credential_mode"] = json!("credential");
        explicit_input["credential_id"] = json!("shared");
        let explicit = f.connections.save(&explicit_input, None).unwrap();
        assert_eq!(
            f.connections
                .effective_credential(&explicit)
                .unwrap()
                .unwrap()
                .id,
            "shared"
        );

        let mut own_input = connection_input("Own");
        own_input["credential_mode"] = json!("own");
        own_input["own_credential"] = json!({ "username": "bob" });
        let own = f.connections.save(&own_input, None).unwrap();
        let own_credential = f.connections.effective_credential(&own).unwrap().unwrap();
        assert_eq!(own_credential.id, own.credential_id.clone().unwrap());
        assert_eq!(own_credential.username, "bob");

        // Inherit without an organization or without an org default: none.
        let standalone = f
            .connections
            .save(&connection_input("Standalone"), None)
            .unwrap();
        assert!(f
            .connections
            .effective_credential(&standalone)
            .unwrap()
            .is_none());
        let mut empty_input = connection_input("Empty");
        empty_input["organization_id"] = json!("org-empty");
        let empty = f.connections.save(&empty_input, None).unwrap();
        assert!(f
            .connections
            .effective_credential(&empty)
            .unwrap()
            .is_none());

        // Dangling references resolve to none instead of failing.
        let mut dangling = standalone.clone();
        dangling.credential_mode = CredentialMode::Credential;
        dangling.credential_id = Some("ghost".into());
        assert!(f
            .connections
            .effective_credential(&dangling)
            .unwrap()
            .is_none());
        let mut ghost_org = standalone.clone();
        ghost_org.organization_id = Some("ghost".into());
        assert!(f
            .connections
            .effective_credential(&ghost_org)
            .unwrap()
            .is_none());
    }

    #[test]
    fn own_mode_creates_a_private_account() {
        let f = setup();
        let mut input = connection_input("Service");
        input["credential_mode"] = json!("own");
        input["own_credential"] = json!({ "username": "bob" });
        let connection = f.connections.save(&input, None).unwrap();
        assert_eq!(connection.credential_mode, CredentialMode::Own);
        let own_id = connection.credential_id.clone().expect("own account id");
        let own = f.credentials.get(&own_id).unwrap().unwrap();
        assert_eq!(own.name, "Service account");
        assert_eq!(own.username, "bob");
        assert_eq!(own.organization_id, None);
        assert!(!own.has_secret);
        assert_eq!(own.status, CredentialStatus::NeedsUpdate);
        assert_eq!(own.revision, 1);
        // Hidden from the public list, but the password endpoint works.
        assert!(f.credentials.list().unwrap().iter().all(|c| c.id != own_id));
        f.credentials.set_password(&own_id, "pw").unwrap();
        assert!(f.credentials.get(&own_id).unwrap().unwrap().has_secret);
    }

    #[test]
    fn own_mode_requires_username_and_rejects_invalid_own_credential() {
        let f = setup();
        let mut input = connection_input("Service");
        input["credential_mode"] = json!("own");
        for own in [
            json!(null),
            json!({}),
            json!({ "username": null }),
            json!({ "username": "   " }),
        ] {
            let mut bad = input.clone();
            bad["own_credential"] = own;
            assert_validation(f.connections.save(&bad, None), "username is required");
        }
        // Absent own_credential on create also lacks a username.
        assert_validation(f.connections.save(&input, None), "username is required");
        for own in [json!("text"), json!([]), json!(5)] {
            let mut bad = input.clone();
            bad["own_credential"] = own;
            assert_validation(f.connections.save(&bad, None), "Expected an object");
        }
        for key in ["password", "secret", "secret_blob"] {
            let mut bad = input.clone();
            bad["own_credential"] = json!({ "username": "bob", key: "x" });
            assert_validation(f.connections.save(&bad, None), "Use the password endpoint");
        }
    }

    #[test]
    fn own_mode_update_keeps_id_and_bumps_revision_on_username_change() {
        let f = setup();
        let mut input = connection_input("Service");
        input["credential_mode"] = json!("own");
        input["own_credential"] = json!({ "username": "bob" });
        let connection = f.connections.save(&input, None).unwrap();
        let own_id = connection.credential_id.clone().unwrap();
        f.credentials.set_password(&own_id, "pw").unwrap();
        mark_checked(&f.repo, &connection.id);
        seed_session(&f.repo, &connection.id, &own_id);

        // Username change: same account id, revision bump, needs_update, reset.
        let rename = json!({ "own_credential": { "username": "bob2" } });
        let updated = f.connections.save(&rename, Some(&connection.id)).unwrap();
        assert_eq!(updated.credential_id, connection.credential_id);
        let own = f.credentials.get(&own_id).unwrap().unwrap();
        assert_eq!(own.username, "bob2");
        assert_eq!(own.revision, 3);
        assert_eq!(own.status, CredentialStatus::NeedsUpdate);
        assert_eq!(last_check(&f.db, &connection.id), unchecked());
        assert!(f.repo.load_session(&connection.id).unwrap().is_none());

        // Same username keeps the revision; every save still resets the check.
        mark_checked(&f.repo, &connection.id);
        f.connections.save(&rename, Some(&connection.id)).unwrap();
        assert_eq!(f.credentials.get(&own_id).unwrap().unwrap().revision, 3);
        assert_eq!(last_check(&f.db, &connection.id), unchecked());

        // Absent own_credential keeps the username and renames the account
        // after the connection name.
        let renamed = f
            .connections
            .save(&json!({ "name": "Renamed" }), Some(&connection.id))
            .unwrap();
        let own = f.credentials.get(&own_id).unwrap().unwrap();
        assert_eq!(own.username, "bob2");
        assert_eq!(own.name, "Renamed account");
        assert_eq!(renamed.name, "Renamed");
    }

    #[test]
    fn own_mode_null_own_credential_falls_back_to_the_existing_account() {
        let f = setup();
        let mut input = connection_input("Service");
        input["credential_mode"] = json!("own");
        input["own_credential"] = json!({ "username": "bob" });
        let connection = f.connections.save(&input, None).unwrap();
        let kept = f
            .connections
            .save(&json!({ "own_credential": null }), Some(&connection.id))
            .unwrap();
        assert_eq!(kept.credential_id, connection.credential_id);
        assert_eq!(
            f.credentials
                .get(&connection.credential_id.unwrap())
                .unwrap()
                .unwrap()
                .username,
            "bob"
        );
    }

    #[test]
    fn switching_from_own_deletes_the_previous_account() {
        let f = setup();
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        seed_credential(&f, "shared", Some("org"));
        let mut input = connection_input("Service");
        input["organization_id"] = json!("org");
        input["credential_mode"] = json!("own");
        input["own_credential"] = json!({ "username": "bob" });
        let connection = f.connections.save(&input, None).unwrap();
        let own_id = connection.credential_id.clone().unwrap();

        // own -> credential: the private account is deleted.
        let explicit = json!({ "credential_mode": "credential", "credential_id": "shared" });
        let updated = f.connections.save(&explicit, Some(&connection.id)).unwrap();
        assert_eq!(updated.credential_mode, CredentialMode::Credential);
        assert_eq!(updated.credential_id.as_deref(), Some("shared"));
        assert!(f.credentials.get(&own_id).unwrap().is_none());

        // Back to own creates a fresh account; then own -> inherit deletes it.
        let own_again =
            json!({ "credential_mode": "own", "own_credential": { "username": "carol" } });
        let updated = f
            .connections
            .save(&own_again, Some(&connection.id))
            .unwrap();
        let new_own_id = updated.credential_id.clone().unwrap();
        assert_ne!(new_own_id, own_id);
        assert!(f.credentials.get("shared").unwrap().is_some());
        let updated = f
            .connections
            .save(
                &json!({ "credential_mode": "inherit" }),
                Some(&connection.id),
            )
            .unwrap();
        assert_eq!(updated.credential_mode, CredentialMode::Inherit);
        assert_eq!(updated.credential_id, None);
        assert!(f.credentials.get(&new_own_id).unwrap().is_none());
    }

    #[test]
    fn switching_to_own_ignores_input_credential_id_and_creates_fresh_account() {
        let f = setup();
        seed_credential(&f, "shared", None);
        let mut input = connection_input("Service");
        input["credential_mode"] = json!("credential");
        input["credential_id"] = json!("shared");
        let connection = f.connections.save(&input, None).unwrap();
        let own = json!({
            "credential_mode": "own",
            "credential_id": "shared",
            "own_credential": { "username": "bob" }
        });
        let updated = f.connections.save(&own, Some(&connection.id)).unwrap();
        assert_eq!(updated.credential_mode, CredentialMode::Own);
        let own_id = updated.credential_id.unwrap();
        assert_ne!(own_id, "shared");
        assert!(f.credentials.get("shared").unwrap().is_some());
        assert_eq!(f.credentials.get(&own_id).unwrap().unwrap().username, "bob");
    }

    #[test]
    fn save_resets_the_session_and_check_of_the_connection() {
        let f = setup();
        seed_credential(&f, "cred", None);
        let connection = f
            .connections
            .save(&connection_input("Service"), None)
            .unwrap();
        mark_checked(&f.repo, &connection.id);
        seed_session(&f.repo, &connection.id, "cred");
        f.connections
            .save(&json!({ "name": "Renamed" }), Some(&connection.id))
            .unwrap();
        assert_eq!(last_check(&f.db, &connection.id), unchecked());
        assert!(f.repo.load_session(&connection.id).unwrap().is_none());
    }

    #[test]
    fn save_update_keeps_every_field_when_absent() {
        let f = setup();
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        seed_credential(&f, "shared", Some("org"));
        let input = json!({
            "name": "Service",
            "base_url": "http://service",
            "organization_id": "org",
            "code_host": "gitlab",
            "credential_mode": "credential",
            "credential_id": "shared",
            "auth_strategy": "token",
            "auth_config": { "check_path": "/user", "token_header": "Authorization", "token_prefix": "Bearer " }
        });
        let connection = f.connections.save(&input, None).unwrap();
        let kept = f
            .connections
            .save(&json!({}), Some(&connection.id))
            .unwrap();
        assert_eq!(kept.name, connection.name);
        assert_eq!(kept.base_url, connection.base_url);
        assert_eq!(kept.organization_id, connection.organization_id);
        assert_eq!(kept.code_host, connection.code_host);
        assert_eq!(kept.credential_mode, connection.credential_mode);
        assert_eq!(kept.credential_id, connection.credential_id);
        assert_eq!(kept.auth_strategy, connection.auth_strategy);
        assert_eq!(kept.auth_config, connection.auth_config);
        assert_eq!(kept.created_at, connection.created_at);
    }

    #[test]
    fn delete_missing_connection_is_not_found() {
        let f = setup();
        assert_not_found(f.connections.delete("missing"));
    }

    #[test]
    fn delete_refuses_a_connection_used_by_projects() {
        let f = setup_with_checker(Arc::new(UsedConnections(vec!["conn"])));
        let mut input = connection_input("Service");
        input["credential_mode"] = json!("own");
        input["own_credential"] = json!({ "username": "bob" });
        let connection = f.connections.save(&input, Some("conn")).unwrap();
        let error = f.connections.delete("conn").unwrap_err();
        assert_eq!(error.code(), "in_use");
        assert_eq!(error.status(), 409);
        assert_eq!(error.to_string(), "Connection is used by a source");
        assert!(f.connections.get("conn").unwrap().is_some());
        assert!(f
            .credentials
            .get(&connection.credential_id.unwrap())
            .unwrap()
            .is_some());
    }

    #[test]
    fn delete_propagates_usage_checker_errors() {
        let f = setup_with_checker(Arc::new(FailingChecker));
        f.connections
            .save(&connection_input("Service"), Some("conn"))
            .unwrap();
        let error = f.connections.delete("conn").unwrap_err();
        assert_eq!(error.code(), "internal");
        assert_eq!(error.to_string(), "usage check failed");
        assert!(f.connections.get("conn").unwrap().is_some());
    }

    #[test]
    fn delete_removes_the_connection_and_its_own_account_only() {
        let f = setup();
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        seed_credential(&f, "shared", Some("org"));
        f.organizations
            .save(&json!({ "credential_id": "shared" }), Some("org"))
            .unwrap();

        let mut own_input = connection_input("Own");
        own_input["credential_mode"] = json!("own");
        own_input["own_credential"] = json!({ "username": "bob" });
        let own = f.connections.save(&own_input, None).unwrap();
        let own_id = own.credential_id.clone().unwrap();
        seed_session(&f.repo, &own.id, &own_id);

        let mut explicit_input = connection_input("Explicit");
        explicit_input["organization_id"] = json!("org");
        explicit_input["credential_mode"] = json!("credential");
        explicit_input["credential_id"] = json!("shared");
        let explicit = f.connections.save(&explicit_input, None).unwrap();

        let mut inherit_input = connection_input("Inherit");
        inherit_input["organization_id"] = json!("org");
        let inherit = f.connections.save(&inherit_input, None).unwrap();

        f.connections.delete(&own.id).unwrap();
        assert!(f.connections.get(&own.id).unwrap().is_none());
        assert!(f.credentials.get(&own_id).unwrap().is_none());
        assert!(f.repo.load_session(&own.id).unwrap().is_none());

        f.connections.delete(&explicit.id).unwrap();
        assert!(f.credentials.get("shared").unwrap().is_some());
        f.connections.delete(&inherit.id).unwrap();
        assert_eq!(
            f.organizations
                .get("org")
                .unwrap()
                .unwrap()
                .credential_id
                .as_deref(),
            Some("shared")
        );
        assert!(f.connections.list().unwrap().is_empty());
    }

    #[test]
    fn list_orders_by_name() {
        let f = setup();
        f.connections.save(&connection_input("Zeta"), None).unwrap();
        f.connections
            .save(&connection_input("Alpha"), None)
            .unwrap();
        let names: Vec<String> = f
            .connections
            .list()
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, vec!["Alpha", "Zeta"]);
    }
}
