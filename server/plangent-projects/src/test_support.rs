//! Shared test fixtures: an assembled [`TestEnv`] with a temporary data
//! directory, an in-memory SQLite database, the real `plangent-integrations`
//! and `plangent-git` facades, and stubs only for the temporary Node bridges.

use std::collections::HashMap;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use plangent_git::Git;
use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::secrets::InMemoryVault;
use serde_json::{json, Value};

use crate::api::Projects;
use crate::models::{
    CreateFromFolderOptions, OutputCallback, Project, ProjectError, ProjectsResult,
};
use crate::repositories::sqlite::{init_sqlite_schema, SqliteProjectsRepository};
use crate::repositories::{ActiveTasksCounter, CancellationToken, DocsSourceHooks};

fn validated_git_settings(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut validated = map.clone();
            validated.insert("validated".to_string(), Value::Bool(true));
            Value::Object(validated)
        }
        other => other.clone(),
    }
}

/// Hooks stub of the Node docs-sources engine.
#[derive(Debug, Default)]
pub struct StubDocsHooks {
    running: Mutex<HashSet<String>>,
    /// Configurations passed to `validate_config`, in call order.
    pub validated: Mutex<Vec<Value>>,
}

impl StubDocsHooks {
    /// Creates an empty hooks stub.
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks a docs source as having a running synchronization.
    pub fn set_sync_running(&self, project_id: &str) {
        self.running
            .lock()
            .expect("docs hooks mutex")
            .insert(project_id.to_string());
    }

    /// Clears the running synchronization mark.
    pub fn clear_sync_running(&self, project_id: &str) {
        self.running
            .lock()
            .expect("docs hooks mutex")
            .remove(project_id);
    }
}

impl DocsSourceHooks for StubDocsHooks {
    fn is_sync_running(&self, project_id: &str) -> ProjectsResult<bool> {
        Ok(self
            .running
            .lock()
            .expect("docs hooks mutex")
            .contains(project_id))
    }

    fn validate_config(&self, value: &Value) -> ProjectsResult<Value> {
        if !value.is_object() {
            return Err(ProjectError::validation("Expected source settings"));
        }
        self.validated
            .lock()
            .expect("docs hooks mutex")
            .push(value.clone());
        Ok(value.clone())
    }
}

/// Active task counter stub backed by in-memory maps.
#[derive(Debug, Default)]
pub struct StubActiveTasks {
    counts: Mutex<HashMap<String, u64>>,
    multitasks: Mutex<HashMap<String, Vec<(String, String)>>>,
}

impl StubActiveTasks {
    /// Creates an empty counter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the open-task count of one project.
    pub fn insert(&self, project_id: &str, count: u64) {
        self.counts
            .lock()
            .expect("active tasks mutex")
            .insert(project_id.to_string(), count);
    }

    /// Sets the open multitasks containing the project.
    pub fn set_multitasks(&self, project_id: &str, multitasks: Vec<(String, String)>) {
        self.multitasks
            .lock()
            .expect("active multitasks mutex")
            .insert(project_id.to_string(), multitasks);
    }
}

impl ActiveTasksCounter for StubActiveTasks {
    fn count_active_by_project(&self) -> ProjectsResult<HashMap<String, u64>> {
        Ok(self.counts.lock().expect("active tasks mutex").clone())
    }

    fn active_multitasks_for_project(
        &self,
        project_id: &str,
    ) -> ProjectsResult<Vec<(String, String)>> {
        Ok(self
            .multitasks
            .lock()
            .expect("active multitasks mutex")
            .get(project_id)
            .cloned()
            .unwrap_or_default())
    }

    fn active_multitasks_for_project_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
        project_id: &str,
    ) -> ProjectsResult<Vec<(String, String)>> {
        self.active_multitasks_for_project(project_id)
    }
}

