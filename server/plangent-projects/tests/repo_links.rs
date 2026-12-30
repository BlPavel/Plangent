//! Integration tests of `group_repo_links` on the SQLite repository facade.

use std::collections::HashMap;
use std::sync::Arc;

use plangent_git::Git;
use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::{SqliteDatabase, SqliteTransaction};
use plangent_platform::db::{DbError, DbResult};
use plangent_platform::secrets::InMemoryVault;
use plangent_projects::models::{
    GroupRepoLink, GroupRepoLinkCopyRule, GroupRepoLinkInput, GroupRepoLinkPatch, Project,
    ProjectError, ProjectKind, ProjectsResult,
};
use plangent_projects::repositories::{ActiveTasksCounter, DocsSourceHooks};
use plangent_projects::unchecked;
use plangent_projects::Projects;
use serde_json::{json, Value};
use tempfile::TempDir;

struct NoDocsHooks;

impl DocsSourceHooks for NoDocsHooks {
    fn is_sync_running(&self, _project_id: &str) -> ProjectsResult<bool> {
        Ok(false)
    }

    fn validate_config(&self, value: &Value) -> ProjectsResult<Value> {
        Ok(value.clone())
    }
}

struct NoActiveTasks;

impl ActiveTasksCounter for NoActiveTasks {
    fn count_active_by_project(&self) -> ProjectsResult<HashMap<String, u64>> {
        Ok(HashMap::new())
    }
}

struct Facade {
    _temp: TempDir,
    db: SqliteDatabase,
    projects: Projects,
    docs: NoDocsHooks,
}

impl Facade {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let data_dir = temp.path().join("data");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let db = SqliteDatabase::open_in_memory().expect("open db");
        Projects::init_sqlite_schema(&db).expect("projects schema");
        Integrations::init_sqlite_schema(&db).expect("integrations schema");
        let integrations = Arc::new(
            Integrations::with_sqlite(db.clone(), Arc::new(InMemoryVault::new()))
                .expect("integrations facade"),
        );
        let projects = Projects::with_sqlite(
            db.clone(),
            integrations,
            Git::default(),
            Arc::new(NoActiveTasks),
            data_dir,
        );
        Self {
            _temp: temp,
            db,
            projects,
            docs: NoDocsHooks,
        }
    }

    fn create_project(&self, name: &str, group_id: Option<&str>) -> Project {
        let mut input = json!({
            "name": name,
            "repo_path": self.folder(name),
        });
        if let Some(group_id) = group_id {
            input["group_id"] = json!(group_id);
        }
        unchecked::create_project(&self.projects, &input, &json!({}), &self.docs)
            .expect("create project")
    }

    fn create_group(&self, name: &str) -> Project {
        unchecked::create_project(
            &self.projects,
            &json!({ "kind": "group", "name": name }),
            &json!({}),
            &self.docs,
        )
        .expect("create group")
    }

    fn folder(&self, name: &str) -> String {
        let path = self
            ._temp
            .path()
            .join("folders")
            .join(format!("{name}-{}", uuid_like()));
        std::fs::create_dir_all(&path).expect("folder");
        path.to_string_lossy().into_owned()
    }
}

fn uuid_like() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed).to_string()
}

fn copy_rule(from: &str, to: &str, cleanup: bool) -> GroupRepoLinkCopyRule {
    GroupRepoLinkCopyRule {
        from: from.to_string(),
        to: to.to_string(),
        cleanup: cleanup.then_some(true),
    }
}

fn input(upstream: &str, target: &str) -> GroupRepoLinkInput {
    GroupRepoLinkInput {
        upstream_project_id: upstream.to_string(),
        target_project_id: target.to_string(),
        position: None,
        copy_files: Vec::new(),
        after_complete: String::new(),
        before_start: String::new(),
        before_finish: String::new(),
    }
}

fn db_query<T>(result: ProjectsResult<T>) -> DbResult<T> {
    result.map_err(|error| DbError::Query {
        message: error.to_string(),
    })
}

