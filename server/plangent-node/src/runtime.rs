//! Shared native runtime and cross-domain composition.
//!
//! One process-wide [`Runtime`] owns the only [`SqliteDatabase`] connection,
//! the configured [`SecretVault`] and the managed `data_dir`. The `Settings`,
//! `Projects` and `Integrations` facades are assembled over shared
//! repositories and bridges so Level 1 crates never depend on each other and
//! no `Arc` cycle is formed:
//!
//! - `plangent-settings` reads projects and their groups through
//!   [`ProjectSettingsLookup`];
//! - `plangent-projects` validates Git settings through [`GitSettingsValidator`]
//!   and resolves connections through [`ConnectionsLookup`];
//! - `plangent-projects` inspects and clones repositories through
//!   [`ProjectGitOperations`];
//! - `plangent-integrations` checks connection usage through
//!   [`ConnectionUsageChecker`];
//! - the temporary [`SqliteActiveTasksCounter`] queries the Node-owned `tasks`
//!   table until the `tasks` domain moves to Rust.
//!
//! The N-API class [`NativeRuntime`] opens, closes and reconfigures the single
//! runtime shared by the `NativeSettings`, `NativeProjects` and `Integrations`
//! sections.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use plangent_commands::{CommandsError, CommandsResult, ProcessTreeTerminator};
use plangent_git::{CloneRequest, Git, GitContext, GitError, Remotes, RepoPath, Repository};
use plangent_integrations::repositories::ConnectionUsageChecker;
use plangent_integrations::{IntegrationError, Integrations, IntegrationsResult};
use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::secrets::{InMemoryVault, SecretVault};
use plangent_projects::models::{
    ConnectionSummary, OutputCallback, ParsedRemote, ProjectError, ProjectKind, ProjectsResult,
};
use plangent_projects::repositories::sqlite::SqliteProjectsRepository;
use plangent_projects::repositories::{
    ActiveTasksCounter, CancellationToken, ConnectionsLookup, GitSettingsValidator,
    ProjectGitOperations, ProjectsRepository,
};
use plangent_projects::Projects;
use plangent_settings::models::{ProjectSettingsRecord, SettingsError, SettingsResult};
use plangent_settings::repositories::ProjectSettingsLookup;
use plangent_settings::Settings;
use plangent_terminals::{ProcessTree, SystemProcessTree};
use serde_json::Value;

use crate::bridge::{NativeCallResult, NativeError};
use crate::integrations::vault::{build_vault, NativeVaultConfig};

/// The assembled domains over one shared database, vault and data directory.
pub(crate) struct Runtime {
    db: SqliteDatabase,
    data_dir: PathBuf,
    external_vault: bool,
    settings: Arc<Settings>,
    projects: Arc<Projects>,
    integrations: Arc<Integrations>,
}

impl Runtime {
    /// Assembles settings, projects and integrations over one connection.
    ///
    /// `data_dir` is the root of managed service folders (`groups/`, `sources/`).
    pub(crate) fn with_database(
        db: SqliteDatabase,
        vault: Arc<dyn SecretVault>,
        external_vault: bool,
        data_dir: PathBuf,
    ) -> Result<Self, IntegrationError> {
        let projects_repo = Arc::new(SqliteProjectsRepository::new(db.clone()));
        let usage_checker = Arc::new(ConnectionUsageCheckerBridge::new(projects_repo.clone()));
        let integrations = Arc::new(Integrations::with_sqlite(
            db.clone(),
            vault.clone(),
            usage_checker,
        )?);
        let settings = Arc::new(Settings::with_sqlite(
            db.clone(),
            vault,
            Arc::new(ProjectSettingsLookupBridge::new(projects_repo.clone())),
        ));
        let projects = Arc::new(Projects::new(
            projects_repo,
            Arc::new(GitSettingsValidatorBridge),
            Arc::new(ConnectionsLookupBridge::new(integrations.clone())),
            Arc::new(ProjectGitOperationsBridge::new(Git::default())),
            Arc::new(SqliteActiveTasksCounter::new(db.clone())),
            data_dir.clone(),
        ));
        Ok(Self {
            db,
            data_dir,
            external_vault,
            settings,
            projects,
            integrations,
        })
    }

    /// Releases the shared SQLite descriptor synchronously.
    pub(crate) fn close(&self) {
        self.db.close();
    }

    pub(crate) fn settings(&self) -> Arc<Settings> {
        self.settings.clone()
    }

    pub(crate) fn projects(&self) -> Arc<Projects> {
        self.projects.clone()
    }

    pub(crate) fn integrations(&self) -> Arc<Integrations> {
        self.integrations.clone()
    }

    pub(crate) fn external_vault(&self) -> bool {
        self.external_vault
    }