/// Runs a Git CLI command in `cwd`, panicking on failure.
pub fn run_git(cwd: &Path, args: &[&str]) {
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

/// Fully assembled test environment with a temporary data directory,
/// in-memory SQLite database, real Git and Integrations facades.
pub struct TestEnv {
    _temp: tempfile::TempDir,
    /// Canonical temporary root; production services store canonical paths.
    root: PathBuf,
    /// Temporary `DATA_DIR`.
    pub data_dir: PathBuf,
    /// Projects facade under test.
    pub projects: Projects,
    /// Real integrations facade over the shared in-memory database.
    pub integrations: Arc<Integrations>,
    /// Real Git facade passed to the projects domain.
    pub git: Git,
    /// Docs hooks stub.
    pub docs: StubDocsHooks,
    /// Active tasks counter stub.
    pub active_tasks: Arc<StubActiveTasks>,
}

impl TestEnv {
    /// Builds a fresh environment.
    pub fn new() -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = plangent_utils::paths::to_host_path(
            &fs::canonicalize(temp.path()).expect("canonical temp dir"),
        );
        let data_dir = root.join("data");
        fs::create_dir_all(&data_dir).expect("data dir");
        let db = SqliteDatabase::open_in_memory().expect("open database");
        init_sqlite_schema(&db).expect("projects schema");
        Integrations::init_sqlite_schema(&db).expect("integrations schema");
        let repo = Arc::new(SqliteProjectsRepository::new(db.clone()));
        let integrations = Arc::new(
            Integrations::with_sqlite(db, Arc::new(InMemoryVault::new()))
                .expect("integrations facade"),
        );
        let git = Git::default();
        let docs = StubDocsHooks::new();
        let active_tasks = Arc::new(StubActiveTasks::new());
        let projects = Projects::new(
            repo,
            integrations.clone(),
            git.clone(),
            active_tasks.clone(),
            data_dir.clone(),
        );
        Self {
            _temp: temp,
            root,
            data_dir,
            projects,
            integrations,
            git,
            docs,
            active_tasks,
        }
    }

    /// Creates a project through the unchecked crate primitive with the test
    /// validator marking `git_settings.validated = true`.
    #[cfg(test)]
    pub fn create_project(
        &self,
        input: &Value,
        docs: &dyn DocsSourceHooks,
    ) -> ProjectsResult<Project> {
        let git_settings = validated_git_settings(
            &input
                .get("git_settings")
                .cloned()
                .unwrap_or_else(|| json!({})),
        );
        crate::unchecked::create_project(&self.projects, input, &git_settings, docs)
    }

    /// Updates a project through the unchecked crate primitive.
    #[cfg(test)]
    pub fn update_project(
        &self,
        id: &str,
        input: &Value,
        docs: &dyn DocsSourceHooks,
    ) -> ProjectsResult<Option<Project>> {
        let validated = input.get("git_settings").map(|value| {
            let raw = if value.is_null() {
                json!({})
            } else {
                value.clone()
            };
            validated_git_settings(&raw)
        });
        crate::unchecked::update_project(&self.projects, id, input, validated.as_ref(), docs)
    }

    /// Connects or clones a folder through the unchecked crate primitive.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub async fn create_project_from_folder(
        &self,
        input: &Value,
        options: CreateFromFolderOptions,
        docs: &dyn DocsSourceHooks,
        cancel: Option<CancellationToken>,
        on_output: Option<OutputCallback>,
    ) -> ProjectsResult<Project> {
        let git_settings = validated_git_settings(
            &input
                .get("git_settings")
                .cloned()
                .unwrap_or_else(|| json!({})),
        );
        crate::unchecked::create_project_from_folder(
            &self.projects,
            input,
            &git_settings,
            options,
            docs,
            cancel,
            on_output,
        )
        .await
    }

    /// Creates (or reuses) a folder under the temp root and returns its path.
    pub fn folder(&self, name: &str) -> String {
        let path = self.root.join("folders").join(name);
        fs::create_dir_all(&path).expect("create folder");
        path.to_string_lossy().into_owned()
    }

    /// Expected group folder path for an identifier.
    pub fn groups_folder(&self, id: &str) -> String {
        self.data_dir
            .join("groups")
            .join(id)
            .to_string_lossy()
            .into_owned()
    }

    /// Expected docs source folder path for an identifier.
    pub fn sources_folder(&self, id: &str) -> String {
        self.data_dir
            .join("sources")
            .join(id)
            .to_string_lossy()
            .into_owned()
    }

    /// Saves a real integration connection with the default host.
    pub fn insert_connection(&self, id: &str) {
        self.insert_connection_with_base(id, "https://git.example.com");
    }

    /// Saves a real integration connection with an explicit base URL.
    pub fn insert_connection_with_base(&self, id: &str, base_url: &str) {
        self.integrations
            .save_connection(
                json!({
                    "name": id,
                    "base_url": base_url,
                    "auth_strategy": "basic",
                    "auth_config": { "check_path": "/api/v4/user" }
                }),
                Some(id),
            )
            .expect("insert connection");
    }

    /// Initializes a real Git repository in an existing or new folder.
    pub fn init_repo(&self, path: &Path) {
        fs::create_dir_all(path).expect("create repo folder");
        run_git(path, &["init"]);
    }

    /// Initializes a real Git repository with an `origin` remote.
    pub fn init_repo_with_origin(&self, path: &Path, origin: &str) {
        self.init_repo(path);
        run_git(path, &["remote", "add", "origin", origin]);
    }

    /// Creates a real Git repository with one commit and returns its path.
    pub fn repo_with_commit(&self, name: &str) -> String {
        let path = PathBuf::from(self.folder(name));
        self.init_repo(&path);
        run_git(&path, &["config", "user.name", "Human"]);
        run_git(&path, &["config", "user.email", "human@example.invalid"]);
        fs::write(path.join("file.txt"), "initial").expect("write file");
        run_git(&path, &["add", "file.txt"]);
        run_git(
            &path,
            &["-c", "commit.gpgsign=false", "commit", "-m", "initial"],
        );
        path.to_string_lossy().into_owned()
    }

    /// Creates a directory symlink; returns `false` when the OS refuses
    /// (unprivileged Windows).
    pub fn symlink_dir(&self, target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link).is_ok()
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            false
        }
    }
}