#[test]
fn repo_links_crud_defaults_positions_and_ordering() {
    let facade = Facade::new();
    let group = facade.create_group("Group");
    let a = facade.create_project("A", Some(&group.id));
    let b = facade.create_project("B", Some(&group.id));
    let c = facade.create_project("C", Some(&group.id));

    assert!(facade
        .projects
        .list_group_repo_links(&group.id)
        .unwrap()
        .is_empty());

    let first = facade
        .projects
        .create_group_repo_link(
            &group.id,
            &GroupRepoLinkInput {
                copy_files: vec![copy_rule("contracts/**", "src/contracts", true)],
                after_complete: "echo after".into(),
                before_start: "echo start".into(),
                before_finish: "echo finish".into(),
                ..input(&a.id, &b.id)
            },
        )
        .expect("create first link");
    assert_eq!(first.group_id, group.id);
    assert_eq!(first.upstream_project_id, a.id);
    assert_eq!(first.target_project_id, b.id);
    assert_eq!(first.position, 0);
    assert_eq!(
        first.copy_files,
        vec![copy_rule("contracts/**", "src/contracts", true)]
    );
    assert_eq!(first.after_complete, "echo after");
    assert_eq!(first.before_start, "echo start");
    assert_eq!(first.before_finish, "echo finish");
    assert!(!first.created_at.is_empty());
    assert!(!first.updated_at.is_empty());

    let second = facade
        .projects
        .create_group_repo_link(
            &group.id,
            &GroupRepoLinkInput {
                position: Some(5),
                ..input(&b.id, &a.id)
            },
        )
        .expect("create second link");
    assert_eq!(second.position, 5);
    assert!(second.copy_files.is_empty());
    assert_eq!(second.after_complete, "");
    assert_eq!(second.before_start, "");
    assert_eq!(second.before_finish, "");

    let third = facade
        .projects
        .create_group_repo_link(&group.id, &input(&c.id, &a.id))
        .expect("create third link");
    assert_eq!(third.position, 6);

    assert_eq!(
        facade.projects.get_group_repo_link(&first.id).unwrap(),
        Some(first.clone())
    );
    assert_eq!(
        facade.projects.get_group_repo_link("missing").unwrap(),
        None
    );

    let patched = facade
        .projects
        .update_group_repo_link(
            &group.id,
            &first.id,
            &GroupRepoLinkPatch {
                position: Some(10),
                copy_files: Some(vec![GroupRepoLinkCopyRule {
                    from: "api.json".into(),
                    to: "src/api.json".into(),
                    cleanup: None,
                }]),
                before_start: Some("npm run gen".into()),
                ..GroupRepoLinkPatch::default()
            },
        )
        .expect("update first link");
    assert_eq!(patched.id, first.id);
    assert_eq!(patched.position, 10);
    assert_eq!(
        patched.copy_files,
        vec![GroupRepoLinkCopyRule {
            from: "api.json".into(),
            to: "src/api.json".into(),
            cleanup: None,
        }]
    );
    assert_eq!(patched.after_complete, "echo after");
    assert_eq!(patched.before_start, "npm run gen");
    assert_eq!(patched.before_finish, "echo finish");

    let listed: Vec<String> = facade
        .projects
        .list_group_repo_links(&group.id)
        .unwrap()
        .into_iter()
        .map(|link| link.id)
        .collect();
    assert_eq!(
        listed,
        vec![second.id.clone(), third.id.clone(), first.id.clone()]
    );

    facade
        .projects
        .delete_group_repo_link(&group.id, &second.id)
        .expect("delete second link");
    assert_eq!(
        facade.projects.get_group_repo_link(&second.id).unwrap(),
        None
    );
    let remaining: Vec<String> = facade
        .projects
        .list_group_repo_links(&group.id)
        .unwrap()
        .into_iter()
        .map(|link| link.id)
        .collect();
    assert_eq!(remaining, vec![third.id.clone(), first.id.clone()]);
}

#[test]
fn repo_link_serde_accepts_optional_and_null_fields() {
    let created: GroupRepoLinkInput = serde_json::from_value(json!({
        "upstream_project_id": "a",
        "target_project_id": "b",
        "position": null,
        "copy_files": null,
        "after_complete": null,
        "before_start": null,
        "before_finish": null,
    }))
    .expect("input with null optional fields");
    assert_eq!(created.position, None);
    assert!(created.copy_files.is_empty());
    assert_eq!(created.after_complete, "");
    assert_eq!(created.before_start, "");
    assert_eq!(created.before_finish, "");

    let rule: GroupRepoLinkCopyRule = serde_json::from_value(json!({
        "from": "a",
        "to": "b",
        "cleanup": null,
    }))
    .expect("rule without cleanup");
    assert_eq!(rule.cleanup, None);

    let patch: GroupRepoLinkPatch = serde_json::from_value(json!({
        "copy_files": null,
        "after_complete": null,
        "before_start": null,
        "before_finish": null,
    }))
    .expect("patch clearing fields with null");
    assert_eq!(patch.copy_files, Some(Vec::new()));
    assert_eq!(patch.after_complete, Some(String::new()));
    assert_eq!(patch.before_start, Some(String::new()));
    assert_eq!(patch.before_finish, Some(String::new()));
    assert_eq!(patch.upstream_project_id, None);
    assert_eq!(patch.position, None);

    let missing: GroupRepoLinkPatch =
        serde_json::from_value(json!({})).expect("empty patch keeps every field");
    assert_eq!(missing, GroupRepoLinkPatch::default());

    assert!(serde_json::from_value::<GroupRepoLinkPatch>(json!({ "position": null })).is_err());
    assert!(
        serde_json::from_value::<GroupRepoLinkPatch>(json!({ "upstream_project_id": null }))
            .is_err()
    );
}

