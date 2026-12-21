//! Shared test fixtures: an in-memory settings repository and a project
//! lookup stub implementing the cross-domain trait.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use uuid::Uuid;

use crate::models::{
    duplicate_agent_name_error, AgentInput, AgentPatch, AgentPreset, AgentRecord, AppSetting,
    PartialGitSettings, ProjectSettingsRecord, ProxyConnection, RestrictionRuleRecord,
    SettingsError, SettingsResult,
};
use crate::repositories::{
    AgentRuntimeGuard, AgentsRepository, ProjectAgentCleaner, ProjectSettingsLookup,
    RestrictionRulesRepository, SettingsRepository,
};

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
}

/// Creates a fresh in-memory settings repository behind an `Arc`.
pub fn memory_repository() -> Arc<MemorySettingsRepository> {
    Arc::new(MemorySettingsRepository::new())
}

/// `ProjectSettingsLookup` stub backed by an in-memory map.
#[derive(Debug, Default)]
pub struct StubProjects {
    records: Mutex<BTreeMap<String, ProjectSettingsRecord>>,
}

impl StubProjects {
    /// Creates an empty lookup.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or replaces one project/group record.
    pub fn insert(&self, record: ProjectSettingsRecord) {
        let mut records = self.records.lock().expect("projects mutex");
        records.insert(record.id.clone(), record);
    }
}

impl ProjectSettingsLookup for StubProjects {
    fn get_project_settings(&self, id: &str) -> SettingsResult<Option<ProjectSettingsRecord>> {
        let records = self.records.lock().expect("projects mutex");
        Ok(records.get(id).cloned())
    }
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

/// Builds a project/group slice for [`StubProjects`].
pub fn record(
    id: &str,
    is_group: bool,
    group_id: Option<&str>,
    git_settings: PartialGitSettings,
    default_agent_id: Option<&str>,
) -> ProjectSettingsRecord {
    ProjectSettingsRecord {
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

    fn list_all_including_deleted(&self) -> SettingsResult<Vec<AgentRecord>> {
        let agents = self.agents.lock().expect("agents mutex");
        Ok(agents.iter().map(|stored| stored.record.clone()).collect())
    }

    fn get(&self, id: &str) -> SettingsResult<Option<AgentRecord>> {
        let agents = self.agents.lock().expect("agents mutex");
        Ok(agents
            .iter()
            .find(|stored| !stored.deleted && stored.record.id == id)
            .map(|stored| stored.record.clone()))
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

/// Recording `AgentRuntimeGuard` mock used by the service and facade tests.
#[derive(Debug, Default)]
pub struct MockAgentRuntimeGuard {
    state: Mutex<MockGuardState>,
}

#[derive(Debug, Default)]
struct MockGuardState {
    busy_agents: BTreeSet<String>,
    prepare_calls: Vec<String>,
    deleted_calls: Vec<(String, String)>,
    updated_calls: Vec<(String, bool, bool)>,
    proxy_calls: Vec<Option<ProxyConnection>>,
}

impl MockAgentRuntimeGuard {
    /// Creates an idle guard mock.
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks an agent as busy so `prepare_agent_mutation` returns `Conflict`.
    pub fn mark_busy(&self, agent_id: &str) {
        self.state
            .lock()
            .expect("guard mutex")
            .busy_agents
            .insert(agent_id.to_string());
    }

    /// Clears a previously marked busy agent.
    pub fn clear_busy(&self, agent_id: &str) {
        self.state
            .lock()
            .expect("guard mutex")
            .busy_agents
            .remove(agent_id);
    }

    /// Agent ids passed to `prepare_agent_mutation` in call order.
    pub fn prepare_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .expect("guard mutex")
            .prepare_calls
            .clone()
    }

    /// `(agent_id, display_name)` pairs passed to `on_agent_deleted`.
    pub fn deleted_calls(&self) -> Vec<(String, String)> {
        self.state
            .lock()
            .expect("guard mutex")
            .deleted_calls
            .clone()
    }

    /// `(agent_id, connection_changed, install_changed)` tuples of updates.
    pub fn updated_calls(&self) -> Vec<(String, bool, bool)> {
        self.state
            .lock()
            .expect("guard mutex")
            .updated_calls
            .clone()
    }

    /// Connections passed to `on_proxy_config_changed`.
    pub fn proxy_calls(&self) -> Vec<Option<ProxyConnection>> {
        self.state.lock().expect("guard mutex").proxy_calls.clone()
    }
}

#[async_trait::async_trait]
impl AgentRuntimeGuard for MockAgentRuntimeGuard {
    async fn prepare_agent_mutation(&self, agent_id: &str) -> SettingsResult<Box<dyn Send + Sync>> {
        let mut state = self.state.lock().expect("guard mutex");
        state.prepare_calls.push(agent_id.to_string());
        if state.busy_agents.contains(agent_id) {
            return Err(SettingsError::Conflict {
                message: "Агент занят активной работой".to_string(),
            });
        }
        Ok(Box::new(()))
    }

    fn on_agent_deleted(&self, agent_id: &str, display_name: &str) -> SettingsResult<()> {
        self.state
            .lock()
            .expect("guard mutex")
            .deleted_calls
            .push((agent_id.to_string(), display_name.to_string()));
        Ok(())
    }

    fn on_agent_updated(
        &self,
        agent_id: &str,
        connection_changed: bool,
        install_changed: bool,
    ) -> SettingsResult<()> {
        self.state.lock().expect("guard mutex").updated_calls.push((
            agent_id.to_string(),
            connection_changed,
            install_changed,
        ));
        Ok(())
    }

    fn on_proxy_config_changed(&self, connection: Option<ProxyConnection>) -> SettingsResult<()> {
        self.state
            .lock()
            .expect("guard mutex")
            .proxy_calls
            .push(connection);
        Ok(())
    }
}

/// Recording `ProjectAgentCleaner` mock used by the service and facade tests.
#[derive(Debug, Default)]
pub struct MockProjectAgentCleaner {
    cleared: Mutex<Vec<String>>,
}

impl MockProjectAgentCleaner {
    /// Creates an empty cleaner mock.
    pub fn new() -> Self {
        Self::default()
    }

    /// Agent ids passed to `clear_default_agent`.
    pub fn cleared_agents(&self) -> Vec<String> {
        self.cleared.lock().expect("cleaner mutex").clone()
    }
}

impl ProjectAgentCleaner for MockProjectAgentCleaner {
    fn clear_default_agent(&self, agent_id: &str) -> SettingsResult<()> {
        self.cleared
            .lock()
            .expect("cleaner mutex")
            .push(agent_id.to_string());
        Ok(())
    }
}
