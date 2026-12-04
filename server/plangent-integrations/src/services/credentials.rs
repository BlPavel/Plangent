//! CRUD of integration credentials (shared accounts).
//!
//! Ported one-to-one from `saveCredential`, `getCredential`, `listCredentials`,
//! `setPassword` and `deleteCredential` in `server/core/integrations/index.ts`.
//! Secrets never enter public models: they are encrypted through the
//! `SecretVault` strictly outside repository calls and database transactions,
//! and stored as opaque blobs by the repository.

use std::sync::Arc;

use plangent_platform::secrets::SecretVault;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::models::{CredentialMode, IntegrationCredential, IntegrationError, IntegrationsResult};
use crate::repositories::IntegrationsRepository;
use crate::services::organizations::resolve_organization_id;
use crate::services::validation::{
    defined_field, nullish_field, object, required, text, validation,
};

/// Credentials CRUD on top of the storage and secret-vault contracts.
pub struct CredentialsService {
    repo: Arc<dyn IntegrationsRepository>,
    vault: Arc<dyn SecretVault>,
}

impl CredentialsService {
    /// Wraps the shared repository and the active secret vault.
    pub fn new(repo: Arc<dyn IntegrationsRepository>, vault: Arc<dyn SecretVault>) -> Self {
        Self { repo, vault }
    }

    /// All credentials except the `own` accounts of concrete connections.
    pub fn list(&self) -> IntegrationsResult<Vec<IntegrationCredential>> {
        self.repo.list_public_credentials()
    }

    /// One public credential (with the `hasSecret` flag), when it exists.
    pub fn get(&self, id: &str) -> IntegrationsResult<Option<IntegrationCredential>> {
        Ok(self
            .repo
            .get_credential_record(id)?
            .map(|record| record.credential))
    }