#[test]
fn rejects_invalid_copy_paths_and_positions() {
    let facade = Facade::new();
    let group = facade.create_group("Group");
    let a = facade.create_project("A", Some(&group.id));
    let b = facade.create_project("B", Some(&group.id));

    let mut cases: Vec<(String, GroupRepoLinkInput)> = Vec::new();
    let mut push = |from: &str, to: &str| {
        cases.push((
            from.to_string(),
            GroupRepoLinkInput {
                copy_files: vec![GroupRepoLinkCopyRule {
                    from: from.to_string(),
                    to: to.to_string(),
                    cleanup: None,
                }],
                ..input(&a.id, &b.id)
            },
        ));
    };
    push("", "ok");
    push("   ", "ok");
    push("/etc/passwd", "ok");
    push("ok", "C:\\secret");
    push("a/../b", "ok");
    push("ok", ".git/hooks/pre-commit");
    push("x/.GIT/config", "ok");
    push("bad\0name", "ok");
    for (label, payload) in cases {
        let error = facade
            .projects
            .create_group_repo_link(&group.id, &payload)
            .unwrap_err();
        assert_eq!(error.code(), "validation", "case {label}");
        assert_eq!(error.status(), 400, "case {label}");
    }

    let negative = facade
        .projects
        .create_group_repo_link(
            &group.id,
            &GroupRepoLinkInput {
                position: Some(-1),
                ..input(&a.id, &b.id)
            },
        )
        .unwrap_err();
    assert_eq!(negative.code(), "validation");

    let link = facade
        .projects
        .create_group_repo_link(&group.id, &input(&a.id, &b.id))
        .unwrap();
    let bad_patch = facade
        .projects
        .update_group_repo_link(
            &group.id,
            &link.id,
            &GroupRepoLinkPatch {
                position: Some(-5),
                ..GroupRepoLinkPatch::default()
            },
        )
        .unwrap_err();
    assert_eq!(bad_patch.code(), "validation");
    let bad_path = facade
        .projects
        .update_group_repo_link(
            &group.id,
            &link.id,
            &GroupRepoLinkPatch {
                copy_files: Some(vec![copy_rule("ok", "../escape", false)]),
                ..GroupRepoLinkPatch::default()
            },
        )
        .unwrap_err();
    assert_eq!(bad_path.code(), "validation");
}

