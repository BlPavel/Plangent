//! Shared test fixtures: an assembled [`TestEnv`] with a temporary data
//! directory, an in-memory SQLite `projects` table and stubs for every
//! cross-domain trait.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use url::Url;

use crate::api::Projects;
use crate::models::{ConnectionSummary, ParsedRemote, ProjectError, ProjectsResult};
use crate::repositories::sqlite::{init_sqlite_schema, SqliteProjectsRepository};
use crate::repositories::{
    ActiveTasksCounter, ConnectionsLookup, DocsSourceHooks, GitSettingsValidator,
    ProjectGitOperations,
};

/// Integration connections lookup stub backed by an in-memory map.
#[derive(Debug, Default)]
pub struct StubConnections {
    rows: Mutex<BTreeMap<String, ConnectionSummary>>,
}

impl StubConnections {
    /// Creates an empty lookup.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a connection with the default host `https://git.example.com`.
    pub fn insert(&self, id: &str) {
        self.insert_with_base(id, "https://git.example.com");
    }

    /// Inserts or replaces a connection with an explicit base URL.
    pub fn insert_with_base(&self, id: &str, base_url: &str) {
        let mut rows = self.rows.lock().expect("connections mutex");
        rows.insert(
            id.to_string(),
            ConnectionSummary {
                id: id.to_string(),
                base_url: base_url.to_string(),
            },
        );
    }
}

impl ConnectionsLookup for StubConnections {
    fn require_connection(&self, id: &str) -> ProjectsResult<()> {
        let rows = self.rows.lock().expect("connections mutex");
        if rows.contains_key(id) {
            Ok(())
        } else {
            Err(ProjectError::Integration {
                code: "not_found".to_string(),
                message: format!("Connection not found: {id}"),
                status: 404,
            })
        }
    }

    fn list_connections(&self) -> ProjectsResult<Vec<ConnectionSummary>> {
        let rows = self.rows.lock().expect("connections mutex");
        Ok(rows.values().cloned().collect())
    }
}

/// Git settings validator stub that marks every object with `validated: true`.
#[derive(Debug, Default)]
pub struct StubGitSettingsValidator;

impl GitSettingsValidator for StubGitSettingsValidator {
    fn validate(&self, value: &Value) -> ProjectsResult<Value> {
        match value {
            Value::Object(map) => {
                let mut validated = map.clone();
                validated.insert("validated".to_string(), Value::Bool(true));
                Ok(Value::Object(validated))
            }
            other => Ok(other.clone()),
        }
    }
}

/// One call recorded by [`StubGit::clone_repo`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneCall {
    /// Source passed to the clone.
    pub source: String,
    /// Destination folder passed to the clone.
    pub destination: PathBuf,
    /// Whether the cancellation token was already cancelled.
    pub cancelled: bool,
    /// Timeout passed to the clone.
    pub timeout: Duration,
}

/// Git operations stub: parses generic HTTP(S)/SCP remotes, keeps
/// per-folder discover/origin state and emulates a clone.
#[derive(Debug, Default)]
pub struct StubGit {
    remotes: Mutex<BTreeMap<String, ParsedRemote>>,
    discover: Mutex<BTreeMap<String, bool>>,
    origins: Mutex<BTreeMap<String, Option<String>>>,
    calls: Mutex<Vec<CloneCall>>,
    clone_error: Mutex<Option<ProjectError>>,
}

impl StubGit {
    /// Creates an empty stub.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an exact remote payload returned by `parse_url`.
    pub fn register(&self, raw: &str, remote: ParsedRemote) {
        let mut remotes = self.remotes.lock().expect("git remotes mutex");
        remotes.insert(raw.to_string(), remote);
    }

    /// Marks a folder as a repository or not, with an optional origin.
    pub fn set_repo(&self, path: &Path, repository: bool, origin: Option<&str>) {
        let key = path_key(path);
        self.discover
            .lock()
            .expect("git discover mutex")
            .insert(key.clone(), repository);
        self.origins
            .lock()
            .expect("git origins mutex")
            .insert(key, origin.map(str::to_string));
    }

    /// Sets the origin reported for a folder without changing discovery.
    pub fn set_origin(&self, path: &Path, origin: Option<&str>) {
        self.origins
            .lock()
            .expect("git origins mutex")
            .insert(path_key(path), origin.map(str::to_string));
    }

    /// Makes the next clone fail with the given error (after writing a
    /// partial file into the destination, so rollback must remove it too).
    pub fn set_clone_error(&self, error: ProjectError) {
        *self.clone_error.lock().expect("git clone error mutex") = Some(error);
    }

    /// All clone calls recorded so far.
    pub fn clone_calls(&self) -> Vec<CloneCall> {
        self.calls.lock().expect("git clone calls mutex").clone()
    }
}

