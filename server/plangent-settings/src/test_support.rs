//! Shared test fixtures: an in-memory settings repository and a real
//! `plangent-projects` facade over an in-memory SQLite database.

use std::collections::BTreeMap;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use plangent_git::Git;
use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::secrets::InMemoryVault;
use plangent_projects::models::{ProjectError, ProjectsResult};
use plangent_projects::repositories::sqlite::{
    init_sqlite_schema as init_projects_schema, SqliteProjectsRepository,
};
use plangent_projects::repositories::ActiveTasksCounter;
use plangent_projects::Projects;
use rusqlite::params;
use uuid::Uuid;

use crate::models::{
    duplicate_agent_name_error, AgentInput, AgentPatch, AgentPreset, AgentRecord, AppSetting,
    PartialGitSettings, RestrictionRuleRecord, SettingsError, SettingsResult,
};
use crate::repositories::{AgentsRepository, RestrictionRulesRepository, SettingsRepository};
use std::collections::HashMap;

/// In-memory `SettingsRepository` used by the service tests.
#[derive(Debug, Default)]
pub struct MemorySettingsRepository {
    rows: Mutex<BTreeMap<String, AppSetting>>,
}

impl MemorySettingsRepository {
    /// Creates an empty repository.
    pub fn new() -> Self {
        Self::default()
    }
}

impl SettingsRepository for MemorySettingsRepository {
    fn read(&self, key: &str) -> SettingsResult<Option<AppSetting>> {
        let rows = self.rows.lock().expect("settings mutex");
        Ok(rows.get(key).cloned())
    }

    fn write(&self, key: &str, value: &str) -> SettingsResult<()> {
        let mut rows = self.rows.lock().expect("settings mutex");
        rows.insert(
            key.to_string(),
            AppSetting {
                value: value.to_string(),
                updated_at: Some("2026-01-01 00:00:00".to_string()),
            },
        );
        Ok(())
    }

    fn delete(&self, key: &str) -> SettingsResult<bool> {
        let mut rows = self.rows.lock().expect("settings mutex");
        Ok(rows.remove(key).is_some())
    }

    fn read_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
        key: &str,
    ) -> SettingsResult<Option<AppSetting>> {
        SettingsRepository::read(self, key)
    }

    fn write_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
        key: &str,
        value: &str,
    ) -> SettingsResult<()> {
        SettingsRepository::write(self, key, value)
    }

    fn delete_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
        key: &str,
    ) -> SettingsResult<bool> {
        SettingsRepository::delete(self, key)
    }
}

/// Creates a fresh in-memory settings repository behind an `Arc`.
pub fn memory_repository() -> Arc<MemorySettingsRepository> {
    Arc::new(MemorySettingsRepository::new())
}

struct TestProjectsActiveTasks;

impl ActiveTasksCounter for TestProjectsActiveTasks {
    fn count_active_by_project(&self) -> ProjectsResult<HashMap<String, u64>> {
        Ok(HashMap::new())
    }
}

/// Real `Projects` facade backed by an in-memory SQLite database.
pub struct TestProjects {
    projects: Arc<Projects>,
    db: SqliteDatabase,
}

impl TestProjects {
    /// Creates an empty projects table behind the real facade.
    pub fn new() -> Self {
        let db = SqliteDatabase::open_in_memory().expect("open projects database");
        init_projects_schema(&db).expect("projects schema");
        let integrations = Arc::new(
            Integrations::with_sqlite(db.clone(), Arc::new(InMemoryVault::new()))
                .expect("integrations facade"),
        );
        let projects = Arc::new(Projects::new(
            Arc::new(SqliteProjectsRepository::new(db.clone())),
            integrations,
            Git::default(),
            Arc::new(TestProjectsActiveTasks),
            PathBuf::from("test-data-dir"),
        ));
        Self { projects, db }
    }

    /// Shared handle to the real facade over the fixture database.
    pub fn shared(&self) -> Arc<Projects> {
        self.projects.clone()
    }

