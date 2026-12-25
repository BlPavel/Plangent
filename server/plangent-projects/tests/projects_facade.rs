//! Public facade integration tests on real `plangent-git` and
//! `plangent-integrations` facades.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use plangent_git::Git;
use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::secrets::InMemoryVault;
use plangent_projects::models::{CreateFromFolderOptions, Project, ProjectError, ProjectsResult};
use plangent_projects::repositories::{ActiveTasksCounter, DocsSourceHooks};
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
    temp: TempDir,
    projects: Projects,
    integrations: Arc<Integrations>,
}

impl Facade {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let data_dir = temp.path().join("data");
        fs::create_dir_all(&data_dir).expect("data dir");
        let db = SqliteDatabase::open_in_memory().expect("open db");
        Projects::init_sqlite_schema(&db).expect("projects schema");
        Integrations::init_sqlite_schema(&db).expect("integrations schema");
        let integrations = Arc::new(
            Integrations::with_sqlite(db.clone(), Arc::new(InMemoryVault::new()))
                .expect("integrations facade"),
        );
        let projects = Projects::with_sqlite(
            db,
            integrations.clone(),
            Git::default(),
            Arc::new(NoActiveTasks),
            data_dir,
        );
        Self {
            temp,
            projects,
            integrations,
        }
    }

    fn create_project(&self, input: &Value, docs: &dyn DocsSourceHooks) -> ProjectsResult<Project> {
        let git_settings = input
            .get("git_settings")
            .cloned()
            .unwrap_or_else(|| json!({}));
        plangent_projects::unchecked::create_project(&self.projects, input, &git_settings, docs)
    }

    async fn create_project_from_folder(
        &self,
        input: &Value,
        options: CreateFromFolderOptions,
        docs: &dyn DocsSourceHooks,
    ) -> ProjectsResult<Project> {
        let git_settings = input
            .get("git_settings")
            .cloned()
            .unwrap_or_else(|| json!({}));
        plangent_projects::unchecked::create_project_from_folder(
            &self.projects,
            input,
            &git_settings,
            options,
            docs,
            None,
            None,
        )
        .await
    }

    fn folder(&self, name: &str) -> PathBuf {
        let path = self.temp.path().join("folders").join(name);
        fs::create_dir_all(&path).expect("folder");
        path
    }

    fn repo_with_commit(&self, name: &str) -> PathBuf {
        let path = self.folder(name);
        run_git(&path, &["init"]);
        run_git(&path, &["config", "user.name", "Human"]);
        run_git(&path, &["config", "user.email", "human@example.invalid"]);
        fs::write(path.join("file.txt"), "initial").expect("write file");
        run_git(&path, &["add", "file.txt"]);
        run_git(
            &path,
            &["-c", "commit.gpgsign=false", "commit", "-m", "initial"],
        );
        path
    }
}

