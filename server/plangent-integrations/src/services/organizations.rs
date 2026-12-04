//! CRUD of integration organizations.
//!
//! Ported one-to-one from `saveOrganization`, `listOrganizations`,
//! `getOrganization` and `deleteOrganization` in
//! `server/core/integrations/index.ts`. The service works only through the
//! repository contract; the atomic save (including the reset of `inherit`
//! connections when the default account changes) lives in the repository.

use std::sync::Arc;

use serde_json::{json, Value};
use uuid::Uuid;

use crate::models::{IntegrationOrganization, IntegrationsResult};
use crate::repositories::IntegrationsRepository;
use crate::services::validation::{
    defined_field, nullish_field, object, required, text, validation,
};

/// Organizations CRUD on top of the storage contract.
pub struct OrganizationsService {
    repo: Arc<dyn IntegrationsRepository>,
}

impl OrganizationsService {
    /// Wraps the shared repository.
    pub fn new(repo: Arc<dyn IntegrationsRepository>) -> Self {
        Self { repo }
    }

    /// All organizations ordered by name.
    pub fn list(&self) -> IntegrationsResult<Vec<IntegrationOrganization>> {
        self.repo.list_organizations()
    }

    /// One organization, when it exists.
    pub fn get(&self, id: &str) -> IntegrationsResult<Option<IntegrationOrganization>> {
        self.repo.get_organization(id)
    }