    #[cfg(test)]
    pub(crate) fn database(&self) -> SqliteDatabase {
        self.db.clone()
    }

    fn rebuild_parts(&self) -> (SqliteDatabase, PathBuf) {
        (self.db.clone(), self.data_dir.clone())
    }
}

/// Process-wide state controlled by [`NativeRuntime`].
struct RuntimeSlot {
    vault: Arc<dyn SecretVault>,
    external: bool,
    runtime: Option<Arc<Runtime>>,
}

fn slot() -> &'static Mutex<RuntimeSlot> {
    static SLOT: OnceLock<Mutex<RuntimeSlot>> = OnceLock::new();
    SLOT.get_or_init(|| {
        Mutex::new(RuntimeSlot {
            vault: Arc::new(InMemoryVault::new()),
            external: false,
            runtime: None,
        })
    })
}

fn lock_slot() -> MutexGuard<'static, RuntimeSlot> {
    slot().lock().unwrap_or_else(PoisonError::into_inner)
}

/// The active runtime shared by the domain modules, when it is open.
pub(crate) fn current_runtime() -> Option<Arc<Runtime>> {
    lock_slot().runtime.clone()
}

/// N-API lifecycle owner of the single native runtime.
///
/// The instance is a handle to the process-wide runtime: opening, closing or
/// reconfiguring it affects the `Integrations`, `NativeSettings` and
/// `NativeProjects` sections, which all use the same SQLite connection and
/// secret vault.
#[napi(js_name = "NativeRuntime")]
#[derive(Default)]
pub struct NativeRuntime;

#[napi]
impl NativeRuntime {
    /// Creates a runtime handle; nothing is opened until [`Self::open`].
    #[napi(constructor)]
    pub fn new() -> Self {
        Self
    }

    /// Opens the already migrated `db_path` and stores the managed `data_dir`.
    #[napi]
    pub fn open(&self, db_path: String, data_dir: String) -> NativeCallResult {
        let db = match SqliteDatabase::open(&db_path) {
            Ok(db) => db,
            Err(error) => return NativeCallResult::failure("internal", error.to_string(), 500),
        };
        let mut slot = lock_slot();
        if let Some(previous) = slot.runtime.take() {
            previous.close();
        }
        match Runtime::with_database(
            db.clone(),
            slot.vault.clone(),
            slot.external,
            PathBuf::from(data_dir),
        ) {
            Ok(runtime) => {
                slot.runtime = Some(Arc::new(runtime));
                NativeCallResult::value(Value::Null)
            }
            Err(error) => {
                db.close();
                NativeCallResult::integration_error(error)
            }
        }
    }

    /// Releases the SQLite file handle so the database directory can be
    /// removed on Windows. Idempotent.
    #[napi]
    pub fn close(&self) {
        let runtime = lock_slot().runtime.take();
        if let Some(runtime) = runtime {
            runtime.close();
        }
    }

    /// Applies the active secret vault configuration and rebuilds the domains.
    #[napi]
    pub fn configure_vault(&self, config: NativeVaultConfig) -> NativeCallResult {
        let (vault, external) = match build_vault(config) {
            Ok(vault) => vault,
            Err(message) => return NativeCallResult::failure("validation", message, 400),
        };
        let mut slot = lock_slot();
        let previous_vault = slot.vault.clone();
        let previous_external = slot.external;
        slot.vault = vault.clone();
        slot.external = external;
        let rebuild = slot.runtime.as_ref().map(|runtime| runtime.rebuild_parts());
        if let Some((db, data_dir)) = rebuild {
            match Runtime::with_database(db, vault, external, data_dir) {
                Ok(runtime) => slot.runtime = Some(Arc::new(runtime)),
                Err(error) => {
                    slot.vault = previous_vault;
                    slot.external = previous_external;
                    return NativeCallResult::integration_error(error);
                }
            }
        }
        NativeCallResult::value(Value::Null)
    }
}

/// Project/group settings lookup backed by the shared projects repository.
struct ProjectSettingsLookupBridge {
    repo: Arc<SqliteProjectsRepository>,
}

impl ProjectSettingsLookupBridge {
    fn new(repo: Arc<SqliteProjectsRepository>) -> Self {
        Self { repo }
    }
}

impl ProjectSettingsLookup for ProjectSettingsLookupBridge {
    fn get_project_settings(&self, id: &str) -> SettingsResult<Option<ProjectSettingsRecord>> {
        let project = self.repo.get(id).map_err(|error| SettingsError::Internal {
            message: error.to_string(),
        })?;
        let Some(project) = project else {
            return Ok(None);
        };
        let git_settings = Settings::parse_stored_git_settings(&project.git_settings);
        Ok(Some(ProjectSettingsRecord {
            id: project.id,
            is_group: project.kind == ProjectKind::Group,
            group_id: project.group_id,
            git_settings,
            default_agent_id: project.default_agent_id,
        }))
    }
}

