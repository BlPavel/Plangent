//! Shared native runtime and cross-domain composition.
//!
//! One process-wide [`Runtime`] owns the only [`SqliteDatabase`] connection,
//! the configured [`SecretVault`] and the managed `data_dir`. The `Settings`,
//! `Projects` and `Integrations` facades are assembled over shared
//! repositories and remain at the composition boundary:
//!
//! - `plangent-projects` uses the direct `plangent-git` and
//!   `plangent-integrations` facades;
//! - `plangent-settings` reads projects and their groups directly through
//!   `plangent-projects`;
//! - cross-domain mutations (connection deletion, project writes with validated
//!   Git settings, agent catalog mutations) are orchestrated by the Level 3
//!   `plangent-workflows` services;
//! - the temporary [`SqliteActiveTasksCounter`] queries the Node-owned `tasks`
//!   table until the `tasks` domain moves to Rust.
//!
//! The N-API class [`NativeRuntime`] opens, closes and reconfigures the single
//! runtime shared by the `NativeSettings`, `NativeProjects`, `Integrations`
//! and `NativeWorkflows` sections.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use plangent_agent_instructions::AgentInstructions;
use plangent_agents::models::AgentsResult;
use plangent_agents::repositories::ReviewSessionCleaner;
use plangent_agents::Agents;
use plangent_assistant::Assistant;
use plangent_chat::ChatService;
use plangent_git::Git;
use plangent_integrations::{IntegrationError, Integrations};
use plangent_platform::db::sqlite::{SqliteDatabase, SqliteTransaction};
use plangent_platform::db::DbError;
use plangent_platform::secrets::{InMemoryVault, SecretVault};
use plangent_projects::models::{ProjectError, ProjectsResult};
use plangent_projects::repositories::ActiveTasksCounter;
use plangent_projects::Projects;
use plangent_settings::Settings;
use plangent_workflows::{
    AgentWorkflows, AssistantWorkflows, ConnectionWorkflows, InstructionWorkflows,
    LibraryProposalApplyContext, LibraryProposalBridge, ProjectWorkflows, WorkflowError,
    WorkflowResult, WorkspaceRootsLookup,
};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::bridge::NativeCallResult;
use crate::integrations::vault::{build_vault, NativeVaultConfig};

/// The assembled domains over one shared database, vault and data directory.
pub(crate) struct Runtime {
    db: SqliteDatabase,
    data_dir: PathBuf,
    help_dir: PathBuf,
    external_vault: bool,
    settings: Arc<Settings>,
    projects: Arc<Projects>,
    integrations: Arc<Integrations>,
    agents: Arc<Agents>,
    chat: Arc<ChatService>,
    assistant: Arc<Assistant>,
    instructions: Arc<InstructionWorkflows>,
    assistant_workflows: Arc<AssistantWorkflows>,
    connections: Arc<ConnectionWorkflows>,
    project_workflows: Arc<ProjectWorkflows>,
    agent_workflows: Arc<AgentWorkflows>,
}

