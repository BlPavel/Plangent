//! Shared real-`Settings` fixture for agents integration tests.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use plangent_git::Git;
use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::secrets::InMemoryVault;
use plangent_projects::models::ProjectsResult;
use plangent_projects::repositories::sqlite::{
    init_sqlite_schema as init_projects_schema, SqliteProjectsRepository,
};
use plangent_projects::repositories::ActiveTasksCounter;
use plangent_projects::Projects;
use plangent_settings::repositories::sqlite::init_sqlite_schema as init_settings_schema;
use plangent_settings::Settings;
use rusqlite::params;

struct NoTasks;

impl ActiveTasksCounter for NoTasks {
    fn count_active_by_project(&self) -> ProjectsResult<HashMap<String, u64>> {
        Ok(HashMap::new())
    }
}

/// Real settings facade over one in-memory database.
pub struct TestSettings {
    db: SqliteDatabase,
    settings: Arc<Settings>,
}

#[allow(dead_code)]
impl TestSettings {
    pub fn new() -> Self {
        let db = SqliteDatabase::open_in_memory().expect("open settings database");
        init_settings_schema(&db).expect("settings schema");
        init_projects_schema(&db).expect("projects schema");
        let integrations = Arc::new(
            Integrations::with_sqlite(db.clone(), Arc::new(InMemoryVault::new()))
                .expect("integrations facade"),
        );
        let projects = Arc::new(Projects::new(
            Arc::new(SqliteProjectsRepository::new(db.clone())),
            integrations,
            Git::default(),
            Arc::new(NoTasks),
            PathBuf::from("test-data"),
        ));
        let settings = Arc::new(Settings::with_sqlite(
            db.clone(),
            Arc::new(InMemoryVault::new()),
            projects,
        ));
        Self { db, settings }
    }

    pub fn settings(&self) -> Arc<Settings> {
        self.settings.clone()
    }

    /// Stores the agent-proxy URL in `app_settings` like the settings service.
    pub fn save_proxy_url(&self, url: &str) {
        let value = serde_json::json!({
            "url": url,
            "username": "",
            "secret": "",
        })
        .to_string();
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO app_settings (key, value, updated_at) \
                     VALUES ('agent-proxy', ?1, datetime('now')) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value, \
                     updated_at = excluded.updated_at",
                    params![value],
                )?;
                Ok(())
            })
            .expect("save test proxy");
    }

    /// Marks an agent as soft-deleted in the catalog table.
    pub fn soft_delete_agent(&self, id: &str) {
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "UPDATE agents SET deleted_at = datetime('now'), active = 0 \
                     WHERE id = ?1 AND deleted_at IS NULL",
                    params![id],
                )?;
                Ok(())
            })
            .expect("soft delete test agent");
    }

    /// Finishes a test agent deletion cleanup.
    pub fn finish_agent_deletion(&self, id: &str) {
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "UPDATE agents SET deletion_cleaned = 1 \
                     WHERE id = ?1 AND deleted_at IS NOT NULL",
                    params![id],
                )?;
                Ok(())
            })
            .expect("finish test agent deletion");
    }

    /// Inserts one agent row with the exact id and runtime configuration.
    pub fn insert_agent(&self, config: &plangent_agents::models::AgentRuntimeConfig) {
        let acp_args = serde_json::to_string(&config.acp_args).expect("serialize acp args");
        let env = serde_json::to_string(&config.env).expect("serialize env");
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "INSERT OR REPLACE INTO agents \
                     (id, name, acp_command, acp_args, env, use_proxy, command, update_command, \
                      layout_profile, model, reasoning_effort, active, created_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9, ?10, 1, datetime('now'))",
                    params![
                        config.id,
                        config.name,
                        config.acp_command,
                        acp_args,
                        env,
                        i64::from(config.use_proxy),
                        config.command,
                        config.update_command,
                        config.model,
                        config.reasoning_effort,
                    ],
                )?;
                Ok(())
            })
            .expect("insert test agent");
    }
}