    /// Creates or updates an organization.
    ///
    /// The default account must belong to this organization. Changing it
    /// resets the sessions and last-check fields of the organization's
    /// `inherit` connections (handled atomically by the repository).
    pub fn save(
        &self,
        input: &Value,
        id: Option<&str>,
    ) -> IntegrationsResult<IntegrationOrganization> {
        let data = object(input)?;
        let id = id
            .map(String::from)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let old = self.repo.get_organization(&id)?;
        let name = text(
            &nullish_field(
                data,
                "name",
                old.as_ref().map(|o| json!(o.name)).unwrap_or(Value::Null),
            ),
            "name",
        )?;
        let cid_value = defined_field(
            data,
            "credential_id",
            old.as_ref()
                .and_then(|o| o.credential_id.clone())
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        let credential_id = match &cid_value {
            Value::Null => None,
            Value::String(cid) => {
                let owned = self.repo.get_credential_record(cid)?.is_some_and(|record| {
                    record.credential.organization_id.as_deref() == Some(id.as_str())
                });
                if !owned {
                    return Err(validation(
                        "Organization account must belong to this organization",
                    ));
                }
                Some(cid.clone())
            }
            _ => {
                return Err(validation(
                    "Organization account must belong to this organization",
                ))
            }
        };
        let invalidate_inherited = old
            .as_ref()
            .is_some_and(|o| o.credential_id != credential_id);
        self.repo
            .save_organization(&id, &name, credential_id.as_deref(), invalidate_inherited)
    }

    /// Deletes an organization; its credentials cascade and its connections
    /// survive without an organization.
    pub fn delete(&self, id: &str) -> IntegrationsResult<()> {
        required(self.repo.get_organization(id)?)?;
        self.repo.delete_organization(id)
    }
}

/// Resolves an optional `organization_id` input exactly like the Node domain:
/// `null` clears, a string must name an existing organization, anything else
/// is rejected with `Organization not found`.
pub(crate) fn resolve_organization_id(
    repo: &dyn IntegrationsRepository,
    value: &Value,
) -> IntegrationsResult<Option<String>> {
    match value {
        Value::Null => Ok(None),
        Value::String(id) => {
            if repo.get_organization(id)?.is_none() {
                return Err(validation("Organization not found"));
            }
            Ok(Some(id.clone()))
        }
        _ => Err(validation("Organization not found")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AuthConfig, AuthStrategy, ConnectionCheckStatus, CredentialMode};
    use crate::repositories::sqlite::{init_sqlite_schema, SqliteIntegrationsRepository};
    use crate::repositories::SaveConnectionWrite;
    use plangent_platform::db::sqlite::SqliteDatabase;
    use serde_json::json;

    struct Fixture {
        db: SqliteDatabase,
        repo: Arc<SqliteIntegrationsRepository>,
        organizations: OrganizationsService,
    }

    fn setup() -> Fixture {
        let db = SqliteDatabase::open_in_memory().unwrap();
        init_sqlite_schema(&db).unwrap();
        let repo = Arc::new(SqliteIntegrationsRepository::new(db.clone()));
        let organizations = OrganizationsService::new(repo.clone());
        Fixture {
            db,
            repo,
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

    #[test]
    fn list_and_get_start_empty() {
        let f = setup();
        assert!(f.organizations.list().unwrap().is_empty());
        assert!(f.organizations.get("missing").unwrap().is_none());
    }

    #[test]
    fn save_creates_with_generated_uuid_and_defaults() {
        let f = setup();
        let org = f
            .organizations
            .save(&json!({ "name": "Org" }), None)
            .unwrap();
        assert!(
            Uuid::parse_str(&org.id).is_ok(),
            "id must be a UUID: {}",
            org.id
        );
        assert_eq!(org.name, "Org");
        assert_eq!(org.credential_id, None);
        assert!(!org.created_at.is_empty());
        assert!(!org.updated_at.is_empty());
        assert_eq!(f.organizations.get(&org.id).unwrap(), Some(org.clone()));
        assert_eq!(f.organizations.list().unwrap(), vec![org]);
    }

    #[test]
    fn save_trims_name_and_rejects_invalid_input() {
        let f = setup();
        let org = f
            .organizations
            .save(&json!({ "name": "  Org \u{00A0}" }), None)
            .unwrap();
        assert_eq!(org.name, "Org");
        assert_validation(f.organizations.save(&json!({}), None), "name is required");
        for name in [json!(""), json!("   "), json!(5), json!(null)] {
            assert_validation(
                f.organizations.save(&json!({ "name": name }), None),
                "name is required",
            );
        }
        for input in [json!(null), json!([]), json!("text"), json!(5)] {
            assert_validation(f.organizations.save(&input, None), "Expected an object");
        }
    }

    #[test]
    fn save_update_keeps_absent_name_and_credential_and_falls_back_for_null_name() {
        let f = setup();
        let org = f
            .organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        seed_credential(&f.repo, "cred", Some("org"));
        f.organizations
            .save(&json!({ "credential_id": "cred" }), Some("org"))
            .unwrap();

        // Absent fields keep the stored values.
        let kept = f.organizations.save(&json!({}), Some("org")).unwrap();
        assert_eq!(kept.name, "Org");
        assert_eq!(kept.credential_id.as_deref(), Some("cred"));
        assert_eq!(kept.created_at, org.created_at);

        // `name: null` falls back to the old name (JS `??` semantics).
        let renamed = f
            .organizations
            .save(&json!({ "name": null }), Some("org"))
            .unwrap();
        assert_eq!(renamed.name, "Org");
        assert_eq!(renamed.credential_id.as_deref(), Some("cred"));
    }

    #[test]
    fn save_explicit_null_clears_the_default_credential() {
        let f = setup();
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        seed_credential(&f.repo, "cred", Some("org"));
        f.organizations
            .save(&json!({ "credential_id": "cred" }), Some("org"))
            .unwrap();
        let cleared = f
            .organizations
            .save(&json!({ "credential_id": null }), Some("org"))
            .unwrap();
        assert_eq!(cleared.credential_id, None);
    }

    #[test]
    fn save_rejects_credential_not_owned_by_the_organization() {
        let f = setup();
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        f.organizations
            .save(&json!({ "name": "Other" }), Some("org2"))
            .unwrap();
        seed_credential(&f.repo, "foreign", Some("org2"));
        seed_credential(&f.repo, "free", None);
        for cid in [
            json!("foreign"),
            json!("free"),
            json!("missing"),
            json!(5),
            json!(true),
        ] {
            assert_validation(
                f.organizations
                    .save(&json!({ "credential_id": cid }), Some("org")),
                "Organization account must belong to this organization",
            );
        }
        // The rejected saves changed nothing.
        assert_eq!(
            f.organizations.get("org").unwrap().unwrap().credential_id,
            None
        );
    }

    #[test]
    fn save_accepts_a_credential_of_this_organization() {
        let f = setup();
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        seed_credential(&f.repo, "cred", Some("org"));
        let org = f
            .organizations
            .save(&json!({ "credential_id": "cred" }), Some("org"))
            .unwrap();
        assert_eq!(org.credential_id.as_deref(), Some("cred"));
        let record = f.repo.get_credential_record("cred").unwrap().unwrap();
        assert_eq!(record.credential.organization_id.as_deref(), Some("org"));
    }

    /// Two organizations; `org` defaults to `cred-a`. Connections cover every
    /// dependency mode plus an unrelated organization.
    fn seed_matrix(f: &Fixture) {
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        f.organizations
            .save(&json!({ "name": "Other" }), Some("org2"))
            .unwrap();
        seed_credential(&f.repo, "cred-a", Some("org"));
        seed_credential(&f.repo, "cred-b", Some("org"));
        seed_credential(&f.repo, "cred-other", Some("org2"));
        seed_credential(&f.repo, "own-cred", None);
        f.organizations
            .save(&json!({ "credential_id": "cred-a" }), Some("org"))
            .unwrap();
        f.organizations
            .save(&json!({ "credential_id": "cred-other" }), Some("org2"))
            .unwrap();

        for (id, org, mode, cid) in [
            ("inherit-1", Some("org"), CredentialMode::Inherit, None),
            ("inherit-2", Some("org"), CredentialMode::Inherit, None),
            (
                "explicit",
                Some("org"),
                CredentialMode::Credential,
                Some("cred-a"),
            ),
            ("own", Some("org"), CredentialMode::Own, Some("own-cred")),
            ("other-inherit", Some("org2"), CredentialMode::Inherit, None),
        ] {
            f.repo
                .save_connection(connection_write(id, org, mode, cid))
                .unwrap();
        }
        for (id, cred) in [
            ("inherit-1", "cred-a"),
            ("inherit-2", "cred-a"),
            ("explicit", "cred-a"),
            ("own", "own-cred"),
            ("other-inherit", "cred-other"),
        ] {
            mark_checked(&f.repo, id);
            seed_session(&f.repo, id, cred);
        }
    }

    #[test]
    fn changing_default_resets_only_inherit_connections_of_this_organization() {
        let f = setup();
        seed_matrix(&f);
        let org = f
            .organizations
            .save(&json!({ "credential_id": "cred-b" }), Some("org"))
            .unwrap();
        assert_eq!(org.credential_id.as_deref(), Some("cred-b"));

        for id in ["inherit-1", "inherit-2"] {
            assert_eq!(last_check(&f.db, id), unchecked(), "{id} must be reset");
            assert!(
                f.repo.load_session(id).unwrap().is_none(),
                "{id} session must be cleared"
            );
        }
        // Explicit, own and foreign connections keep their checks and sessions.
        for id in ["explicit", "own", "other-inherit"] {
            assert_eq!(last_check(&f.db, id).0, "ok", "{id} must keep its check");
            assert!(
                f.repo.load_session(id).unwrap().is_some(),
                "{id} session must survive"
            );
        }
    }

    #[test]
    fn keeping_default_preserves_checks_and_sessions() {
        let f = setup();
        seed_matrix(&f);
        // Same default, only the name changes.
        f.organizations
            .save(
                &json!({ "name": "Renamed", "credential_id": "cred-a" }),
                Some("org"),
            )
            .unwrap();
        // Absent credential_id keeps the default.
        f.organizations
            .save(&json!({ "name": "Renamed again" }), Some("org"))
            .unwrap();
        for id in ["inherit-1", "inherit-2", "explicit", "own", "other-inherit"] {
            assert_eq!(last_check(&f.db, id).0, "ok", "{id} must keep its check");
            assert!(
                f.repo.load_session(id).unwrap().is_some(),
                "{id} session must survive"
            );
        }
    }

    #[test]
    fn delete_missing_organization_is_not_found() {
        let f = setup();
        let error = f.organizations.delete("missing").unwrap_err();
        assert_eq!(error.code(), "not_found");
        assert_eq!(error.status(), 404);
        assert_eq!(error.to_string(), "Not found");
    }

    #[test]
    fn delete_cascades_credentials_and_detaches_connections() {
        let f = setup();
        seed_matrix(&f);
        f.organizations.delete("org").unwrap();

        assert!(f.organizations.get("org").unwrap().is_none());
        assert!(f.repo.get_credential_record("cred-a").unwrap().is_none());
        assert!(f.repo.get_credential_record("cred-b").unwrap().is_none());
        // Credentials and connections of other organizations survive.
        assert!(f
            .repo
            .get_credential_record("cred-other")
            .unwrap()
            .is_some());
        assert!(f.repo.get_credential_record("own-cred").unwrap().is_some());
        assert_eq!(last_check(&f.db, "other-inherit").0, "ok");
        assert!(f.repo.load_session("other-inherit").unwrap().is_some());

        // Connections of the deleted organization survive detached and reset.
        let inherit = f.repo.get_connection("inherit-1").unwrap().unwrap();
        assert_eq!(inherit.organization_id, None);
        assert_eq!(last_check(&f.db, "inherit-1"), unchecked());
        assert!(f.repo.load_session("inherit-1").unwrap().is_none());

        let explicit = f.repo.get_connection("explicit").unwrap().unwrap();
        assert_eq!(explicit.organization_id, None);
        assert_eq!(
            explicit.credential_id, None,
            "deleted credential reference must be cleared"
        );
        assert_eq!(last_check(&f.db, "explicit"), unchecked());
        assert!(f.repo.load_session("explicit").unwrap().is_none());

        // The own connection keeps its private account, but is detached/reset.
        let own = f.repo.get_connection("own").unwrap().unwrap();
        assert_eq!(own.organization_id, None);
        assert_eq!(own.credential_id.as_deref(), Some("own-cred"));
        assert_eq!(last_check(&f.db, "own"), unchecked());
        assert!(f.repo.load_session("own").unwrap().is_none());
    }

    #[test]
    fn resolve_organization_id_follows_node_semantics() {
        let f = setup();
        f.organizations
            .save(&json!({ "name": "Org" }), Some("org"))
            .unwrap();
        let repo = f.repo.as_ref() as &dyn IntegrationsRepository;
        assert_eq!(resolve_organization_id(repo, &json!(null)).unwrap(), None);
        assert_eq!(
            resolve_organization_id(repo, &json!("org")).unwrap(),
            Some("org".into())
        );
        for value in [json!("missing"), json!(5), json!(true), json!([])] {
            assert_validation(
                resolve_organization_id(repo, &value),
                "Organization not found",
            );
        }
    }

    #[test]
    fn list_orders_by_name() {
        let f = setup();
        f.organizations
            .save(&json!({ "name": "Zeta" }), None)
            .unwrap();
        f.organizations
            .save(&json!({ "name": "Alpha" }), None)
            .unwrap();
        let names: Vec<String> = f
            .organizations
            .list()
            .unwrap()
            .into_iter()
            .map(|o| o.name)
            .collect();
        assert_eq!(names, vec!["Alpha", "Zeta"]);
    }
}