fn run_git(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn inspect_reports_plain_folder_as_not_repository_with_real_git() {
    let facade = Facade::new();
    let plain = facade.folder("plain");
    let result = facade
        .projects
        .inspect_project_git(&plain.to_string_lossy())
        .await
        .expect("inspect plain folder");
    assert!(!result.repository);
    assert_eq!(result.clone_url, "");
    assert_eq!(result.host_project_path, "");
    assert_eq!(result.connection_id, None);

    let missing = plain.join("not-there");
    let result = facade
        .projects
        .inspect_project_git(&missing.to_string_lossy())
        .await
        .expect("inspect missing folder");
    assert!(!result.repository);
}

#[tokio::test]
async fn clone_failure_and_timeout_roll_back_the_created_folder() {
    let facade = Facade::new();
    let parent = facade.folder("parent");
    let docs = NoDocsHooks;

    let failed_destination = parent.join("failed");
    let missing_source = parent.join("missing-source");
    let error = facade
        .create_project_from_folder(
            &json!({
                "name": "Failed",
                "repo_path": failed_destination.to_string_lossy(),
                "clone_url": missing_source.to_string_lossy(),
            }),
            CreateFromFolderOptions {
                clone: true,
                ..Default::default()
            },
            &docs,
        )
        .await
        .expect_err("missing source must fail clone");
    assert_eq!(error.code(), "git_failed");
    assert!(!failed_destination.exists());
    assert!(facade.projects.list_projects(None).unwrap().is_empty());

    let source = facade.repo_with_commit("source");
    let timed_destination = parent.join("timed-out");
    let error = facade
        .create_project_from_folder(
            &json!({
                "name": "Timed",
                "repo_path": timed_destination.to_string_lossy(),
                "clone_url": source.to_string_lossy(),
            }),
            CreateFromFolderOptions {
                clone: true,
                reuse_existing: false,
                timeout_ms: Some(0),
            },
            &docs,
        )
        .await
        .expect_err("zero timeout must abort clone");
    assert_eq!(error.code(), "timeout");
    assert!(!timed_destination.exists());
    assert!(facade.projects.list_projects(None).unwrap().is_empty());
}

#[tokio::test]
async fn creating_project_with_unknown_connection_reports_integration_not_found() {
    let facade = Facade::new();
    let folder = facade.folder("project");
    let error = facade
        .create_project(
            &json!({
                "name": "Project",
                "repo_path": folder.to_string_lossy(),
                "connection_id": "missing",
            }),
            &NoDocsHooks,
        )
        .expect_err("unknown connection must be rejected");
    assert!(matches!(error, ProjectError::Integration { .. }));
    assert_eq!(error.code(), "not_found");
    assert_eq!(error.status(), 404);
    assert!(facade.projects.list_projects(None).unwrap().is_empty());

    facade
        .integrations
        .save_connection(
            json!({
                "name": "Known",
                "base_url": "https://git.example",
                "auth_strategy": "basic",
                "auth_config": { "check_path": "/api/v4/user" }
            }),
            None,
        )
        .expect("save connection");
    let saved = facade
        .create_project(
            &json!({
                "name": "Connected",
                "repo_path": folder.to_string_lossy(),
                "connection_id": facade
                    .integrations
                    .list_connections()
                    .expect("list connections")
                    .first()
                    .expect("saved connection")
                    .id,
            }),
            &NoDocsHooks,
        )
        .expect("known connection is accepted");
    assert!(saved.connection_id.is_some());
}

#[test]
fn clear_default_agent_only_touches_matching_rows_and_is_idempotent() {
    let facade = Facade::new();
    let first = facade
        .create_project(
            &json!({
                "name": "First",
                "repo_path": facade.folder("first").to_string_lossy(),
                "default_agent_id": "agent-a",
            }),
            &NoDocsHooks,
        )
        .expect("first project");
    let second = facade
        .create_project(
            &json!({
                "name": "Second",
                "repo_path": facade.folder("second").to_string_lossy(),
                "default_agent_id": "agent-b",
            }),
            &NoDocsHooks,
        )
        .expect("second project");
    let third = facade
        .create_project(
            &json!({
                "name": "Third",
                "repo_path": facade.folder("third").to_string_lossy(),
                "default_agent_id": "agent-a",
            }),
            &NoDocsHooks,
        )
        .expect("third project");

    facade
        .projects
        .clear_default_agent("agent-a")
        .expect("clear matching defaults");
    assert_eq!(
        facade
            .projects
            .get_project(&first.id)
            .unwrap()
            .unwrap()
            .default_agent_id,
        None
    );
    assert_eq!(
        facade
            .projects
            .get_project(&third.id)
            .unwrap()
            .unwrap()
            .default_agent_id,
        None
    );
    assert_eq!(
        facade
            .projects
            .get_project(&second.id)
            .unwrap()
            .unwrap()
            .default_agent_id
            .as_deref(),
        Some("agent-b")
    );

    facade
        .projects
        .clear_default_agent("missing")
        .expect("missing agent is a no-op");
    assert_eq!(
        facade
            .projects
            .get_project(&second.id)
            .unwrap()
            .unwrap()
            .default_agent_id
            .as_deref(),
        Some("agent-b")
    );
}