    /// Inserts or replaces one project/group record.
    pub fn insert(&self, seed: ProjectSeed) {
        let ProjectSeed {
            id,
            is_group,
            group_id,
            git_settings,
            default_agent_id,
        } = seed;
        let git_settings = serde_json::to_string(&git_settings).expect("serialize git settings");
        let kind = if is_group { "group" } else { "project" };
        let key = if is_group { None } else { Some(id.clone()) };
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "INSERT OR REPLACE INTO projects \
                     (id, name, kind, key, repo_path, group_id, git_settings, default_agent_id) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        id,
                        id,
                        kind,
                        key,
                        format!("/test/{id}"),
                        group_id,
                        git_settings,
                        default_agent_id,
                    ],
                )?;
                Ok(())
            })
            .map_err(ProjectError::from)
            .expect("insert test project");
    }
}

impl Default for TestProjects {
    fn default() -> Self {
        Self::new()
    }
}

impl Deref for TestProjects {
    type Target = Projects;

    fn deref(&self) -> &Self::Target {
        &self.projects
    }
}

/// Seed of one project/group row inserted into [`TestProjects`].
#[derive(Debug, Clone)]
pub struct ProjectSeed {
    /// Project identifier.
    pub id: String,
    /// Whether the record is a group.
    pub is_group: bool,
    /// Parent group identifier, when any.
    pub group_id: Option<String>,
    /// Stored partial Git settings.
    pub git_settings: PartialGitSettings,
    /// Default agent of the project or group.
    pub default_agent_id: Option<String>,
}

/// In-memory `RestrictionRulesRepository` used by the service tests.
#[derive(Debug, Default)]
pub struct MemoryRestrictionRulesRepository {
    rules: Mutex<BTreeMap<String, RestrictionRuleRecord>>,
}

impl MemoryRestrictionRulesRepository {
    /// Creates an empty repository.
    pub fn new() -> Self {
        Self::default()
    }

    fn stamp(mut record: RestrictionRuleRecord) -> RestrictionRuleRecord {
        if record.created_at.is_empty() {
            record.created_at = "2026-01-01 00:00:00".to_string();
        }
        if record.updated_at.is_empty() {
            record.updated_at = "2026-01-01 00:00:00".to_string();
        }
        record
    }
}

impl RestrictionRulesRepository for MemoryRestrictionRulesRepository {
    fn list_all(&self) -> SettingsResult<Vec<RestrictionRuleRecord>> {
        let rules = self.rules.lock().expect("restriction rules mutex");
        let mut values: Vec<_> = rules.values().cloned().collect();
        values.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(values)
    }

    fn get(&self, id: &str) -> SettingsResult<Option<RestrictionRuleRecord>> {
        let rules = self.rules.lock().expect("restriction rules mutex");
        Ok(rules.get(id).cloned())
    }

    fn insert(&self, record: &RestrictionRuleRecord) -> SettingsResult<()> {
        let mut rules = self.rules.lock().expect("restriction rules mutex");
        rules.insert(record.id.clone(), Self::stamp(record.clone()));
        Ok(())
    }

    fn update(&self, record: &RestrictionRuleRecord) -> SettingsResult<()> {
        let mut rules = self.rules.lock().expect("restriction rules mutex");
        if !rules.contains_key(&record.id) {
            return Err(SettingsError::NotFound {
                message: "Restriction rule not found".to_string(),
            });
        }
        rules.insert(record.id.clone(), Self::stamp(record.clone()));
        Ok(())
    }

    fn delete(&self, id: &str) -> SettingsResult<bool> {
        let mut rules = self.rules.lock().expect("restriction rules mutex");
        Ok(rules.remove(id).is_some())
    }

    fn detach_rule(
        &self,
        parent: &RestrictionRuleRecord,
        child: &RestrictionRuleRecord,
    ) -> SettingsResult<()> {
        let mut rules = self.rules.lock().expect("restriction rules mutex");
        if !rules.contains_key(&parent.id) {
            return Err(SettingsError::NotFound {
                message: "Restriction rule not found".to_string(),
            });
        }
        rules.insert(child.id.clone(), Self::stamp(child.clone()));
        rules.insert(parent.id.clone(), Self::stamp(parent.clone()));
        Ok(())
    }
}