    /// Creates or updates a credential.
    ///
    /// Secret fields are rejected, the organization cannot be changed after
    /// creation, and a username change bumps the revision and invalidates
    /// dependent sessions and check statuses (handled by the repository).
    pub fn save(
        &self,
        input: &Value,
        id: Option<&str>,
    ) -> IntegrationsResult<IntegrationCredential> {
        let data = object(input)?;
        let id = id
            .map(String::from)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let old = self.repo.get_credential_record(&id)?;
        reject_secret_fields(data)?;
        let org_value = defined_field(
            data,
            "organization_id",
            old.as_ref()
                .and_then(|r| r.credential.organization_id.clone())
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        let organization_id = resolve_organization_id(self.repo.as_ref(), &org_value)?;
        if let Some(old) = &old {
            if organization_id != old.credential.organization_id {
                return Err(validation("Account organization cannot be changed"));
            }
        }
        let name = text(
            &nullish_field(
                data,
                "name",
                old.as_ref()
                    .map(|r| json!(r.credential.name))
                    .unwrap_or(Value::Null),
            ),
            "name",
        )?;
        let username = text(
            &nullish_field(
                data,
                "username",
                old.as_ref()
                    .map(|r| json!(r.credential.username))
                    .unwrap_or(Value::Null),
            ),
            "username",
        )?;
        let username_changed = old
            .as_ref()
            .is_some_and(|r| r.credential.username != username);
        self.repo.save_credential(
            &id,
            organization_id.as_deref(),
            &name,
            &username,
            username_changed,
        )
    }

    /// Replaces the secret through the active vault.
    pub fn set_password(
        &self,
        id: &str,
        password: &str,
    ) -> IntegrationsResult<IntegrationCredential> {
        self.set_password_with(id, password, self.vault.as_ref())
    }

    /// Replaces the secret through an explicitly given vault (the synchronous
    /// N-API path passes a vault bound to the calling JS thread).
    ///
    /// `vault.encrypt` runs strictly outside repository calls and database
    /// transactions, so a vault callback may itself touch the database.
    pub fn set_password_with(
        &self,
        id: &str,
        password: &str,
        vault: &dyn SecretVault,
    ) -> IntegrationsResult<IntegrationCredential> {
        required(self.repo.get_credential_record(id)?)?;
        // Node checks only `password.length`: whitespace passwords are valid.
        if password.is_empty() {
            return Err(validation("Password is required"));
        }
        let blob = vault.encrypt(password)?;
        self.repo.set_credential_secret(id, &blob)
    }

    /// Deletes a credential unless it is the `own` account of a connection.
    pub fn delete(&self, id: &str) -> IntegrationsResult<()> {
        required(self.repo.get_credential_record(id)?)?;
        let owns_connection = self.repo.list_connections()?.iter().any(|connection| {
            connection.credential_mode == CredentialMode::Own
                && connection.credential_id.as_deref() == Some(id)
        });
        if owns_connection {
            return Err(IntegrationError::InUse {
                message: "Delete the owning connection first".into(),
            });
        }
        self.repo.delete_credential(id)
    }
}

/// Rejects secret fields in ordinary input (`password`, `secret`,
/// `secret_blob`), exactly like the Node domain: the key presence alone is
/// rejected, regardless of its value.
pub(crate) fn reject_secret_fields(data: &Map<String, Value>) -> IntegrationsResult<()> {
    if ["password", "secret", "secret_blob"]
        .into_iter()
        .any(|key| data.contains_key(key))
    {
        return Err(validation("Use the password endpoint"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AuthConfig, AuthStrategy, ConnectionCheckStatus, CredentialStatus};
    use crate::repositories::sqlite::{init_sqlite_schema, SqliteIntegrationsRepository};
    use crate::repositories::SaveConnectionWrite;
    use crate::services::organizations::OrganizationsService;
    use plangent_platform::db::sqlite::SqliteDatabase;
    use plangent_platform::secrets::{InMemoryVault, SecretResult, SecretVaultError, VaultKind};
    use serde_json::json;

    struct Fixture {
        db: SqliteDatabase,
        repo: Arc<SqliteIntegrationsRepository>,
        vault: Arc<dyn SecretVault>,
        credentials: CredentialsService,
        organizations: OrganizationsService,
    }

    fn setup() -> Fixture {
        setup_with_vault(Arc::new(InMemoryVault::new()))
    }

    fn setup_with_vault(vault: Arc<dyn SecretVault>) -> Fixture {
        let db = SqliteDatabase::open_in_memory().unwrap();
        init_sqlite_schema(&db).unwrap();
        let repo = Arc::new(SqliteIntegrationsRepository::new(db.clone()));
        let credentials = CredentialsService::new(repo.clone(), vault.clone());
        let organizations = OrganizationsService::new(repo.clone());
        Fixture {
            db,
            repo,
            vault,
            credentials,
            organizations,
        }
    }

    fn basic_config() -> AuthConfig {
        serde_json::from_value(json!({ "check_path": "/user" })).unwrap()
    }

    fn connection_write(
        id: &str,
        organization_id: Option<&str>,
        mode: CredentialMode,
        credential_id: Option<&str>,
    ) -> SaveConnectionWrite {
        SaveConnectionWrite {
            id: id.into(),
            name: id.into(),
            base_url: "http://service".into(),
            organization_id: organization_id.map(String::from),
            code_host: None,
            credential_mode: mode,
            credential_id: credential_id.map(String::from),
            auth_strategy: AuthStrategy::Basic,
            auth_config: basic_config(),
            own_credential: None,
            remove_own_credential_id: None,
        }
    }

    fn seed_credential(
        repo: &SqliteIntegrationsRepository,
        id: &str,
        organization_id: Option<&str>,
    ) {
        repo.save_credential(id, organization_id, id, "alice", false)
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

    /// A vault that is permanently unavailable (like Electron safeStorage
    /// before app.ready or with a plaintext backend).
    struct UnavailableVault;

    impl SecretVault for UnavailableVault {
        fn kind(&self) -> VaultKind {
            VaultKind::SafeStorage
        }
        fn is_available(&self) -> bool {
            false
        }
        fn encrypt(&self, _plain: &str) -> SecretResult<Vec<u8>> {
            Err(SecretVaultError)
        }
        fn decrypt(&self, _blob: &[u8]) -> SecretResult<String> {
            Err(SecretVaultError)
        }
    }

    /// A vault whose `encrypt` reads the database from another thread with a
    /// bounded wait. If the service ever encrypts while holding the database
    /// lock, the probe cannot finish and `encrypt` fails fast instead of
    /// deadlocking the test.
    struct LockProbeVault {
        inner: InMemoryVault,
        repo: Arc<dyn IntegrationsRepository>,
    }

    impl SecretVault for LockProbeVault {
        fn kind(&self) -> VaultKind {
            self.inner.kind()
        }
        fn is_available(&self) -> bool {
            true
        }
        fn encrypt(&self, plain: &str) -> SecretResult<Vec<u8>> {
            let repo = self.repo.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let probe = repo
                    .list_organizations()
                    .map(|_| ())
                    .map_err(|e| e.to_string());
                let _ = tx.send(probe);
            });
            match rx.recv_timeout(std::time::Duration::from_secs(5)) {
                Ok(Ok(())) => self.inner.encrypt(plain),
                _ => Err(SecretVaultError),
            }
        }
        fn decrypt(&self, blob: &[u8]) -> SecretResult<String> {
            self.inner.decrypt(blob)
        }
    }

    /// Organization `org` defaults to `shared`; connections cover every
    /// dependency mode plus an unrelated organization and a private account.
    fn seed_matrix(f: &Fixture) {
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        f.organizations
            .save(&json!({ "name": "Other" }), Some("org2"))
            .unwrap();
        seed_credential(&f.repo, "shared", Some("org"));
        seed_credential(&f.repo, "other-cred", Some("org2"));
        seed_credential(&f.repo, "own-cred", None);
        f.organizations
            .save(&json!({ "credential_id": "shared" }), Some("org"))
            .unwrap();
        f.organizations
            .save(&json!({ "credential_id": "other-cred" }), Some("org2"))
            .unwrap();
        for (id, org, mode, cid) in [
            ("inherit", Some("org"), CredentialMode::Inherit, None),
            (
                "explicit",
                Some("org"),
                CredentialMode::Credential,
                Some("shared"),
            ),
            ("own", None, CredentialMode::Own, Some("own-cred")),
            ("other-inherit", Some("org2"), CredentialMode::Inherit, None),
        ] {
            f.repo
                .save_connection(connection_write(id, org, mode, cid))
                .unwrap();
        }
        for (id, cred) in [
            ("inherit", "shared"),
            ("explicit", "shared"),
            ("own", "own-cred"),
            ("other-inherit", "other-cred"),
        ] {
            mark_checked(&f.repo, id);
            seed_session(&f.repo, id, cred);
        }
    }

    fn assert_dependents_reset(f: &Fixture) {
        for id in ["inherit", "explicit"] {
            assert_eq!(last_check(&f.db, id), unchecked(), "{id} must be reset");
            assert!(
                f.repo.load_session(id).unwrap().is_none(),
                "{id} session must be cleared"
            );
        }
        for id in ["own", "other-inherit"] {
            assert_eq!(last_check(&f.db, id).0, "ok", "{id} must keep its check");
            assert!(
                f.repo.load_session(id).unwrap().is_some(),
                "{id} session must survive"
            );
        }
    }

    fn assert_dependents_intact(f: &Fixture) {
        for id in ["inherit", "explicit", "own", "other-inherit"] {
            assert_eq!(last_check(&f.db, id).0, "ok", "{id} must keep its check");
            assert!(
                f.repo.load_session(id).unwrap().is_some(),
                "{id} session must survive"
            );
        }
    }

    #[test]
    fn list_excludes_own_accounts_and_orders_by_name() {
        let f = setup();
        seed_credential(&f.repo, "zeta", None);
        seed_credential(&f.repo, "alpha", None);
        seed_credential(&f.repo, "own-cred", None);
        f.repo
            .save_connection(connection_write(
                "own",
                None,
                CredentialMode::Own,
                Some("own-cred"),
            ))
            .unwrap();
        let names: Vec<String> = f
            .credentials
            .list()
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(names, vec!["alpha", "zeta"]);
        // The own account is still reachable directly by id.
        assert!(f.credentials.get("own-cred").unwrap().is_some());
    }

    #[test]
    fn get_returns_public_model_without_secret_fields() {
        let f = setup();
        seed_credential(&f.repo, "cred", None);
        f.credentials.set_password("cred", "top-secret").unwrap();
        let credential = f.credentials.get("cred").unwrap().unwrap();
        assert!(credential.has_secret);
        assert_eq!(credential.status, CredentialStatus::Ready);
        let value = serde_json::to_value(&credential).unwrap();
        assert_eq!(value["hasSecret"], json!(true));
        for key in ["secret_blob", "password", "secret", "has_secret"] {
            assert!(
                value.get(key).is_none(),
                "public model must not expose {key}"
            );
        }
        assert!(f.credentials.get("missing").unwrap().is_none());
    }

    #[test]
    fn save_creates_with_uuid_and_defaults() {
        let f = setup();
        let credential = f
            .credentials
            .save(&json!({ "name": "Account", "username": "alice" }), None)
            .unwrap();
        assert!(Uuid::parse_str(&credential.id).is_ok());
        assert_eq!(credential.organization_id, None);
        assert_eq!(credential.name, "Account");
        assert_eq!(credential.username, "alice");
        assert!(!credential.has_secret);
        assert_eq!(credential.status, CredentialStatus::NeedsUpdate);
        assert_eq!(credential.revision, 1);
    }

    #[test]
    fn save_rejects_secret_fields_even_when_null() {
        let f = setup();
        seed_credential(&f.repo, "cred", None);
        for key in ["password", "secret", "secret_blob"] {
            for value in [json!("x"), json!(null)] {
                let input = json!({ "name": "Account", "username": "alice", key: value });
                assert_validation(
                    f.credentials.save(&input, None),
                    "Use the password endpoint",
                );
                assert_validation(
                    f.credentials.save(&input, Some("cred")),
                    "Use the password endpoint",
                );
            }
        }
        // Secret fields win over other validation errors (Node order).
        assert_validation(
            f.credentials.save(
                &json!({ "password": "x", "organization_id": "missing" }),
                None,
            ),
            "Use the password endpoint",
        );
    }

    #[test]
    fn save_validates_organization() {
        let f = setup();
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        for org in [json!("missing"), json!(5), json!(true)] {
            assert_validation(
                f.credentials.save(
                    &json!({ "name": "A", "username": "a", "organization_id": org }),
                    None,
                ),
                "Organization not found",
            );
        }
        let free = f
            .credentials
            .save(
                &json!({ "name": "A", "username": "a", "organization_id": null }),
                None,
            )
            .unwrap();
        assert_eq!(free.organization_id, None);
        let owned = f
            .credentials
            .save(
                &json!({ "name": "B", "username": "b", "organization_id": "org" }),
                None,
            )
            .unwrap();
        assert_eq!(owned.organization_id.as_deref(), Some("org"));
        // Absent organization_id keeps the stored one on update.
        let kept = f
            .credentials
            .save(&json!({ "name": "B2" }), Some(&owned.id))
            .unwrap();
        assert_eq!(kept.organization_id.as_deref(), Some("org"));
    }

    #[test]
    fn save_forbids_organization_change() {
        let f = setup();
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        f.organizations
            .save(&json!({ "name": "Other" }), Some("org2"))
            .unwrap();
        let credential = f
            .credentials
            .save(
                &json!({ "name": "A", "username": "a", "organization_id": "org" }),
                None,
            )
            .unwrap();
        assert_validation(
            f.credentials
                .save(&json!({ "organization_id": "org2" }), Some(&credential.id)),
            "Account organization cannot be changed",
        );
        assert_validation(
            f.credentials
                .save(&json!({ "organization_id": null }), Some(&credential.id)),
            "Account organization cannot be changed",
        );
        // The same organization (or an absent field) is fine.
        let kept = f
            .credentials
            .save(
                &json!({ "organization_id": "org", "name": "A2" }),
                Some(&credential.id),
            )
            .unwrap();
        assert_eq!(kept.organization_id.as_deref(), Some("org"));
        assert_eq!(kept.name, "A2");
        // A free credential can stay free.
        let free = f
            .credentials
            .save(&json!({ "name": "F", "username": "f" }), None)
            .unwrap();
        let free2 = f
            .credentials
            .save(&json!({ "name": "F2" }), Some(&free.id))
            .unwrap();
        assert_eq!(free2.organization_id, None);
    }

    #[test]
    fn save_requires_and_trims_name_and_username() {
        let f = setup();
        assert_validation(
            f.credentials.save(&json!({ "username": "a" }), None),
            "name is required",
        );
        assert_validation(
            f.credentials.save(&json!({ "name": "A" }), None),
            "username is required",
        );
        assert_validation(
            f.credentials
                .save(&json!({ "name": "  ", "username": "a" }), None),
            "name is required",
        );
        assert_validation(
            f.credentials
                .save(&json!({ "name": "A", "username": 5 }), None),
            "username is required",
        );
        let credential = f
            .credentials
            .save(
                &json!({ "name": "  Account ", "username": " alice " }),
                None,
            )
            .unwrap();
        assert_eq!(credential.name, "Account");
        assert_eq!(credential.username, "alice");
        // Absent or null fields fall back to the stored values on update.
        let kept = f
            .credentials
            .save(
                &json!({ "name": null, "username": null }),
                Some(&credential.id),
            )
            .unwrap();
        assert_eq!(kept.name, "Account");
        assert_eq!(kept.username, "alice");
        for input in [json!(null), json!([]), json!("text")] {
            assert_validation(f.credentials.save(&input, None), "Expected an object");
        }
    }

    #[test]
    fn username_change_bumps_revision_and_invalidates_dependents() {
        let f = setup();
        seed_matrix(&f);
        f.credentials.set_password("shared", "pw").unwrap();
        let before = f.credentials.get("shared").unwrap().unwrap();
        assert_eq!(before.revision, 2);
        assert_eq!(before.status, CredentialStatus::Ready);

        let changed = f
            .credentials
            .save(&json!({ "username": "bob" }), Some("shared"))
            .unwrap();
        assert_eq!(changed.username, "bob");
        assert_eq!(changed.revision, 3);
        assert_eq!(changed.status, CredentialStatus::NeedsUpdate);
        assert!(
            changed.has_secret,
            "the stored secret survives a username change"
        );
        assert_dependents_reset(&f);
    }

    #[test]
    fn username_unchanged_keeps_revision_status_sessions_and_checks() {
        let f = setup();
        seed_matrix(&f);
        f.credentials.set_password("shared", "pw").unwrap();
        // set_password invalidated the dependents; restore their checks and
        // sessions so the unchanged saves below must preserve them.
        for (id, cred) in [
            ("inherit", "shared"),
            ("explicit", "shared"),
            ("own", "own-cred"),
            ("other-inherit", "other-cred"),
        ] {
            mark_checked(&f.repo, id);
            seed_session(&f.repo, id, cred);
        }
        // Same username, absent username and a name-only change.
        f.credentials
            .save(&json!({ "username": "alice" }), Some("shared"))
            .unwrap();
        f.credentials.save(&json!({}), Some("shared")).unwrap();
        let renamed = f
            .credentials
            .save(&json!({ "name": "Renamed" }), Some("shared"))
            .unwrap();
        assert_eq!(renamed.revision, 2);
        assert_eq!(renamed.status, CredentialStatus::Ready);
        assert_eq!(renamed.name, "Renamed");
        assert_dependents_intact(&f);
    }

    #[test]
    fn set_password_missing_credential_is_not_found() {
        let f = setup();
        let error = f.credentials.set_password("missing", "pw").unwrap_err();
        assert_eq!(error.code(), "not_found");
        assert_eq!(error.status(), 404);
        assert_eq!(error.to_string(), "Not found");
    }

    #[test]
    fn set_password_requires_non_empty_password_but_does_not_trim() {
        let f = setup();
        seed_credential(&f.repo, "cred", None);
        assert_validation(
            f.credentials.set_password("cred", ""),
            "Password is required",
        );
        // Node checks only `password.length`: a whitespace password is valid.
        let credential = f.credentials.set_password("cred", " ").unwrap();
        assert!(credential.has_secret);
        let record = f.repo.get_credential_record("cred").unwrap().unwrap();
        assert_eq!(f.vault.decrypt(&record.secret_blob.unwrap()).unwrap(), " ");
    }

    #[test]
    fn set_password_stores_encrypted_secret_and_invalidates_dependents() {
        let f = setup();
        seed_matrix(&f);
        let credential = f.credentials.set_password("shared", "top-secret").unwrap();
        assert!(credential.has_secret);
        assert_eq!(credential.status, CredentialStatus::Ready);
        assert_eq!(credential.revision, 2);
        let record = f.repo.get_credential_record("shared").unwrap().unwrap();
        let blob = record.secret_blob.expect("secret blob must be stored");
        assert_eq!(f.vault.decrypt(&blob).unwrap(), "top-secret");
        assert_dependents_reset(&f);

        // Replacing the password bumps the revision again and resets again.
        mark_checked(&f.repo, "inherit");
        seed_session(&f.repo, "inherit", "shared");
        let again = f.credentials.set_password("shared", "new-secret").unwrap();
        assert_eq!(again.revision, 3);
        assert_eq!(last_check(&f.db, "inherit"), unchecked());
        assert!(f.repo.load_session("inherit").unwrap().is_none());
        let record = f.repo.get_credential_record("shared").unwrap().unwrap();
        assert_eq!(
            f.vault.decrypt(&record.secret_blob.unwrap()).unwrap(),
            "new-secret"
        );
    }

    #[test]
    fn set_password_vault_failure_is_vault_unavailable_and_changes_nothing() {
        let f = setup_with_vault(Arc::new(UnavailableVault));
        seed_credential(&f.repo, "cred", None);
        f.repo
            .save_connection(connection_write(
                "conn",
                None,
                CredentialMode::Credential,
                Some("cred"),
            ))
            .unwrap();
        mark_checked(&f.repo, "conn");
        seed_session(&f.repo, "conn", "cred");
        let error = f.credentials.set_password("cred", "pw").unwrap_err();
        assert_eq!(error.code(), "vault_unavailable");
        assert_eq!(error.status(), 503);
        let credential = f.credentials.get("cred").unwrap().unwrap();
        assert!(!credential.has_secret);
        assert_eq!(credential.revision, 1);
        assert_eq!(credential.status, CredentialStatus::NeedsUpdate);
        assert_eq!(last_check(&f.db, "conn").0, "ok");
        assert!(f.repo.load_session("conn").unwrap().is_some());
    }

    #[test]
    fn set_password_encrypts_outside_the_database_lock() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        init_sqlite_schema(&db).unwrap();
        let repo = Arc::new(SqliteIntegrationsRepository::new(db.clone()));
        let vault = Arc::new(LockProbeVault {
            inner: InMemoryVault::new(),
            repo: repo.clone(),
        });
        let credentials = CredentialsService::new(repo.clone(), vault);
        repo.save_credential("cred", None, "Account", "alice", false)
            .unwrap();
        // Succeeds only if `encrypt` ran without holding the database mutex.
        let credential = credentials.set_password("cred", "pw").unwrap();
        assert!(credential.has_secret);
    }

    #[test]
    fn set_password_with_uses_the_given_vault() {
        let f = setup();
        seed_credential(&f.repo, "cred", None);
        let other_vault = InMemoryVault::new();
        let credential = f
            .credentials
            .set_password_with("cred", "pw", &other_vault)
            .unwrap();
        assert!(credential.has_secret);
        let record = f.repo.get_credential_record("cred").unwrap().unwrap();
        let blob = record.secret_blob.unwrap();
        assert_eq!(other_vault.decrypt(&blob).unwrap(), "pw");
        // The service's own vault cannot decrypt the foreign ciphertext.
        assert!(f.vault.decrypt(&blob).is_err());
        // An unavailable override vault fails even though the service vault works.
        let error = f
            .credentials
            .set_password_with("cred", "pw2", &UnavailableVault)
            .unwrap_err();
        assert_eq!(error.code(), "vault_unavailable");
        assert_eq!(f.credentials.get("cred").unwrap().unwrap().revision, 2);
    }

    #[test]
    fn delete_missing_credential_is_not_found() {
        let f = setup();
        let error = f.credentials.delete("missing").unwrap_err();
        assert_eq!(error.code(), "not_found");
        assert_eq!(error.to_string(), "Not found");
    }

    #[test]
    fn delete_refuses_own_account_of_a_connection() {
        let f = setup();
        seed_credential(&f.repo, "own-cred", None);
        f.repo
            .save_connection(connection_write(
                "own",
                None,
                CredentialMode::Own,
                Some("own-cred"),
            ))
            .unwrap();
        let error = f.credentials.delete("own-cred").unwrap_err();
        assert_eq!(error.code(), "in_use");
        assert_eq!(error.status(), 409);
        assert_eq!(error.to_string(), "Delete the owning connection first");
        assert!(f.credentials.get("own-cred").unwrap().is_some());
        // Without an owning connection the account can be deleted.
        f.repo.delete_connection("own", None).unwrap();
        f.credentials.delete("own-cred").unwrap();
        assert!(f.credentials.get("own-cred").unwrap().is_none());
    }

    #[test]
    fn delete_invalidates_dependents_and_clears_references() {
        let f = setup();
        seed_matrix(&f);
        f.credentials.delete("shared").unwrap();
        assert!(f.credentials.get("shared").unwrap().is_none());
        // The organization default and explicit references are cleared.
        assert_eq!(
            f.organizations.get("org").unwrap().unwrap().credential_id,
            None
        );
        assert_eq!(
            f.repo
                .get_connection("explicit")
                .unwrap()
                .unwrap()
                .credential_id,
            None
        );
        assert_dependents_reset(&f);
    }

    #[test]
    fn delete_of_unused_credential_keeps_other_state() {
        let f = setup();
        seed_matrix(&f);
        seed_credential(&f.repo, "unused", Some("org"));
        f.credentials.delete("unused").unwrap();
        assert!(f.credentials.get("unused").unwrap().is_none());
        assert_dependents_intact(&f);
        assert_eq!(
            f.organizations
                .get("org")
                .unwrap()
                .unwrap()
                .credential_id
                .as_deref(),
            Some("shared")
        );
    }
}