/// Resolves the bundled `help/` knowledge base directory.
fn default_help_dir() -> PathBuf {
    if let Some(value) = std::env::var_os("PLANGENT_HELP_DIR") {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    let from_manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("help");
    if from_manifest.join("index.json").is_file() {
        return from_manifest;
    }
    let from_cwd = PathBuf::from("help");
    if from_cwd.join("index.json").is_file() {
        return from_cwd;
    }
    from_manifest
}

impl Runtime {
    /// Assembles settings, projects, integrations and agents over one
    /// connection.
    ///
    /// `data_dir` is the root of managed service folders (`groups/`, `sources/`,
    /// `agent-cli/`, `adapters/`).
    #[cfg(test)]
    pub(crate) fn with_database(
        db: SqliteDatabase,
        vault: Arc<dyn SecretVault>,
        external_vault: bool,
        data_dir: PathBuf,
    ) -> Result<Self, IntegrationError> {
        Self::with_database_parts(db, vault, external_vault, data_dir, None)
    }

    fn with_database_parts(
        db: SqliteDatabase,
        vault: Arc<dyn SecretVault>,
        external_vault: bool,
        data_dir: PathBuf,
        help_dir: Option<PathBuf>,
    ) -> Result<Self, IntegrationError> {
        let help_dir = help_dir.unwrap_or_else(default_help_dir);
        let integrations = Arc::new(Integrations::with_sqlite(db.clone(), vault.clone())?);
        let projects = Arc::new(Projects::with_sqlite(
            db.clone(),
            integrations.clone(),
            Git::default(),
            Arc::new(SqliteActiveTasksCounter::new(db.clone())),
            data_dir.clone(),
        ));
        let settings = Arc::new(Settings::with_sqlite(db.clone(), vault, projects.clone()));
        let review_cleaner = Arc::new(ReviewSessionCleanerBridge::new(db.clone()));
        let agents = Arc::new(Agents::with_sqlite(
            db.clone(),
            settings.clone(),
            review_cleaner,
            None,
            std::env::vars().collect(),
            data_dir.clone(),
        ));
        let commands = crate::commands::shared_commands();
        let chat = Arc::new(ChatService::new(
            agents.clone(),
            commands.clone(),
            settings.clone(),
            projects.clone(),
            crate::chat::resolver(),
            crate::chat::config(),
        ));
        for context in crate::chat::contexts() {
            let _ = chat.register_context(context);
        }
        chat.set_event_sink(crate::chat::event_sink());
        chat.set_tool_recognizer(crate::chat::recognizer());
        agents.configure_host_callbacks(chat.agent_bridge());
        let agent_instructions = Arc::new(AgentInstructions::new(Git::default()));
        let workspaces: Arc<dyn WorkspaceRootsLookup> =
            Arc::new(SqliteWorkspaceRootsLookup::new(db.clone()));
        let proposals: Arc<dyn LibraryProposalBridge> =
            Arc::new(SqliteLibraryProposalBridge::new(db.clone()));
        let instructions = Arc::new(InstructionWorkflows::new(
            db.clone(),
            settings.clone(),
            projects.clone(),
            agent_instructions,
            workspaces,
            proposals,
        ));
        let assistant = Arc::new(Assistant::with_sqlite(
            db.clone(),
            chat.clone(),
            settings.clone(),
            projects.clone(),
            help_dir.clone(),
            data_dir.join("assistant"),
        ));
        let _ = chat.register_context(assistant.chat_context(crate::assistant::mcp_provider()));
        let assistant_workflows = Arc::new(AssistantWorkflows::new(
            db.clone(),
            assistant.clone(),
            settings.clone(),
            projects.clone(),
            agents.clone(),
            instructions.clone(),
        ));
        let connections = Arc::new(ConnectionWorkflows::new(
            db.clone(),
            integrations.clone(),
            projects.clone(),
        ));
        let project_workflows = Arc::new(ProjectWorkflows::new(
            projects.clone(),
            settings.clone(),
            instructions.clone(),
        ));
        let agent_workflows = Arc::new(AgentWorkflows::new(
            settings.clone(),
            agents.clone(),
            projects.clone(),
            instructions.clone(),
        ));
        Ok(Self {
            db,
            data_dir,
            help_dir,
            external_vault,
            settings,
            projects,
            integrations,
            agents,
            chat,
            assistant,
            instructions,
            assistant_workflows,
            connections,
            project_workflows,
            agent_workflows,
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

    pub(crate) fn agents(&self) -> Arc<Agents> {
        self.agents.clone()
    }

    pub(crate) fn chat(&self) -> Arc<ChatService> {
        self.chat.clone()
    }

    pub(crate) fn assistant(&self) -> Arc<Assistant> {
        self.assistant.clone()
    }

    pub(crate) fn instructions(&self) -> Arc<InstructionWorkflows> {
        self.instructions.clone()
    }

    pub(crate) fn assistant_workflows(&self) -> Arc<AssistantWorkflows> {
        self.assistant_workflows.clone()
    }

    pub(crate) fn connections(&self) -> Arc<ConnectionWorkflows> {
        self.connections.clone()
    }

    pub(crate) fn project_workflows(&self) -> Arc<ProjectWorkflows> {
        self.project_workflows.clone()
    }

    pub(crate) fn agent_workflows(&self) -> Arc<AgentWorkflows> {
        self.agent_workflows.clone()
    }

    pub(crate) fn external_vault(&self) -> bool {
        self.external_vault
    }

    #[cfg(test)]
    pub(crate) fn database(&self) -> SqliteDatabase {
        self.db.clone()
    }

    fn rebuild_parts(&self) -> (SqliteDatabase, PathBuf, PathBuf) {
        (
            self.db.clone(),
            self.data_dir.clone(),
            self.help_dir.clone(),
        )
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
    pub fn open(
        &self,
        db_path: String,
        data_dir: String,
        help_dir: Option<String>,
    ) -> NativeCallResult {
        let db = match SqliteDatabase::open(&db_path) {
            Ok(db) => db,
            Err(error) => return NativeCallResult::failure("internal", error.to_string(), 500),
        };
        let mut slot = lock_slot();
        if let Some(previous) = slot.runtime.take() {
            previous.close();
        }
        match Runtime::with_database_parts(
            db.clone(),
            slot.vault.clone(),
            slot.external,
            PathBuf::from(data_dir),
            help_dir.map(PathBuf::from),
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
        if let Some((db, data_dir, help_dir)) = rebuild {
            match Runtime::with_database_parts(db, vault, external, data_dir, Some(help_dir)) {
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

/// Temporary review session reference cleanup over the shared database.
struct ReviewSessionCleanerBridge {
    db: SqliteDatabase,
}

impl ReviewSessionCleanerBridge {
    fn new(db: SqliteDatabase) -> Self {
        Self { db }
    }
}

impl ReviewSessionCleaner for ReviewSessionCleanerBridge {
    fn clear_session_reference(&self, session_id: &str) -> AgentsResult<()> {
        self.db.with_connection(|conn| {
            let exists: i64 = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'code_review_round')",
                (),
                |row| row.get(0),
            )?;
            if exists != 0 {
                conn.execute(
                    "UPDATE code_review_round SET session_id = NULL WHERE session_id = ?1",
                    (session_id,),
                )?;
            }
            Ok(())
        })?;
        Ok(())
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

    fn active_multitasks_for_project_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        project_id: &str,
    ) -> ProjectsResult<Vec<(String, String)>> {
        let result: Result<Vec<(String, String)>, DbError> = (|| {
            let mut statement = tx.conn().prepare(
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
        })();
        result.map_err(|error| ProjectError::Internal {
            message: error.to_string(),
        })
    }
}

/// Active task/worktree folders of a project from the Node-owned `workspaces`
/// table until the `workspaces` domain moves to Level 2.
struct SqliteWorkspaceRootsLookup {
    db: SqliteDatabase,
}

impl SqliteWorkspaceRootsLookup {
    fn new(db: SqliteDatabase) -> Self {
        Self { db }
    }
}

impl WorkspaceRootsLookup for SqliteWorkspaceRootsLookup {
    fn list_workspace_roots(&self, project_id: &str) -> WorkflowResult<Vec<PathBuf>> {
        let paths = self.db.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT path FROM workspaces \
                 WHERE project_id = ?1 AND status <> 'removed' \
                 ORDER BY created_at",
            )?;
            let rows = statement.query_map([project_id], |row| row.get::<_, String>(0))?;
            let mut paths = Vec::new();
            for row in rows {
                paths.push(row?);
            }
            Ok(paths)
        })?;
        Ok(paths
            .into_iter()
            .map(PathBuf::from)
            .filter(|root| root.join(".git").exists())
            .collect())
    }
}

/// Transactional library proposal access over the Node-owned
/// `library_proposals` table. Every method uses the supplied transaction and
/// never acquires the database mutex again.
struct SqliteLibraryProposalBridge {
    _db: SqliteDatabase,
}

impl SqliteLibraryProposalBridge {
    fn new(db: SqliteDatabase) -> Self {
        Self { _db: db }
    }
}

fn proposal_sql_error(error: rusqlite::Error) -> WorkflowError {
    WorkflowError::Internal {
        message: error.to_string(),
    }
}

impl LibraryProposalBridge for SqliteLibraryProposalBridge {
    fn load_for_apply_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        proposal_id: &str,
    ) -> WorkflowResult<LibraryProposalApplyContext> {
        let row = tx
            .conn()
            .query_row(
                "SELECT project_id, status, data FROM library_proposals WHERE id = ?1",
                params![proposal_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(proposal_sql_error)?;
        let Some((project_id, status, data)) = row else {
            return Err(WorkflowError::NotFound {
                message: "Proposal not found".to_string(),
            });
        };
        if status != "pending" {
            return Err(WorkflowError::conflict(format!("Proposal is {status}")));
        }
        let mut value: Value =
            serde_json::from_str(&data).map_err(|error| WorkflowError::Internal {
                message: error.to_string(),
            })?;
        if let Value::Object(map) = &mut value {
            map.entry("project_id".to_string())
                .or_insert_with(|| json!(project_id));
        }
        serde_json::from_value(value).map_err(|error| WorkflowError::Internal {
            message: format!("Invalid library proposal data: {error}"),
        })
    }

    fn mark_stale_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        proposal_id: &str,
    ) -> WorkflowResult<()> {
        tx.conn()
            .execute(
                "UPDATE library_proposals \
                 SET status = 'stale', updated_at = datetime('now') WHERE id = ?1",
                params![proposal_id],
            )
            .map_err(proposal_sql_error)?;
        Ok(())
    }

    fn mark_applied_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        proposal_id: &str,
        applied_item_id: &str,
    ) -> WorkflowResult<()> {
        tx.conn()
            .execute(
                "UPDATE library_proposals \
                 SET status = 'applied', applied_item_id = ?2, updated_at = datetime('now') \
                 WHERE id = ?1",
                params![proposal_id, applied_item_id],
            )
            .map_err(proposal_sql_error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::process::Command;
    use std::time::Duration;

    use plangent_agents::models::{AgentSessionRecord, CreateSessionInput, TurnLaunchContext};
    use plangent_chat::models::{
        ChatError, ChatProfile, ChatResult, DiscussionMode, DynamicTurnContext, FileAccessMode,
        PolicyMode, PromptGuidanceFlags, SendPromptOptions, TurnContextRequest, TurnEndBehavior,
    };
    use plangent_chat::ports::ChatContext;
    use plangent_commands::WriteScopeRule;
    use plangent_projects::models::CreateFromFolderOptions;
    use plangent_settings::models::{
        AgentChoiceInput, AgentInput, AgentPatch, AgentPurpose, SettingSource,
    };
    use serde_json::json;
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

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
            plangent_agents::repositories::sqlite::init_sqlite_schema(&db).expect("agents schema");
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
                     );\
                     CREATE TABLE code_review_round (\
                     id TEXT PRIMARY KEY, \
                     review_id TEXT NOT NULL, \
                     n INTEGER NOT NULL, \
                     snapshot_tree TEXT, \
                     session_id TEXT\
                     );\
                     CREATE TABLE IF NOT EXISTS workspaces (\
                     id TEXT PRIMARY KEY, \
                     project_id TEXT NOT NULL, \
                     path TEXT NOT NULL, \
                     status TEXT NOT NULL, \
                     created_at TEXT NOT NULL DEFAULT (datetime('now'))\
                     );",
                )?;
                Ok(())
            })
            .expect("test tables");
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

    fn mock_adapter_script() -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("plangent-agents")
            .join("tests")
            .join("support")
            .join("mock_acp_agent.cjs");
        fs::canonicalize(&path)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned()
    }

    struct RuntimeTestContext {
        cwd: PathBuf,
    }

    #[async_trait::async_trait]
    impl ChatContext for RuntimeTestContext {
        fn key(&self) -> &str {
            "runtime-test"
        }

        fn profile(&self, _session: &AgentSessionRecord) -> ChatResult<ChatProfile> {
            Ok(ChatProfile {
                policy_mode: PolicyMode::FixedReadOnly,
                discussion_mode: DiscussionMode::Never,
                ignore_readonly_preferred_mode: false,
                auto_title: false,
                allow_agent_switch: false,
                allow_git_for_turn: false,
                allow_shell_commands: false,
                file_access: FileAccessMode::None,
                write_scope: WriteScopeRule::Standard,
                require_verified_fs_interception: false,
                idle_policy: plangent_agents::models::SessionIdlePolicy::default(),
                turn_end: TurnEndBehavior {
                    status: "ready".to_string(),
                    reason: String::new(),
                    readonly_reason: String::new(),
                },
                recover_unexplained_routing: false,
                slash_commands: Vec::new(),
                guidance: PromptGuidanceFlags {
                    include_command_guidance: false,
                    include_git_guidance: false,
                    include_mcp_guidance: false,
                    include_file_link_guidance: false,
                },
                has_run_command_tool: false,
                has_git_action_tool: false,
            })
        }

        async fn prepare_turn(
            &self,
            _session: &AgentSessionRecord,
            _request: TurnContextRequest,
        ) -> ChatResult<DynamicTurnContext> {
            Ok(DynamicTurnContext {
                cwd: self.cwd.clone(),
                writable_roots: Vec::new(),
                extra_read_only_roots: Vec::new(),
                folder_scope_override: None,
                extra_env: Default::default(),
                mcp_servers: Vec::new(),
                system_blocks: Vec::new(),
                reference_query_text: None,
                marks_briefed: false,
            })
        }
    }

    #[test]
    fn runtime_initializes_chat_and_connects_the_agent_bridge() {
        let app = TestApp::new();
        let settings = app.runtime.settings();
        let agents = app.runtime.agents();
        let docs = PrevalidatedDocsHooks::new(None);
        let agent = settings
            .create_agent(AgentInput {
                name: "Runtime chat".into(),
                acp_command: "node".into(),
                acp_args: vec![mock_adapter_script()],
                command: "node".into(),
                ..AgentInput::default()
            })
            .expect("create agent");
        let project = app
            .runtime
            .project_workflows()
            .create_project(
                &json!({
                    "name": "Runtime chat",
                    "repo_path": app.folder("runtime-chat"),
                }),
                &docs,
            )
            .expect("create project");
        let cwd = app.folder("runtime-chat-work");
        app.runtime
            .chat()
            .register_context(Arc::new(RuntimeTestContext {
                cwd: PathBuf::from(cwd),
            }))
            .expect("register context");
        let session = app
            .runtime
            .chat()
            .create_session(CreateSessionInput {
                project_id: Some(project.id.clone()),
                task_id: None,
                step_ids: Vec::new(),
                role: "chat".into(),
                agent_id: agent.id.clone(),
                model: String::new(),
                title: None,
                policy: "read-only".into(),
                metadata: json!({ "context_key": "runtime-test" }),
            })
            .expect("create chat session");
        assert_eq!(
            session.metadata.get("context_key"),
            Some(&json!("runtime-test"))
        );

        block_on(async {
            let live = app
                .runtime
                .chat()
                .start_session(&session.id)
                .await
                .expect("start chat session");
            assert!(live.pid > 0);
            assert!(app.runtime.chat().is_live(&session.id));
            app.runtime
                .chat()
                .send_prompt(
                    &session.id,
                    vec![json!({ "type": "text", "text": "echo:runtime bridge" })],
                    SendPromptOptions::default(),
                )
                .await
                .expect("send prompt");
            tokio::time::timeout(
                Duration::from_secs(10),
                app.runtime.chat().wait_for_turn_end(&session.id),
            )
            .await
            .expect("turn must finish");
            let history = agents.history(&session.id).expect("history");
            assert!(
                history.iter().any(|event| {
                    event.event_type == "assistant"
                        && event
                            .payload
                            .get("text")
                            .and_then(Value::as_str)
                            .is_some_and(|text| text.contains("runtime bridge"))
                }),
                "assistant reply must pass through the agent bridge: {history:?}"
            );
            app.runtime
                .chat()
                .close_session(&session.id)
                .await
                .expect("close chat session");
            app.runtime.chat().shutdown().await.expect("shutdown chat");
            agents.shutdown().await.expect("shutdown agents");
        });
    }

    #[test]
    fn runtime_chat_rejects_an_unregistered_context() {
        let app = TestApp::new();
        let settings = app.runtime.settings();
        let agent = settings
            .create_agent(AgentInput {
                name: "No context".into(),
                acp_command: "node".into(),
                command: "node".into(),
                ..AgentInput::default()
            })
            .expect("create agent");
        let error = app
            .runtime
            .chat()
            .create_session(CreateSessionInput {
                project_id: None,
                task_id: None,
                step_ids: Vec::new(),
                role: "chat".into(),
                agent_id: agent.id,
                model: String::new(),
                title: None,
                policy: "ask".into(),
                metadata: json!({ "context_key": "missing-context" }),
            })
            .expect_err("unknown context must be rejected");
        assert!(matches!(error, ChatError::UnknownContext { .. }));
        assert_eq!(error.code(), "unknown_context");
    }

    fn turn_context(cwd: &str, text: &str) -> TurnLaunchContext {
        TurnLaunchContext {
            cwd: PathBuf::from(cwd),
            extra_env: std::collections::BTreeMap::new(),
            mcp_servers: Vec::new(),
            native_tool_hook_url: None,
            native_tool_bearer_token: None,
            deny_file_globs: Vec::new(),
            content_blocks: vec![json!({"type": "text", "text": text})],
            prompt_blocks: None,
            git_for_turn: false,
            discuss: false,
            ignore_readonly_preferred_mode: false,
            briefing: false,
            idle_policy: plangent_agents::models::SessionIdlePolicy::default(),
            turn_end_status: "ready".to_string(),
            turn_end_reason: String::new(),
            auto_title: false,
            client_version: "1.0.0".to_string(),
        }
    }

    fn base64_encode(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut encoded = String::new();
        for chunk in input.chunks(3) {
            let bytes = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            encoded.push(TABLE[usize::from(bytes[0] >> 2)] as char);
            encoded.push(TABLE[usize::from(((bytes[0] & 0x03) << 4) | (bytes[1] >> 4))] as char);
            if chunk.len() > 1 {
                encoded
                    .push(TABLE[usize::from(((bytes[1] & 0x0f) << 2) | (bytes[2] >> 6))] as char);
            } else {
                encoded.push('=');
            }
            if chunk.len() > 2 {
                encoded.push(TABLE[usize::from(bytes[2] & 0x3f)] as char);
            } else {
                encoded.push('=');
            }
        }
        encoded
    }

    async fn connect_through_local_gateway(local_url: &str, target: &str) -> String {
        let rest = local_url.strip_prefix("http://").expect("http proxy url");
        let (userinfo, host_port) = rest.split_once('@').expect("proxy credentials");
        let (_, token) = userinfo.split_once(':').expect("proxy token");
        let (host, port) = host_port.split_once(':').expect("proxy address");
        let mut stream = tokio::net::TcpStream::connect(format!("{host}:{port}"))
            .await
            .expect("connect to local gateway");
        let auth = base64_encode(format!("plangent:{token}").as_bytes());
        let request = format!(
            "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nProxy-Authorization: Basic {auth}\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .await
            .expect("write CONNECT");
        let mut buffer = [0_u8; 1024];
        let read = stream.read(&mut buffer).await.expect("read response");
        String::from_utf8_lossy(&buffer[..read]).into_owned()
    }

    #[test]
    fn deleting_an_agent_clears_defaults_history_and_cached_options() {
        let app = TestApp::new();
        let settings = app.runtime.settings();
        let projects = app.runtime.projects();
        let agents = app.runtime.agents();
        let docs = PrevalidatedDocsHooks::new(None);
        let agent = settings
            .create_agent(AgentInput {
                name: "Deletable".into(),
                acp_command: "node".into(),
                command: "node".into(),
                ..AgentInput::default()
            })
            .expect("create agent");
        let project = app
            .runtime
            .project_workflows()
            .create_project(
                &json!({
                    "name": "Deletion",
                    "repo_path": app.folder("deletion"),
                    "default_agent_id": agent.id.clone(),
                }),
                &docs,
            )
            .expect("create project");
        let session = agents
            .create_session(CreateSessionInput {
                project_id: Some(project.id.clone()),
                task_id: None,
                step_ids: Vec::new(),
                role: "chat".into(),
                agent_id: agent.id.clone(),
                model: String::new(),
                title: None,
                policy: "ask".into(),
                metadata: Value::Null,
            })
            .expect("create session");
        let db = app.runtime.database();
        db.with_connection(|connection| {
            connection.execute(
                "INSERT INTO agent_acp_options (agent_id, options, updated_at) VALUES (?1, '{}', 1)",
                (agent.id.as_str(),),
            )?;
            Ok(())
        })
        .expect("cached options fixture");

        block_on(async {
            assert!(app
                .runtime
                .agent_workflows()
                .delete_agent(&agent.id)
                .await
                .expect("delete agent"));
            assert!(settings.get_agent(&agent.id).expect("get agent").is_none());
            let stored_project = projects
                .get_project(&project.id)
                .expect("get project")
                .expect("project");
            assert_eq!(stored_project.default_agent_id, None);
            let stored_session = agents.get_session(&session.id).expect("session");
            assert_eq!(
                stored_session.metadata["deletedAgentName"],
                json!("Deletable")
            );
            let options: i64 = db
                .with_connection(|connection| {
                    Ok(connection.query_row(
                        "SELECT COUNT(*) FROM agent_acp_options WHERE agent_id = ?1",
                        (agent.id.as_str(),),
                        |row| row.get(0),
                    )?)
                })
                .expect("options count");
            assert_eq!(options, 0);
            agents.shutdown().await.expect("shutdown");
        });
    }

    #[test]
    fn deleting_or_proxying_an_agent_during_active_turn_returns_conflict() {
        let app = TestApp::new();
        let settings = app.runtime.settings();
        let agents = app.runtime.agents();
        let docs = PrevalidatedDocsHooks::new(None);
        let agent = settings
            .create_agent(AgentInput {
                name: "Busy".into(),
                acp_command: "node".into(),
                acp_args: vec![mock_adapter_script()],
                command: "node".into(),
                ..AgentInput::default()
            })
            .expect("create agent");
        let project = app
            .runtime
            .project_workflows()
            .create_project(
                &json!({
                    "name": "Busy",
                    "repo_path": app.folder("busy"),
                }),
                &docs,
            )
            .expect("create project");
        let session = agents
            .create_session(CreateSessionInput {
                project_id: Some(project.id),
                task_id: None,
                step_ids: Vec::new(),
                role: "chat".into(),
                agent_id: agent.id.clone(),
                model: String::new(),
                title: None,
                policy: "ask".into(),
                metadata: Value::Null,
            })
            .expect("create session");
        let cwd = app.folder("busy-work");

        block_on(async {
            let turn_agents = agents.clone();
            let turn_session = session.id.clone();
            let context = turn_context(&cwd, "hold");
            let handle =
                tokio::spawn(async move { turn_agents.run_turn(&turn_session, context).await });
            let mut thinking = false;
            for _ in 0..5000 {
                if agents
                    .get_session(&session.id)
                    .map(|stored| stored.status == "thinking")
                    .unwrap_or(false)
                {
                    thinking = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(thinking, "turn must be running before mutation");

            let delete_error = app
                .runtime
                .agent_workflows()
                .delete_agent(&agent.id)
                .await
                .expect_err("deleting an active agent conflicts");
            assert_eq!(delete_error.code(), "conflict");
            assert_eq!(delete_error.status(), 409);

            let proxy_error = app
                .runtime
                .agent_workflows()
                .update_agent(
                    &agent.id,
                    AgentPatch {
                        use_proxy: Some(true),
                        ..AgentPatch::default()
                    },
                )
                .await
                .expect_err("changing proxy of an active agent conflicts");
            assert_eq!(proxy_error.code(), "conflict");
            assert_eq!(proxy_error.status(), 409);

            let stored = settings
                .get_agent(&agent.id)
                .expect("get agent")
                .expect("agent remains");
            assert!(!stored.use_proxy);

            agents.cancel_session(&session.id).await.expect("cancel");
            let _ = handle.await.expect("join turn");
            agents.shutdown().await.expect("shutdown");
        });
    }

    #[test]
    fn saving_proxy_reconfigures_the_agent_gateway() {
        let app = TestApp::new();
        let agents = app.runtime.agents();
        block_on(async {
            let upstream = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind fake upstream");
            let upstream_address = upstream.local_addr().expect("upstream address");
            let upstream_task = tokio::spawn(async move {
                if let Ok((mut stream, _)) = upstream.accept().await {
                    let mut request = [0_u8; 4096];
                    let _ = stream.read(&mut request).await;
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .await;
                    let _ = stream.flush().await;
                }
            });
            app.runtime
                .agent_workflows()
                .save_agent_proxy(
                    &json!({
                        "url": format!("http://{upstream_address}"),
                    }),
                    None,
                )
                .expect("save proxy");
            let local_url = agents.local_proxy_url().await.expect("local proxy url");
            let response = connect_through_local_gateway(&local_url, "example.test:443").await;
            assert!(
                response.starts_with("HTTP/1.1 200"),
                "gateway must use the configured upstream: {response}"
            );
            upstream_task.abort();

            app.runtime
                .agent_workflows()
                .save_agent_proxy(&json!({ "url": "" }), None)
                .expect("clear proxy");
            let response = connect_through_local_gateway(&local_url, "example.test:443").await;
            assert!(
                response.starts_with("HTTP/1.1 502"),
                "gateway must drop the upstream after clearing: {response}"
            );
            agents.shutdown().await.expect("shutdown");
        });
    }

    #[test]
    fn saved_proxy_is_applied_to_the_gateway_after_runtime_restart() {
        let app = TestApp::new();
        let settings = app.runtime.settings();
        let agent = settings
            .create_agent(AgentInput {
                name: "Proxied".into(),
                acp_command: "node".into(),
                command: "node".into(),
                use_proxy: true,
                ..AgentInput::default()
            })
            .expect("create proxied agent");
        block_on(async {
            let upstream = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind fake upstream");
            let upstream_address = upstream.local_addr().expect("upstream address");
            let upstream_task = tokio::spawn(async move {
                if let Ok((mut stream, _)) = upstream.accept().await {
                    let mut request = [0_u8; 4096];
                    let _ = stream.read(&mut request).await;
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .await;
                    let _ = stream.flush().await;
                }
            });
            app.runtime
                .agent_workflows()
                .save_agent_proxy(
                    &json!({ "url": format!("http://{upstream_address}") }),
                    None,
                )
                .expect("save proxy");

            // A fresh runtime over the same database models an application
            // restart: its gateway starts without an upstream until a proxied
            // launch resolves the saved configuration.
            let restarted = Runtime::with_database(
                app.runtime.database(),
                Arc::new(InMemoryVault::new()),
                false,
                app.temp.path().join("data"),
            )
            .expect("restarted runtime");
            let env = restarted
                .agents()
                .resolved_agent_env(&agent.id, &std::collections::BTreeMap::new())
                .await
                .expect("resolve proxied env");
            assert!(env
                .get("HTTPS_PROXY")
                .is_some_and(|value| value.starts_with("http://plangent:")));
            let local_url = restarted
                .agents()
                .local_proxy_url()
                .await
                .expect("local proxy url");
            let response = connect_through_local_gateway(&local_url, "example.test:443").await;
            assert!(
                response.starts_with("HTTP/1.1 200"),
                "gateway must use the saved upstream after restart: {response}"
            );
            upstream_task.abort();
            restarted.agents().shutdown().await.expect("shutdown");
        });
    }

    #[test]
    fn deleting_a_session_clears_review_round_references() {
        let app = TestApp::new();
        let settings = app.runtime.settings();
        let agents = app.runtime.agents();
        let docs = PrevalidatedDocsHooks::new(None);
        let agent = settings
            .create_agent(AgentInput {
                name: "Reviewer".into(),
                acp_command: "node".into(),
                command: "node".into(),
                ..AgentInput::default()
            })
            .expect("create agent");
        let project = app
            .runtime
            .project_workflows()
            .create_project(
                &json!({
                    "name": "Review",
                    "repo_path": app.folder("review"),
                }),
                &docs,
            )
            .expect("create project");
        let session = agents
            .create_session(CreateSessionInput {
                project_id: Some(project.id),
                task_id: None,
                step_ids: Vec::new(),
                role: "chat".into(),
                agent_id: agent.id,
                model: String::new(),
                title: None,
                policy: "ask".into(),
                metadata: Value::Null,
            })
            .expect("create session");
        let db = app.runtime.database();
        db.with_connection(|connection| {
            connection.execute(
                "INSERT INTO code_review_round (id, review_id, n, snapshot_tree, session_id) \
                 VALUES ('round-1', 'review-1', 1, 'tree', ?1)",
                (session.id.as_str(),),
            )?;
            Ok(())
        })
        .expect("review round fixture");

        block_on(async {
            agents
                .delete_session(&session.id)
                .await
                .expect("delete session");
            let missing = agents.get_session(&session.id).expect_err("deleted");
            assert_eq!(missing.code(), "not_found");
            let reference: Option<String> = db
                .with_connection(|connection| {
                    Ok(connection.query_row(
                        "SELECT session_id FROM code_review_round WHERE id = 'round-1'",
                        (),
                        |row| row.get(0),
                    )?)
                })
                .expect("review round reference");
            assert_eq!(reference, None);
            agents.shutdown().await.expect("shutdown");
        });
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
        let docs = PrevalidatedDocsHooks::new(None);
        let folder = app.folder("project");
        let group = app
            .runtime
            .project_workflows()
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
        let project = app
            .runtime
            .project_workflows()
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
                "orchestrator_agent_effort": "low",
                "queue_agent_id": "global-queue",
                "queue_agent_model": "global-queue-model",
                "queue_agent_effort": "medium"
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
        assert_eq!(effective.values.queue_agent_id, "global-queue");
        assert_eq!(effective.sources["queue_agent_id"], SettingSource::Global);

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
        let queue = settings
            .queue_agent(&project.id, None)
            .expect("queue agent");
        assert_eq!(queue.agent_id, "global-queue");
        assert_eq!(queue.model, "global-queue-model");
        assert_eq!(queue.effort, "medium");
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

        let queue_choice = settings
            .resolve_agent_choice(
                &project.id,
                AgentChoiceInput {
                    purpose: Some(AgentPurpose::Queue),
                    ..AgentChoiceInput::default()
                },
            )
            .expect("queue agent choice");
        assert_eq!(queue_choice.agent_id, "global-queue");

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
        let project = app
            .runtime
            .project_workflows()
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

        let invalid = app
            .runtime
            .project_workflows()
            .create_project(
                &json!({
                    "name": "Invalid",
                    "repo_path": app.folder("invalid"),
                    "git_settings": { "commit_pattern": "[" }
                }),
                &docs,
            )
            .expect_err("invalid pattern");
        assert!(matches!(invalid, WorkflowError::Validation { .. }));

        block_on(async {
            let unknown = app
                .runtime
                .project_workflows()
                .update_project(
                    &project.id,
                    &json!({ "git_settings": { "unknown": true } }),
                    &docs,
                )
                .await
                .expect_err("unknown setting");
            assert!(matches!(unknown, WorkflowError::Validation { .. }));
            assert_eq!(unknown.to_string(), "Unknown git setting: unknown");
            assert_eq!(
                projects
                    .get_project(&project.id)
                    .expect("get")
                    .expect("row")
                    .git_settings,
                project.git_settings
            );

            let updated = app
                .runtime
                .project_workflows()
                .update_project(
                    &project.id,
                    &json!({ "git_settings": { "auto_review": false } }),
                    &docs,
                )
                .await
                .expect("update")
                .expect("row");
            assert_eq!(updated.git_settings, json!({ "auto_review": false }));
        });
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
        let project = app
            .runtime
            .project_workflows()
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
        let blocked = app
            .runtime
            .connections()
            .delete_connection(&connection.id)
            .expect_err("connection is used");
        assert_eq!(blocked.code(), "conflict");
        assert_eq!(blocked.status(), 409);
        assert!(integrations
            .get_connection(&connection.id)
            .expect("get")
            .is_some());
        app.runtime
            .connections()
            .delete_connection(&free.id)
            .expect("unused connection deleted");
        assert!(projects
            .delete_project(&project.id, &docs)
            .expect("delete project"));
        app.runtime
            .connections()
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

            let connected = app
                .runtime
                .project_workflows()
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
            let cloned = app
                .runtime
                .project_workflows()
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
            let existing_error = app
                .runtime
                .project_workflows()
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
            let reused = app
                .runtime
                .project_workflows()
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
            let error = app
                .runtime
                .project_workflows()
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
        let docs = PrevalidatedDocsHooks::new(None);
        let group = app
            .runtime
            .project_workflows()
            .create_project(&json!({ "kind": "group", "name": "Group" }), &docs)
            .expect("group");
        let repo = app
            .runtime
            .project_workflows()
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
            None,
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

    #[test]
    fn workspace_roots_lookup_returns_only_existing_git_worktrees_of_the_project() {
        let app = TestApp::new();
        let db = app.runtime.database();
        let root = app.temp.path();
        let git_dir = root.join("worktree-git");
        let git_file = root.join("worktree-file");
        let plain = root.join("plain");
        let missing = root.join("missing");
        for folder in [&git_dir, &git_file, &plain] {
            fs::create_dir_all(folder).expect("folder");
        }
        fs::create_dir_all(git_dir.join(".git")).expect("git directory worktree");
        fs::write(git_file.join(".git"), "gitdir: elsewhere").expect("git file worktree");
        db.with_connection(|connection| {
            connection.execute_batch(
                "CREATE TABLE IF NOT EXISTS workspaces (\
                 id TEXT PRIMARY KEY, project_id TEXT NOT NULL, status TEXT NOT NULL, \
                 path TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT (datetime('now'))\
                 );",
            )?;
            let insert = "INSERT INTO workspaces (id, project_id, status, path, created_at) \
                          VALUES (?1, ?2, ?3, ?4, ?5)";
            for (id, project, status, path, order) in [
                (
                    "a",
                    "p1",
                    "ready",
                    git_dir.to_string_lossy().into_owned(),
                    "1",
                ),
                (
                    "b",
                    "p1",
                    "preparing",
                    git_file.to_string_lossy().into_owned(),
                    "2",
                ),
                (
                    "c",
                    "p1",
                    "ready",
                    plain.to_string_lossy().into_owned(),
                    "3",
                ),
                (
                    "d",
                    "p1",
                    "ready",
                    missing.to_string_lossy().into_owned(),
                    "4",
                ),
                (
                    "e",
                    "p1",
                    "removed",
                    git_dir.to_string_lossy().into_owned(),
                    "5",
                ),
                (
                    "f",
                    "p2",
                    "ready",
                    git_dir.to_string_lossy().into_owned(),
                    "6",
                ),
            ] {
                connection.execute(insert, params![id, project, status, path, order])?;
            }
            Ok(())
        })
        .expect("workspaces fixture");

        let lookup = SqliteWorkspaceRootsLookup::new(db);
        assert_eq!(
            lookup.list_workspace_roots("p1").expect("roots"),
            vec![git_dir.clone(), git_file]
        );
        assert_eq!(
            lookup.list_workspace_roots("p2").expect("other project"),
            vec![git_dir]
        );
        assert!(lookup
            .list_workspace_roots("missing")
            .expect("unknown project")
            .is_empty());
    }

    #[test]
    fn library_proposal_bridge_loads_and_marks_status_inside_supplied_transaction() {
        let app = TestApp::new();
        let db = app.runtime.database();
        let data = json!({
            "action": "create",
            "type": "skill",
            "slug": "demo",
            "title": "Demo",
            "description": "Demo skill",
            "content": "body",
            "frontmatter": {},
            "scope": "project",
            "targets": ["project"],
            "own_only": [],
            "item_id": null,
            "snapshot": null,
            "instruction_snapshot": null,
        })
        .to_string();
        db.with_connection(|connection| {
            connection.execute_batch(
                "CREATE TABLE library_proposals (\
                 id TEXT PRIMARY KEY, project_id TEXT NOT NULL, session_id TEXT NOT NULL, \
                 status TEXT NOT NULL, data TEXT NOT NULL, applied_item_id TEXT, \
                 created_at TEXT NOT NULL DEFAULT (datetime('now')), \
                 updated_at TEXT NOT NULL DEFAULT (datetime('now'))\
                 );",
            )?;
            let insert = "INSERT INTO library_proposals \
                (id, project_id, session_id, status, data) VALUES (?1, ?2, 'session', ?3, ?4)";
            connection.execute(insert, params!["pending-one", "project-a", "pending", data])?;
            connection.execute(insert, params!["pending-two", "project-b", "pending", data])?;
            connection.execute(insert, params!["applied-one", "project-a", "applied", data])?;
            Ok(())
        })
        .expect("proposals fixture");

        let bridge = SqliteLibraryProposalBridge::new(db.clone());
        db.in_transaction(|tx| {
            let context = bridge
                .load_for_apply_in_tx(tx, "pending-one")
                .expect("pending proposal");
            assert_eq!(context.project_id, "project-a");
            assert_eq!(context.item_type.as_str(), "skill");
            assert_eq!(context.slug, "demo");
            assert_eq!(context.content, "body");
            bridge
                .mark_stale_in_tx(tx, "pending-one")
                .expect("mark stale in tx");
            let conflict = bridge
                .load_for_apply_in_tx(tx, "applied-one")
                .expect_err("non-pending proposal conflicts");
            assert_eq!(conflict.status(), 409);
            bridge
                .mark_applied_in_tx(tx, "pending-two", "item-2")
                .expect("mark applied in tx");
            Ok(())
        })
        .expect("transaction");

        let rows = db
            .with_connection(|connection| {
                let mut statement = connection.prepare(
                    "SELECT id, status, applied_item_id FROM library_proposals ORDER BY id",
                )?;
                let rows = statement.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                })?;
                let mut rows = rows.collect::<Result<Vec<_>, _>>()?;
                rows.sort();
                Ok(rows)
            })
            .expect("proposal rows");
        assert_eq!(
            rows,
            vec![
                ("applied-one".to_string(), "applied".to_string(), None),
                ("pending-one".to_string(), "stale".to_string(), None),
                (
                    "pending-two".to_string(),
                    "applied".to_string(),
                    Some("item-2".to_string())
                ),
            ]
        );
    }
}