#[test]
fn enforces_endpoints_uniqueness_and_group_membership() {
    let facade = Facade::new();
    let group = facade.create_group("Group");
    let other_group = facade.create_group("Other group");
    let a = facade.create_project("A", Some(&group.id));
    let b = facade.create_project("B", Some(&group.id));
    let c = facade.create_project("C", Some(&group.id));
    let solo = facade.create_project("Solo", None);
    let foreign = facade.create_project("Foreign", Some(&other_group.id));

    let missing_group = facade
        .projects
        .create_group_repo_link("missing", &input(&a.id, &b.id))
        .unwrap_err();
    assert_eq!(missing_group.code(), "not_found");
    assert_eq!(missing_group.status(), 404);
    assert_eq!(
        facade
            .projects
            .list_group_repo_links("missing")
            .unwrap_err()
            .status(),
        404
    );

    for (label, payload) in [
        ("same project", input(&a.id, &a.id)),
        ("upstream outside", input(&solo.id, &b.id)),
        ("target outside", input(&a.id, &foreign.id)),
        ("upstream not a project", input(&group.id, &b.id)),
    ] {
        let error = facade
            .projects
            .create_group_repo_link(&group.id, &payload)
            .unwrap_err();
        assert_eq!(error.status(), 400, "{label}");
        assert_eq!(error.code(), "validation", "{label}");
    }

    let link_ab = facade
        .projects
        .create_group_repo_link(&group.id, &input(&a.id, &b.id))
        .unwrap();
    let duplicate = facade
        .projects
        .create_group_repo_link(&group.id, &input(&a.id, &b.id))
        .unwrap_err();
    assert_eq!(duplicate.status(), 409);
    assert_eq!(duplicate.code(), "conflict");

    let link_ba = facade
        .projects
        .create_group_repo_link(&group.id, &input(&b.id, &a.id))
        .unwrap();
    let link_ac = facade
        .projects
        .create_group_repo_link(&group.id, &input(&a.id, &c.id))
        .unwrap();

    let update_duplicate = facade
        .projects
        .update_group_repo_link(
            &group.id,
            &link_ac.id,
            &GroupRepoLinkPatch {
                target_project_id: Some(b.id.clone()),
                ..GroupRepoLinkPatch::default()
            },
        )
        .unwrap_err();
    assert_eq!(update_duplicate.status(), 409);
    assert_eq!(update_duplicate.code(), "conflict");

    let wrong_group_update = facade
        .projects
        .update_group_repo_link(
            &other_group.id,
            &link_ab.id,
            &GroupRepoLinkPatch {
                before_start: Some("echo nope".into()),
                ..GroupRepoLinkPatch::default()
            },
        )
        .unwrap_err();
    assert_eq!(wrong_group_update.status(), 404);
    assert_eq!(wrong_group_update.code(), "not_found");

    let missing_update = facade
        .projects
        .update_group_repo_link(&group.id, "missing", &GroupRepoLinkPatch::default())
        .unwrap_err();
    assert_eq!(missing_update.status(), 404);

    let invalid_update = facade
        .projects
        .update_group_repo_link(
            &group.id,
            &link_ba.id,
            &GroupRepoLinkPatch {
                upstream_project_id: Some(solo.id.clone()),
                ..GroupRepoLinkPatch::default()
            },
        )
        .unwrap_err();
    assert_eq!(invalid_update.status(), 400);

    let wrong_group_delete = facade
        .projects
        .delete_group_repo_link(&other_group.id, &link_ab.id)
        .unwrap_err();
    assert_eq!(wrong_group_delete.status(), 404);
    assert!(facade
        .projects
        .get_group_repo_link(&link_ab.id)
        .unwrap()
        .is_some());

    let missing_delete = facade
        .projects
        .delete_group_repo_link(&group.id, "missing")
        .unwrap_err();
    assert_eq!(missing_delete.status(), 404);
}

#[test]
fn affected_groups_for_update_reports_transfer_member_and_group() {
    let facade = Facade::new();
    let g1 = facade.create_group("G1");
    let g2 = facade.create_group("G2");
    let member = facade.create_project("Member", Some(&g1.id));

    let mut moved = member.clone();
    moved.group_id = Some(g2.id.clone());
    assert_eq!(
        Projects::affected_groups_for_update(&member, &moved),
        [g1.id.clone(), g2.id.clone()].into_iter().collect()
    );

    let mut renamed = member.clone();
    renamed.name = "Renamed".into();
    renamed.description = "Description".into();
    assert_eq!(
        Projects::affected_groups_for_update(&member, &renamed),
        [g1.id.clone()].into_iter().collect()
    );

    let mut renamed_group = g1.clone();
    renamed_group.name = "New name".into();
    assert_eq!(
        Projects::affected_groups_for_update(&g1, &renamed_group),
        [g1.id.clone()].into_iter().collect()
    );

    let solo = facade.create_project("Solo", None);
    let mut solo_renamed = solo.clone();
    solo_renamed.name = "Solo renamed".into();
    assert!(Projects::affected_groups_for_update(&solo, &solo_renamed).is_empty());
}