#[async_trait::async_trait]
impl ProjectGitOperations for StubGit {
    fn parse_url(&self, raw: &str) -> Option<ParsedRemote> {
        if raw.is_empty() {
            return None;
        }
        if let Some(remote) = self
            .remotes
            .lock()
            .expect("git remotes mutex")
            .get(raw)
            .cloned()
        {
            return Some(remote);
        }
        let lower = raw.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            let url = Url::parse(raw).ok()?;
            let host = url.host_str()?.to_ascii_lowercase();
            let mut cleaned = url.clone();
            let _ = cleaned.set_username("");
            let _ = cleaned.set_password(None);
            return Some(ParsedRemote {
                public_url: cleaned.to_string(),
                host,
                project_path: normalize_project_path(url.path()),
            });
        }
        if !raw.contains("://") {
            if let Some((left, path)) = raw.split_once(':') {
                if let Some((_user, host)) = left.rsplit_once('@') {
                    if !host.is_empty() && !path.is_empty() {
                        return Some(ParsedRemote {
                            public_url: raw.to_string(),
                            host: host.to_ascii_lowercase(),
                            project_path: normalize_project_path(path),
                        });
                    }
                }
            }
        }
        None
    }

    fn same_url(&self, left: &str, right: &str) -> bool {
        if left == right {
            return true;
        }
        match (self.parse_url(left), self.parse_url(right)) {
            (Some(left), Some(right)) => left.public_url == right.public_url,
            _ => false,
        }
    }

    async fn discover(&self, path: &Path) -> ProjectsResult<bool> {
        Ok(self
            .discover
            .lock()
            .expect("git discover mutex")
            .get(&path_key(path))
            .copied()
            .unwrap_or(false))
    }

    async fn origin(&self, path: &Path) -> ProjectsResult<Option<String>> {
        Ok(self
            .origins
            .lock()
            .expect("git origins mutex")
            .get(&path_key(path))
            .cloned()
            .flatten())
    }

    async fn clone_repo(
        &self,
        source: &str,
        destination: &Path,
        cancel: Option<crate::repositories::CancellationToken>,
        timeout: Duration,
        on_output: Option<crate::models::OutputCallback>,
    ) -> ProjectsResult<()> {
        let cancelled = cancel.as_ref().is_some_and(|token| token.is_cancelled());
        self.calls
            .lock()
            .expect("git clone calls mutex")
            .push(CloneCall {
                source: source.to_string(),
                destination: destination.to_path_buf(),
                cancelled,
                timeout,
            });
        let error = self
            .clone_error
            .lock()
            .expect("git clone error mutex")
            .take();
        if error.is_some() || cancelled {
            let _ = fs::write(destination.join("partial.tmp"), "partial clone");
        }
        if let Some(error) = error {
            return Err(error);
        }
        let key = path_key(destination);
        self.discover
            .lock()
            .expect("git discover mutex")
            .insert(key.clone(), true);
        self.origins
            .lock()
            .expect("git origins mutex")
            .insert(key, Some(source.to_string()));
        if let Some(callback) = on_output {
            callback("Cloning into repository...\n");
        }
        Ok(())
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
}

/// Fully assembled test environment with a temporary data directory,
/// in-memory SQLite database and all cross-domain stubs.
pub struct TestEnv {
    _temp: tempfile::TempDir,
    /// Canonical temporary root; production services store canonical paths.
    root: PathBuf,
    /// Temporary `DATA_DIR`.
    pub data_dir: PathBuf,
    /// Projects facade under test.
    pub projects: Projects,
    /// Integration connections stub.
    pub connections: Arc<StubConnections>,
    /// Git operations stub.
    pub git: Arc<StubGit>,
    /// Docs hooks stub.
    pub docs: StubDocsHooks,
    /// Active tasks counter stub.
    pub active_tasks: Arc<StubActiveTasks>,
    /// Git settings validator stub (exposed for `with_sqlite` tests).
    pub git_settings: Arc<StubGitSettingsValidator>,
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
        let db =
            plangent_platform::db::sqlite::SqliteDatabase::open_in_memory().expect("open database");
        init_sqlite_schema(&db).expect("schema");
        let repo = Arc::new(SqliteProjectsRepository::new(db));
        let connections = Arc::new(StubConnections::new());
        let git = Arc::new(StubGit::new());
        let docs = StubDocsHooks::new();
        let active_tasks = Arc::new(StubActiveTasks::new());
        let git_settings = Arc::new(StubGitSettingsValidator);
        let projects = Projects::new(
            repo,
            git_settings.clone(),
            connections.clone(),
            git.clone(),
            active_tasks.clone(),
            data_dir.clone(),
        );
        Self {
            _temp: temp,
            root,
            data_dir,
            projects,
            connections,
            git,
            docs,
            active_tasks,
            git_settings,
        }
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

/// Builds a parsed remote payload for [`StubGit::register`].
pub fn git_remote(public_url: &str, host: &str, project_path: &str) -> ParsedRemote {
    ParsedRemote {
        public_url: public_url.to_string(),
        host: host.to_string(),
        project_path: project_path.to_string(),
    }
}

fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy();
    let stripped = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text.into_owned()
    };
    if cfg!(windows) {
        stripped.to_lowercase()
    } else {
        stripped
    }
}

fn normalize_project_path(path: &str) -> String {
    let trimmed = path.trim_matches('/');
    trimmed.strip_suffix(".git").unwrap_or(trimmed).to_string()
}