/// Process-tree termination backed by `plangent-terminals`.
pub(crate) struct ProcessTreeTerminatorBridge {
    process_tree: SystemProcessTree,
}

impl ProcessTreeTerminatorBridge {
    pub(crate) fn new() -> Self {
        Self {
            process_tree: SystemProcessTree::new(),
        }
    }
}

impl ProcessTreeTerminator for ProcessTreeTerminatorBridge {
    fn kill_process_tree(
        &self,
        pid: u32,
    ) -> Pin<Box<dyn Future<Output = CommandsResult<()>> + Send + '_>> {
        let process_tree = self.process_tree;
        Box::pin(async move {
            process_tree
                .kill_process_tree(pid)
                .await
                .map_err(|error| CommandsError::Io {
                    message: error.to_string(),
                })
        })
    }
}

/// Git settings validation backed by `plangent-settings`.
struct GitSettingsValidatorBridge;

impl GitSettingsValidator for GitSettingsValidatorBridge {
    fn validate(&self, value: &Value) -> ProjectsResult<Value> {
        let settings = Settings::validate_git_settings(value)
            .map_err(|error| ProjectError::validation(error.to_string()))?;
        serde_json::to_value(&settings).map_err(ProjectError::from)
    }
}

/// Connection lookup backed by `plangent-integrations`.
struct ConnectionsLookupBridge {
    integrations: Arc<Integrations>,
}

impl ConnectionsLookupBridge {
    fn new(integrations: Arc<Integrations>) -> Self {
        Self { integrations }
    }
}

fn integration_to_project(error: IntegrationError) -> ProjectError {
    ProjectError::Integration {
        code: error.code().to_owned(),
        message: error.to_string(),
        status: error.status(),
    }
}

impl ConnectionsLookup for ConnectionsLookupBridge {
    fn require_connection(&self, id: &str) -> ProjectsResult<()> {
        self.integrations
            .require_connection(id)
            .map(|_| ())
            .map_err(integration_to_project)
    }

    fn list_connections(&self) -> ProjectsResult<Vec<ConnectionSummary>> {
        self.integrations
            .list_connections()
            .map(|connections| {
                connections
                    .into_iter()
                    .map(|connection| ConnectionSummary {
                        id: connection.id,
                        base_url: connection.base_url,
                    })
                    .collect()
            })
            .map_err(integration_to_project)
    }
}

/// Connection usage check backed by the shared projects repository.
struct ConnectionUsageCheckerBridge {
    repo: Arc<SqliteProjectsRepository>,
}

impl ConnectionUsageCheckerBridge {
    fn new(repo: Arc<SqliteProjectsRepository>) -> Self {
        Self { repo }
    }
}

impl ConnectionUsageChecker for ConnectionUsageCheckerBridge {
    fn is_connection_in_use(&self, connection_id: &str) -> IntegrationsResult<bool> {
        self.repo
            .is_connection_in_use(connection_id)
            .map_err(|error| IntegrationError::Internal {
                message: error.to_string(),
            })
    }
}

fn project_git_error(error: GitError) -> ProjectError {
    let native: NativeError = error.into();
    ProjectError::Git {
        code: native.code,
        message: native.message,
        output: native.output,
        status: u16::try_from(native.status).unwrap_or(409),
    }
}

/// Git operations backed by `plangent-git`.
struct ProjectGitOperationsBridge {
    git: Git,
}

impl ProjectGitOperationsBridge {
    fn new(git: Git) -> Self {
        Self { git }
    }
}

#[async_trait::async_trait]
impl ProjectGitOperations for ProjectGitOperationsBridge {
    fn parse_url(&self, raw: &str) -> Option<ParsedRemote> {
        self.git
            .remotes(GitContext::new())
            .parse_url(raw)
            .ok()
            .map(|remote| ParsedRemote {
                public_url: remote.public,
                host: remote.host,
                project_path: remote.project_path,
            })
    }

    fn same_url(&self, left: &str, right: &str) -> bool {
        self.git.remotes(GitContext::new()).same_url(left, right)
    }

    async fn discover(&self, path: &Path) -> ProjectsResult<bool> {
        self.git
            .repository(GitContext::new())
            .discover(path)
            .await
            .map(|repository| repository.is_some())
            .map_err(project_git_error)
    }

    async fn origin(&self, path: &Path) -> ProjectsResult<Option<String>> {
        let repository = RepoPath::from_verified(path.to_path_buf());
        self.git
            .remotes(GitContext::new())
            .origin(&repository)
            .await
            .map_err(project_git_error)
    }