#[test]
fn in_tx_primitives_validate_and_roll_back_with_the_outer_transaction() {
    let facade = Facade::new();
    let group = facade.create_group("Group");
    let other_group = facade.create_group("Other");
    let a = facade.create_project("A", Some(&group.id));
    let b = facade.create_project("B", Some(&group.id));
    let c = facade.create_project("C", Some(&group.id));
    let existing = facade
        .projects
        .create_group_repo_link(&group.id, &input(&a.id, &b.id))
        .unwrap();

    let rollback: DbResult<()> = facade.db.in_transaction(|tx| {
        let all = db_query(unchecked::list_projects_in_tx(&facade.projects, tx))?;
        assert_eq!(all.len(), 5);
        let loaded = db_query(unchecked::get_project_in_tx(&facade.projects, tx, &a.id))?;
        assert_eq!(loaded.expect("project in tx").name, "A");
        assert_eq!(
            db_query(unchecked::get_project_in_tx(
                &facade.projects,
                tx,
                "missing"
            ))?,
            None
        );

        let updated = db_query(unchecked::update_project_in_tx(
            &facade.projects,
            tx,
            &a.id,
            &json!({ "description": "while in tx", "name": "A in tx" }),
            None,
            &facade.docs,
        ))?;
        let updated = updated.expect("updated project in tx");
        assert_eq!(updated.name, "A in tx");
        assert_eq!(updated.description, "while in tx");

        let listed_before = db_query(unchecked::list_group_repo_links_in_tx(
            &facade.projects,
            tx,
            &group.id,
        ))?;
        assert_eq!(listed_before.len(), 1);

        let created = db_query(unchecked::create_group_repo_link_in_tx(
            &facade.projects,
            tx,
            &group.id,
            &input(&b.id, &c.id),
        ))?;
        assert_eq!(created.position, 1);

        let duplicate = unchecked::create_group_repo_link_in_tx(
            &facade.projects,
            tx,
            &group.id,
            &input(&b.id, &c.id),
        )
        .unwrap_err();
        assert_eq!(duplicate.status(), 409);

        let wrong_group = unchecked::update_group_repo_link_in_tx(
            &facade.projects,
            tx,
            &other_group.id,
            &existing.id,
            &GroupRepoLinkPatch::default(),
        )
        .unwrap_err();
        assert_eq!(wrong_group.status(), 404);

        let patched = db_query(unchecked::update_group_repo_link_in_tx(
            &facade.projects,
            tx,
            &group.id,
            &created.id,
            &GroupRepoLinkPatch {
                before_finish: Some("echo finish in tx".into()),
                ..GroupRepoLinkPatch::default()
            },
        ))?;
        assert_eq!(patched.before_finish, "echo finish in tx");

        db_query(unchecked::delete_group_repo_link_in_tx(
            &facade.projects,
            tx,
            &group.id,
            &existing.id,
        ))?;
        let listed = db_query(unchecked::list_group_repo_links_in_tx(
            &facade.projects,
            tx,
            &group.id,
        ))?;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, created.id);

        Err(DbError::Query {
            message: "intentional rollback".into(),
        })
    });
    assert!(rollback.is_err());

    let stored_project = facade.projects.get_project(&a.id).unwrap().unwrap();
    assert_eq!(stored_project.name, "A");
    assert_eq!(stored_project.description, "");
    let stored_links = facade.projects.list_group_repo_links(&group.id).unwrap();
    assert_eq!(stored_links.len(), 1);
    assert_eq!(stored_links[0].id, existing.id);
    assert_eq!(stored_links[0].before_finish, "");

    let committed: (GroupRepoLink, Project) = facade
        .db
        .in_transaction(|tx: &mut SqliteTransaction<'_>| {
            let created = db_query(unchecked::create_group_repo_link_in_tx(
                &facade.projects,
                tx,
                &group.id,
                &input(&b.id, &c.id),
            ))?;
            let updated = db_query(unchecked::update_project_in_tx(
                &facade.projects,
                tx,
                &a.id,
                &json!({ "description": "committed" }),
                None,
                &facade.docs,
            ))?
            .expect("updated project");
            Ok((created, updated))
        })
        .expect("commit tx");
    assert_eq!(committed.1.description, "committed");
    let stored_links = facade.projects.list_group_repo_links(&group.id).unwrap();
    assert_eq!(stored_links.len(), 2);
    assert!(stored_links.iter().any(|link| link.id == committed.0.id));
}

#[test]
fn update_project_in_tx_validates_without_touching_the_database_mutex() {
    let facade = Facade::new();
    let group = facade.create_group("Group");
    let project = facade.create_project("Project", Some(&group.id));
    let result: DbResult<()> = facade.db.in_transaction(|tx| {
        assert_eq!(
            db_query(unchecked::update_project_in_tx(
                &facade.projects,
                tx,
                "missing",
                &json!({ "name": "Nope" }),
                None,
                &facade.docs,
            ))?
            .map(|project| project.name),
            None
        );
        let error = unchecked::update_project_in_tx(
            &facade.projects,
            tx,
            &project.id,
            &json!({ "group_id": &project.id }),
            None,
            &facade.docs,
        )
        .unwrap_err();
        assert_eq!(error.code(), "validation");
        let unchanged = db_query(unchecked::get_project_in_tx(
            &facade.projects,
            tx,
            &project.id,
        ))?
        .unwrap();
        assert_eq!(unchanged.kind, ProjectKind::Project);
        assert_eq!(unchanged.group_id.as_deref(), Some(group.id.as_str()));
        Ok(())
    });
    result.expect("tx completes");
    let _ = ProjectError::not_found("unused");
}