/// Creates a fresh in-memory restriction rules repository behind an `Arc`.
pub fn memory_restrictions_repository() -> Arc<MemoryRestrictionRulesRepository> {
    Arc::new(MemoryRestrictionRulesRepository::new())
}

/// Builds a project/group seed for [`TestProjects`].
pub fn record(
    id: &str,
    is_group: bool,
    group_id: Option<&str>,
    git_settings: PartialGitSettings,
    default_agent_id: Option<&str>,
) -> ProjectSeed {
    ProjectSeed {
        id: id.to_string(),
        is_group,
        group_id: group_id.map(str::to_string),
        git_settings,
        default_agent_id: default_agent_id.map(str::to_string),
    }
}

#[derive(Debug, Clone)]
struct StoredAgent {
    record: AgentRecord,
    deleted: bool,
    deletion_cleaned: bool,
}

/// In-memory `AgentsRepository` used by the agent service tests.
#[derive(Debug, Default)]
pub struct MemoryAgentsRepository {
    agents: Mutex<Vec<StoredAgent>>,
}

impl MemoryAgentsRepository {
    /// Creates an empty repository.
    pub fn new() -> Self {
        Self::default()
    }

    fn duplicate_name(agents: &[StoredAgent], name: &str, except_id: Option<&str>) -> bool {
        agents.iter().any(|stored| {
            !stored.deleted
                && stored.record.name == name
                && Some(stored.record.id.as_str()) != except_id
        })
    }

    fn seeded_record(id: &str, preset: &AgentPreset) -> AgentRecord {
        AgentRecord {
            id: id.to_string(),
            name: preset.name.clone(),
            acp_command: String::new(),
            acp_args: Vec::new(),
            env: BTreeMap::new(),
            use_proxy: false,
            command: preset.command.clone(),
            update_command: preset.update_command.clone(),
            layout_profile: preset.layout_profile.clone(),
            model: String::new(),
            reasoning_effort: String::new(),
            active: true,
            created_at: "2026-01-01 00:00:00".to_string(),
        }
    }
}

/// Creates a fresh in-memory agents repository behind an `Arc`.
pub fn memory_agents_repository() -> Arc<MemoryAgentsRepository> {
    Arc::new(MemoryAgentsRepository::new())
}

impl AgentsRepository for MemoryAgentsRepository {
    fn list(&self, active_only: bool) -> SettingsResult<Vec<AgentRecord>> {
        let agents = self.agents.lock().expect("agents mutex");
        Ok(agents
            .iter()
            .filter(|stored| !stored.deleted && (!active_only || stored.record.active))
            .map(|stored| stored.record.clone())
            .collect())
    }