    async fn clone_repo(
        &self,
        source: &str,
        destination: &Path,
        cancel: Option<CancellationToken>,
        timeout: Duration,
        on_output: Option<OutputCallback>,
    ) -> ProjectsResult<()> {
        let mut context = GitContext::new().with_timeout(timeout);
        if let Some(callback) = on_output {
            context = context.with_progress(move |chunk: &str| callback(chunk));
        }
        if cancel.as_ref().is_some_and(|token| token.is_cancelled()) {
            context.cancel();
        }
        let watcher = cancel
            .clone()
            .filter(|token| !token.is_cancelled())
            .map(|token| {
                let context = context.clone();
                tokio::spawn(async move {
                    token.cancelled().await;
                    context.cancel();
                })
            });
        let request = CloneRequest::new(source.to_string(), destination.to_path_buf());
        let result = self.git.remotes(context).clone(request).await;
        if let Some(watcher) = watcher {
            watcher.abort();
        }
        match result {
            Ok(_) => Ok(()),
            Err(GitError::Cancelled { .. }) => Err(ProjectError::Cancelled),
            Err(error) => Err(project_git_error(error)),
        }
    }
}

/// Temporary active-task counter over the Node-owned `tasks` table.
struct SqliteActiveTasksCounter {
    db: SqliteDatabase,
}

impl SqliteActiveTasksCounter {
    fn new(db: SqliteDatabase) -> Self {
        Self { db }
    }
}

impl ActiveTasksCounter for SqliteActiveTasksCounter {
    fn count_active_by_project(&self) -> ProjectsResult<HashMap<String, u64>> {
        self.db
            .with_connection(|connection| {
                let mut statement = connection.prepare(
                    "SELECT project_id, COUNT(*) FROM tasks \
                     WHERE status <> 'done' AND parent_task_id IS NULL GROUP BY project_id",
                )?;
                let rows = statement.query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })?;
                let mut counts = HashMap::new();
                for row in rows {
                    let (project_id, count) = row?;
                    counts.insert(project_id, u64::try_from(count).unwrap_or(0));
                }
                Ok(counts)
            })
            .map_err(|error| ProjectError::Internal {
                message: error.to_string(),
            })
    }

    fn active_multitasks_for_project(
        &self,
        project_id: &str,
    ) -> ProjectsResult<Vec<(String, String)>> {
        self.db
            .with_connection(|connection| {
                let mut statement = connection.prepare(
                    "SELECT p.id, p.key FROM multitask_repos mr \
                     JOIN tasks p ON p.id = mr.parent_task_id \
                     WHERE mr.project_id = ?1 AND p.status <> 'done' \
                     GROUP BY p.id, p.key \
                     ORDER BY MIN(p.created_at), MIN(p.rowid)",
                )?;
                let rows = statement.query_map([project_id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
                let mut multitasks = Vec::new();
                for row in rows {
                    multitasks.push(row?);
                }
                Ok(multitasks)
            })
            .map_err(|error| ProjectError::Internal {
                message: error.to_string(),
            })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::Command;

    use plangent_projects::models::CreateFromFolderOptions;
    use plangent_settings::models::{AgentChoiceInput, AgentPurpose, SettingSource};
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;
    use crate::projects::docs_hooks::PrevalidatedDocsHooks;
    use crate::settings::SettingsModule;

    struct TestApp {
        temp: TempDir,
        runtime: Runtime,
    }

    impl TestApp {
        fn new() -> Self {
            let temp = tempfile::tempdir().expect("temp dir");
            let data_dir = temp.path().join("data");
            fs::create_dir_all(&data_dir).expect("data dir");
            let db_path = temp.path().join("plangent.db");
            let db = SqliteDatabase::open(&db_path).expect("open db");
            Integrations::init_sqlite_schema(&db).expect("integrations schema");
            Settings::init_sqlite_schema(&db).expect("settings schema");
            Projects::init_sqlite_schema(&db).expect("projects schema");
            db.with_connection(|connection| {
                connection.execute_batch(
                    "CREATE TABLE tasks (\
                     id TEXT PRIMARY KEY, \
                     project_id TEXT NOT NULL, \
                     key TEXT NOT NULL DEFAULT '', \
                     status TEXT NOT NULL, \
                     parent_task_id TEXT, \
                     created_at TEXT NOT NULL DEFAULT (datetime('now'))\
                     );\
                     CREATE TABLE multitask_repos (\
                     id TEXT PRIMARY KEY, \
                     parent_task_id TEXT NOT NULL, \
                     child_task_id TEXT NOT NULL, \
                     project_id TEXT NOT NULL\
                     );",
                )?;
                Ok(())
            })
            .expect("tasks tables");
            let runtime =
                Runtime::with_database(db, Arc::new(InMemoryVault::new()), false, data_dir)
                    .expect("runtime");
            Self { temp, runtime }
        }

        fn folder(&self, name: &str) -> String {
            let path = self.temp.path().join("folders").join(name);
            fs::create_dir_all(&path).expect("folder");
            path.to_string_lossy().into_owned()
        }
    }

    impl Drop for TestApp {
        fn drop(&mut self) {
            self.runtime.close();
        }
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        runtime.block_on(future)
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

    #[test]
    fn settings_read_effective_git_settings_and_agents_from_projects() {
        let app = TestApp::new();
        let settings = app.runtime.settings();
        let projects = app.runtime.projects();
        let docs = PrevalidatedDocsHooks::new(None);
        let folder = app.folder("project");
        let group = projects
            .create_project(
                &json!({
                    "kind": "group",
                    "name": "Group",
                    "default_agent_id": "group-default",
                    "git_settings": {
                        "git_agent_id": "group-git",
                        "git_agent_model": "group-model",
                        "git_agent_effort": "high",
                        "base_branch": "group-main"
                    }
                }),
                &docs,
            )
            .expect("group");
        let project = projects
            .create_project(
                &json!({
                    "name": "Project",
                    "repo_path": folder,
                    "group_id": group.id,
                    "git_settings": {
                        "review_agent_id": "project-review",
                        "fixer_agent_id": "project-fixer",
                        "fixer_agent_model": "fixer-model",
                        "fixer_agent_policy": "ask",
                        "base_branch": "develop"
                    }
                }),
                &docs,
            )
            .expect("project");
        settings
            .save_global_git_settings(&json!({
                "base_branch": "global-main",
                "mr_squash": true,
                "orchestrator_enabled": true,
                "orchestrator_agent_id": "global-orch",
                "orchestrator_agent_model": "global-orch-model",
                "orchestrator_agent_effort": "low"
            }))
            .expect("global settings");

        let effective = settings
            .effective_git_settings(&project.id)
            .expect("effective settings");
        assert_eq!(effective.values.base_branch, "develop");
        assert_eq!(effective.sources["base_branch"], SettingSource::Project);
        assert_eq!(effective.values.git_agent_id, "group-git");
        assert_eq!(effective.sources["git_agent_id"], SettingSource::Group);
        assert!(effective.values.mr_squash);
        assert_eq!(effective.sources["mr_squash"], SettingSource::Global);
        assert_eq!(effective.values.finish_scenario, "nothing");
        assert_eq!(effective.sources["finish_scenario"], SettingSource::Default);
        assert_eq!(effective.sources["mr_reviewers"], SettingSource::Default);

        let group_own = settings
            .effective_git_settings(&group.id)
            .expect("group settings");
        assert_eq!(group_own.values.base_branch, "global-main");
        assert_eq!(group_own.sources["base_branch"], SettingSource::Global);

        let git_agent = settings.git_agent(&project.id).expect("git agent");
        assert_eq!(git_agent.agent_id, "group-git");
        assert_eq!(git_agent.model, "group-model");
        assert_eq!(git_agent.effort, "high");

        let orchestrator = settings
            .orchestrator_agent(&project.id, None)
            .expect("orchestrator agent");
        assert_eq!(orchestrator.agent_id, "global-orch");
        assert_eq!(orchestrator.model, "global-orch-model");
        assert_eq!(orchestrator.effort, "low");
        let fixer = settings
            .fixer_agent(&project.id, None)
            .expect("fixer agent");
        assert_eq!(fixer.agent_id, "project-fixer");
        assert_eq!(fixer.model, "fixer-model");
        assert_eq!(effective.values.fixer_agent_policy, "ask");

        let choice = settings
            .resolve_agent_choice(
                &project.id,
                AgentChoiceInput {
                    purpose: Some(AgentPurpose::Orchestrator),
                    ..AgentChoiceInput::default()
                },
            )
            .expect("agent choice");
        assert_eq!(choice.agent_id, "global-orch");

        let fallback = settings
            .resolve_agent_choice(&project.id, AgentChoiceInput::default())
            .expect("group default");
        assert_eq!(fallback.agent_id, "group-default");
    }

    #[test]
    fn projects_validate_git_settings_through_settings() {
        let app = TestApp::new();
        let projects = app.runtime.projects();
        let docs = PrevalidatedDocsHooks::new(None);
        let project = projects
            .create_project(
                &json!({
                    "name": "Validated",
                    "repo_path": app.folder("validated"),
                    "git_settings": {
                        "auto_review": true,
                        "base_branch": "main",
                        "branch_template": "legacy"
                    }
                }),
                &docs,
            )
            .expect("create project");
        assert_eq!(
            project.git_settings,
            json!({ "auto_review": true, "base_branch": "main" })
        );

        let invalid = projects
            .create_project(
                &json!({
                    "name": "Invalid",
                    "repo_path": app.folder("invalid"),
                    "git_settings": { "commit_pattern": "[" }
                }),
                &docs,
            )
            .expect_err("invalid pattern");
        assert!(matches!(invalid, ProjectError::Validation { .. }));

        let unknown = projects
            .update_project(
                &project.id,
                &json!({ "git_settings": { "unknown": true } }),
                &docs,
            )
            .expect_err("unknown setting");
        assert!(matches!(unknown, ProjectError::Validation { .. }));
        assert_eq!(unknown.to_string(), "Unknown git setting: unknown");
        assert_eq!(
            projects
                .get_project(&project.id)
                .expect("get")
                .expect("row")
                .git_settings,
            project.git_settings
        );

        let updated = projects
            .update_project(
                &project.id,
                &json!({ "git_settings": { "auto_review": false } }),
                &docs,
            )
            .expect("update")
            .expect("row");
        assert_eq!(updated.git_settings, json!({ "auto_review": false }));
    }

    #[test]
    fn deleting_a_connection_in_use_is_blocked_by_projects() {
        let app = TestApp::new();
        let integrations = app.runtime.integrations();
        let projects = app.runtime.projects();
        let docs = PrevalidatedDocsHooks::new(None);
        let connection = integrations
            .save_connection(
                json!({
                    "name": "Git hosting",
                    "base_url": "https://git.example",
                    "auth_strategy": "basic",
                    "auth_config": { "check_path": "/api/v4/user" }
                }),
                None,
            )
            .expect("connection");
        let free = integrations
            .save_connection(
                json!({
                    "name": "Free",
                    "base_url": "https://free.example",
                    "auth_strategy": "basic",
                    "auth_config": { "check_path": "/api/v4/user" }
                }),
                None,
            )
            .expect("free connection");
        let project = projects
            .create_project(
                &json!({
                    "name": "Project",
                    "repo_path": app.folder("project"),
                    "connection_id": connection.id
                }),
                &docs,
            )
            .expect("project");
        assert!(projects
            .is_connection_in_use(&connection.id)
            .expect("usage check"));
        let blocked = integrations
            .delete_connection(&connection.id)
            .expect_err("connection is used");
        assert!(matches!(blocked, IntegrationError::InUse { .. }));
        assert!(integrations
            .get_connection(&connection.id)
            .expect("get")
            .is_some());
        integrations
            .delete_connection(&free.id)
            .expect("unused connection deleted");
        assert!(projects
            .delete_project(&project.id, &docs)
            .expect("delete project"));
        integrations
            .delete_connection(&connection.id)
            .expect("released connection deleted");
        assert!(!projects
            .is_connection_in_use(&connection.id)
            .expect("usage check"));
    }

    #[test]
    fn inspect_and_create_from_folder_use_real_git_and_integrations() {
        let app = TestApp::new();
        let integrations = app.runtime.integrations();
        let projects = app.runtime.projects();
        let docs = PrevalidatedDocsHooks::new(None);
        let connection = integrations
            .save_connection(
                json!({
                    "name": "Git hosting",
                    "base_url": "https://git.example",
                    "auth_strategy": "basic",
                    "auth_config": { "check_path": "/api/v4/user" }
                }),
                None,
            )
            .expect("connection");
        let root = app.temp.path().join("git");
        fs::create_dir_all(&root).expect("git root");
        let source = root.join("source");
        fs::create_dir_all(&source).expect("source folder");
        run_git(&source, &["init", "-b", "main"]);
        run_git(&source, &["config", "user.name", "Human"]);
        run_git(&source, &["config", "user.email", "human@example.invalid"]);
        fs::write(source.join("file.txt"), "initial").expect("write file");
        run_git(&source, &["add", "file.txt"]);
        run_git(
            &source,
            &["-c", "commit.gpgsign=false", "commit", "-m", "initial"],
        );
        run_git(
            &source,
            &[
                "remote",
                "add",
                "origin",
                "https://git.example/team/app.git",
            ],
        );

        let editing = app.temp.path().join("plain");
        fs::create_dir_all(&editing).expect("plain folder");
        let source_text = source.to_string_lossy().into_owned();
        let editing_text = editing.to_string_lossy().into_owned();
        let clone_destination = root.join("clone");
        let clone_destination_text = clone_destination.to_string_lossy().into_owned();
        let existing = root.join("existing");
        let existing_text = existing.to_string_lossy().into_owned();

        block_on(async {
            let plain = projects
                .inspect_project_git(&editing_text)
                .await
                .expect("inspect plain folder");
            assert!(!plain.repository);
            assert!(plain.clone_url.is_empty());
            assert!(plain.connection_id.is_none());

            let preview = projects
                .inspect_project_git(&source_text)
                .await
                .expect("inspect repository");
            assert!(preview.repository);
            assert_eq!(preview.clone_url, "https://git.example/team/app.git");
            assert_eq!(preview.host_project_path, "team/app");
            assert_eq!(
                preview.connection_id.as_deref(),
                Some(connection.id.as_str())
            );

            let connected = projects
                .create_project_from_folder(
                    &json!({ "name": "Connected", "repo_path": source_text }),
                    CreateFromFolderOptions::default(),
                    &docs,
                    None,
                    None,
                )
                .await
                .expect("connect existing folder");
            assert_eq!(connected.clone_url, "https://git.example/team/app.git");
            assert_eq!(connected.host_project_path, "team/app");
            assert_eq!(
                connected.connection_id.as_deref(),
                Some(connection.id.as_str())
            );

            let clone_input = json!({
                "name": "Cloned",
                "repo_path": clone_destination_text,
                "clone_url": source_text
            });
            let cloned = projects
                .create_project_from_folder(
                    &clone_input,
                    CreateFromFolderOptions {
                        clone: true,
                        reuse_existing: false,
                        timeout_ms: None,
                    },
                    &docs,
                    None,
                    None,
                )
                .await
                .expect("clone project");
            assert_eq!(cloned.name, "Cloned");
            assert_eq!(
                fs::read_to_string(Path::new(&cloned.repo_path).join("file.txt"))
                    .expect("cloned file"),
                "initial"
            );

            run_git(&root, &["clone", &source_text, &existing_text]);
            let existing_input = json!({
                "name": "Existing",
                "repo_path": existing_text,
                "clone_url": source_text
            });
            let existing_error = projects
                .create_project_from_folder(
                    &existing_input,
                    CreateFromFolderOptions {
                        clone: true,
                        ..Default::default()
                    },
                    &docs,
                    None,
                    None,
                )
                .await
                .expect_err("existing clone needs confirmation");
            assert_eq!(existing_error.code(), "reuse_existing");
            let reused = projects
                .create_project_from_folder(
                    &existing_input,
                    CreateFromFolderOptions {
                        clone: true,
                        reuse_existing: true,
                        timeout_ms: None,
                    },
                    &docs,
                    None,
                    None,
                )
                .await
                .expect("reuse existing clone");
            assert_eq!(reused.name, "Existing");
        });
    }

    #[test]
    fn git_errors_keep_status_and_kind_across_the_bridge() {
        let unavailable = project_git_error(GitError::GitUnavailable {
            message: "git missing".into(),
        });
        assert_eq!(unavailable.code(), "git_unavailable");
        assert_eq!(unavailable.status(), 500);
        let native: NativeError = unavailable.into();
        assert_eq!(native.status, 500);
        let details: serde_json::Value =
            serde_json::from_str(native.details.as_deref().expect("details"))
                .expect("valid details JSON");
        assert_eq!(details["kind"], serde_json::json!("git"));

        let not_repository = project_git_error(GitError::NotRepository);
        assert_eq!(not_repository.code(), "not_repository");
        assert_eq!(not_repository.status(), 400);
        let native: NativeError = not_repository.into();
        assert_eq!(native.status, 400);
        let details: serde_json::Value =
            serde_json::from_str(native.details.as_deref().expect("details"))
                .expect("valid details JSON");
        assert_eq!(details["kind"], serde_json::json!("git"));
    }

    #[test]
    fn timed_out_clone_rolls_back_the_created_folder() {
        let app = TestApp::new();
        let projects = app.runtime.projects();
        let docs = PrevalidatedDocsHooks::new(None);
        let root = app.temp.path().join("clone-timeout");
        fs::create_dir_all(&root).expect("root");
        let source = root.join("source");
        fs::create_dir_all(&source).expect("source folder");
        run_git(&source, &["init", "-b", "main"]);
        run_git(&source, &["config", "user.name", "Human"]);
        run_git(&source, &["config", "user.email", "human@example.invalid"]);
        fs::write(source.join("file.txt"), "initial").expect("write file");
        run_git(&source, &["add", "file.txt"]);
        run_git(
            &source,
            &["-c", "commit.gpgsign=false", "commit", "-m", "initial"],
        );
        let destination = root.join("cloned");
        let destination_text = destination.to_string_lossy().into_owned();
        let source_text = source.to_string_lossy().into_owned();

        block_on(async {
            let error = projects
                .create_project_from_folder(
                    &json!({
                        "name": "Cloned",
                        "repo_path": destination_text,
                        "clone_url": source_text,
                    }),
                    CreateFromFolderOptions {
                        clone: true,
                        reuse_existing: false,
                        timeout_ms: Some(0),
                    },
                    &docs,
                    None,
                    None,
                )
                .await
                .expect_err("clone must time out");
            assert_eq!(error.code(), "timeout");
        });
        assert!(
            !destination.exists(),
            "timed-out clone folder must be removed"
        );
        assert!(projects.list_projects(None).unwrap().is_empty());
    }

    #[test]
    fn active_task_counter_excludes_children_and_lists_open_multitask_participation() {
        let app = TestApp::new();
        let projects = app.runtime.projects();
        let docs = PrevalidatedDocsHooks::new(None);
        let group = projects
            .create_project(&json!({ "kind": "group", "name": "Group" }), &docs)
            .expect("group");
        let repo = projects
            .create_project(
                &json!({
                    "name": "Repo",
                    "group_id": group.id,
                    "repo_path": app.folder("repo"),
                }),
                &docs,
            )
            .expect("repo");
        let db = app.runtime.database();
        db.with_connection(|connection| {
            connection.execute_batch(&format!(
                "INSERT INTO tasks (id, project_id, key, status) \
                 VALUES ('parent', '{}', 'M-1', 'open'), ('group-task', '{}', 'G-1', 'open'); \
                 INSERT INTO tasks (id, project_id, key, status, parent_task_id) \
                 VALUES ('child', '{}', 'R-1', 'open', 'parent'); \
                 INSERT INTO multitask_repos (id, parent_task_id, child_task_id, project_id) \
                 VALUES ('mr', 'parent', 'child', '{}');",
                group.id, group.id, repo.id, repo.id
            ))?;
            Ok(())
        })
        .expect("seed tasks");
        let counter = SqliteActiveTasksCounter::new(db);
        let counts = counter.count_active_by_project().expect("counts");
        assert_eq!(counts.get(&repo.id).copied(), None);
        assert_eq!(counts.get(&group.id).copied(), Some(2));
        assert_eq!(
            counter
                .active_multitasks_for_project(&repo.id)
                .expect("active multitasks"),
            vec![("parent".to_string(), "M-1".to_string())]
        );
        assert!(counter
            .active_multitasks_for_project(&group.id)
            .expect("group participation")
            .is_empty());
    }

    #[test]
    fn native_runtime_close_releases_the_shared_sqlite_file() {
        struct CloseOnDrop;
        impl Drop for CloseOnDrop {
            fn drop(&mut self) {
                NativeRuntime::new().close();
            }
        }

        let temp = tempfile::tempdir().expect("temp dir");
        let db_dir = temp.path().join("db");
        fs::create_dir_all(&db_dir).expect("db dir");
        let db_path = db_dir.join("plangent.db");
        let data_dir = temp.path().join("data");
        fs::create_dir_all(&data_dir).expect("data dir");
        let runtime = NativeRuntime::new();
        let _close = CloseOnDrop;
        let opened = runtime.open(
            db_path.to_string_lossy().into_owned(),
            data_dir.to_string_lossy().into_owned(),
        );
        assert!(
            opened.ok,
            "open failed: {:?}",
            opened.error.map(|error| error.message)
        );

        let configured = runtime.configure_vault(NativeVaultConfig {
            kind: "dev-file".into(),
            data_dir: Some(data_dir.to_string_lossy().into_owned()),
            key: None,
            callbacks: None,
        });
        assert!(
            configured.ok,
            "configureVault failed: {:?}",
            configured.error.map(|error| error.message)
        );

        {
            let current = current_runtime().expect("runtime is open");
            let db = current.database();
            Integrations::init_sqlite_schema(&db).expect("integrations schema");
            Settings::init_sqlite_schema(&db).expect("settings schema");
            Projects::init_sqlite_schema(&db).expect("projects schema");
            current
                .settings()
                .write_setting("improvement-notes", "note")
                .expect("write setting");
            assert_eq!(
                current
                    .settings()
                    .read_setting("improvement-notes")
                    .expect("read setting")
                    .value,
                "note"
            );
        }

        runtime.close();
        assert!(current_runtime().is_none(), "runtime must be closed");
        fs::remove_dir_all(&db_dir).expect("database folder must be removable after close");
        runtime.close();

        let settings = SettingsModule::new();
        let result = settings.read_setting("improvement-notes".into());
        assert!(!result.ok);
        assert_eq!(result.error.expect("error").code, "internal");
    }
}