    fn list_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
        active_only: bool,
    ) -> SettingsResult<Vec<AgentRecord>> {
        AgentsRepository::list(self, active_only)
    }

    fn list_all_including_deleted(&self) -> SettingsResult<Vec<AgentRecord>> {
        let agents = self.agents.lock().expect("agents mutex");
        Ok(agents.iter().map(|stored| stored.record.clone()).collect())
    }

    fn list_all_including_deleted_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
    ) -> SettingsResult<Vec<AgentRecord>> {
        AgentsRepository::list_all_including_deleted(self)
    }

    fn get(&self, id: &str) -> SettingsResult<Option<AgentRecord>> {
        let agents = self.agents.lock().expect("agents mutex");
        Ok(agents
            .iter()
            .find(|stored| !stored.deleted && stored.record.id == id)
            .map(|stored| stored.record.clone()))
    }

    fn get_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
        id: &str,
    ) -> SettingsResult<Option<AgentRecord>> {
        AgentsRepository::get(self, id)
    }

    fn create(&self, input: &AgentInput) -> SettingsResult<AgentRecord> {
        let mut agents = self.agents.lock().expect("agents mutex");
        if Self::duplicate_name(&agents, &input.name, None) {
            return Err(duplicate_agent_name_error());
        }
        let record = AgentRecord {
            id: Uuid::new_v4().to_string(),
            name: input.name.clone(),
            acp_command: input.acp_command.clone(),
            acp_args: input.acp_args.clone(),
            env: input.env.clone(),
            use_proxy: input.use_proxy,
            command: input.command.clone(),
            update_command: input.update_command.clone(),
            layout_profile: input.layout_profile.clone(),
            model: input.model.clone(),
            reasoning_effort: input.reasoning_effort.clone(),
            active: input.active.unwrap_or(true),
            created_at: "2026-01-01 00:00:00".to_string(),
        };
        agents.push(StoredAgent {
            record: record.clone(),
            deleted: false,
            deletion_cleaned: false,
        });
        Ok(record)
    }

    fn update(&self, id: &str, patch: &AgentPatch) -> SettingsResult<Option<AgentRecord>> {
        let mut agents = self.agents.lock().expect("agents mutex");
        if let Some(name) = patch.name.as_deref() {
            if Self::duplicate_name(&agents, name, Some(id)) {
                return Err(duplicate_agent_name_error());
            }
        }
        let Some(stored) = agents
            .iter_mut()
            .find(|stored| !stored.deleted && stored.record.id == id)
        else {
            return Ok(None);
        };
        let record = &mut stored.record;
        if let Some(value) = &patch.name {
            record.name = value.clone();
        }
        if let Some(value) = &patch.acp_command {
            record.acp_command = value.clone();
        }
        if let Some(value) = &patch.acp_args {
            record.acp_args = value.clone();
        }
        if let Some(value) = &patch.env {
            record.env = value.clone();
        }
        if let Some(value) = patch.use_proxy {
            record.use_proxy = value;
        }
        if let Some(value) = &patch.command {
            record.command = value.clone();
        }
        if let Some(value) = &patch.update_command {
            record.update_command = value.clone();
        }
        if let Some(value) = &patch.layout_profile {
            record.layout_profile = value.clone();
        }
        if let Some(value) = &patch.model {
            record.model = value.clone();
        }
        if let Some(value) = &patch.reasoning_effort {
            record.reasoning_effort = value.clone();
        }
        if let Some(value) = patch.active {
            record.active = value;
        }
        Ok(Some(record.clone()))
    }

    fn update_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
        id: &str,
        patch: &AgentPatch,
    ) -> SettingsResult<Option<AgentRecord>> {
        AgentsRepository::update(self, id, patch)
    }

    fn soft_delete(&self, id: &str) -> SettingsResult<Option<AgentRecord>> {
        let mut agents = self.agents.lock().expect("agents mutex");
        let Some(stored) = agents
            .iter_mut()
            .find(|stored| !stored.deleted && stored.record.id == id)
        else {
            return Ok(None);
        };
        stored.deleted = true;
        stored.record.active = false;
        stored.record.name = format!("{} [deleted:{}]", stored.record.name, id);
        Ok(Some(stored.record.clone()))
    }

    fn pending_deletion(&self, id: &str) -> SettingsResult<Option<String>> {
        let agents = self.agents.lock().expect("agents mutex");
        Ok(agents
            .iter()
            .find(|agent| agent.record.id == id && agent.deleted && !agent.deletion_cleaned)
            .map(|agent| agent.record.name.clone()))
    }

    fn finish_deletion(&self, id: &str) -> SettingsResult<()> {
        let mut agents = self.agents.lock().expect("agents mutex");
        if let Some(agent) = agents
            .iter_mut()
            .find(|agent| agent.record.id == id && agent.deleted)
        {
            agent.deletion_cleaned = true;
        }
        Ok(())
    }

    fn seed_presets(&self, presets: &[AgentPreset]) -> SettingsResult<()> {
        let mut agents = self.agents.lock().expect("agents mutex");
        for preset in presets {
            let Some(id) = preset.seeded_agent_id() else {
                continue;
            };
            let exists = agents.iter().any(|stored| {
                stored.record.id == id || (!stored.deleted && stored.record.name == preset.name)
            });
            if exists {
                continue;
            }
            agents.push(StoredAgent {
                record: Self::seeded_record(id, preset),
                deleted: false,
                deletion_cleaned: false,
            });
        }
        Ok(())
    }
}
