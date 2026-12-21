//! Storage contracts of the settings domain.
//!
//! `SettingsRepository` owns the `app_settings` table,
//! `RestrictionRulesRepository` owns the `restriction_rules` table and
//! `AgentsRepository` owns the `agents` table; the SQLite implementations live
//! in [`sqlite`]. `ProjectSettingsLookup` is a cross-domain dependency
//! implemented at the composition level (`plangent-node`) over
//! `plangent-projects`, so the settings crate never links another domain
//! crate. `AgentRuntimeGuard` and `ProjectAgentCleaner` coordinate catalog
//! mutations with the agent runtime and project defaults through compact
//! traits; their no-op defaults keep the synchronous SQLite facade compatible
//! until the composition root wires the real bridges.

pub mod sqlite;

use crate::models::{
    AgentInput, AgentPatch, AgentPreset, AgentRecord, AppSetting, ProjectSettingsRecord,
    ProxyConnection, RestrictionRuleRecord, SettingsResult,
};

/// Storage of the `app_settings` key/value table.
pub trait SettingsRepository: Send + Sync {
    /// Reads one row; `None` when the key was never written.
    fn read(&self, key: &str) -> SettingsResult<Option<AppSetting>>;
    /// Inserts or updates one row and refreshes `updated_at`.
    fn write(&self, key: &str, value: &str) -> SettingsResult<()>;
}

/// Storage of the `restriction_rules` table.
///
/// Timestamps are assigned by storage: empty `created_at`/`updated_at` values
/// are filled with the current time, and `update` refreshes `updated_at` when
/// it is empty.
pub trait RestrictionRulesRepository: Send + Sync {
    /// Reads every stored rule.
    fn list_all(&self) -> SettingsResult<Vec<RestrictionRuleRecord>>;
    /// Reads one rule by identifier.
    fn get(&self, id: &str) -> SettingsResult<Option<RestrictionRuleRecord>>;
    /// Inserts a complete rule.
    fn insert(&self, record: &RestrictionRuleRecord) -> SettingsResult<()>;
    /// Updates a rule; a missing rule is a `NotFound` error.
    fn update(&self, record: &RestrictionRuleRecord) -> SettingsResult<()>;
    /// Deletes a rule and reports whether a row was removed.
    fn delete(&self, id: &str) -> SettingsResult<bool>;
    /// Atomically inserts a detached project copy and updates its parent.
    ///
    /// The SQLite implementation wraps both writes in one transaction; other
    /// repositories get a sequential fallback.
    fn detach_rule(
        &self,
        parent: &RestrictionRuleRecord,
        child: &RestrictionRuleRecord,
    ) -> SettingsResult<()> {
        self.insert(child)?;
        self.update(parent)
    }
}

/// Storage of the `agents` catalog table (DBMS-neutral).
pub trait AgentsRepository: Send + Sync {
    /// Non-deleted agents; `active_only` additionally hides inactive ones.
    fn list(&self, active_only: bool) -> SettingsResult<Vec<AgentRecord>>;
    /// Every row, including soft-deleted records (for stale layout cleanup).
    fn list_all_including_deleted(&self) -> SettingsResult<Vec<AgentRecord>>;
    /// Reads one non-deleted agent.
    fn get(&self, id: &str) -> SettingsResult<Option<AgentRecord>>;
    /// Inserts a new agent with a generated identifier.
    fn create(&self, input: &AgentInput) -> SettingsResult<AgentRecord>;
    /// Updates a non-deleted agent; `None` when it does not exist.
    fn update(&self, id: &str, patch: &AgentPatch) -> SettingsResult<Option<AgentRecord>>;
    /// Atomically soft-deletes an agent with the `[deleted:<id>]` name suffix
    /// and `active = 0`; returns the deleted record.
    fn soft_delete(&self, id: &str) -> SettingsResult<Option<AgentRecord>>;
    /// Reads the internal name of a deleted agent whose cleanup is pending.
    fn pending_deletion(&self, id: &str) -> SettingsResult<Option<String>>;
    /// Records completion after all deletion cleanup succeeds.
    fn finish_deletion(&self, id: &str) -> SettingsResult<()>;
    /// Seeds built-in agents without overwriting existing or soft-deleted
    /// records.
    fn seed_presets(&self, presets: &[AgentPreset]) -> SettingsResult<()>;
}

/// Cross-domain guard coordinating catalog and proxy mutations with the agent
/// runtime (`plangent-node` implements it over `plangent-agents`).
#[async_trait::async_trait]
pub trait AgentRuntimeGuard: Send + Sync {
    /// Acquires exclusive mutation access for `use_proxy` changes and agent
    /// deletion. Returns `Conflict` (409) while the agent has active work,
    /// loading, probes, queued prompts or pending permissions; idle sessions
    /// are closed before returning.
    async fn prepare_agent_mutation(&self, agent_id: &str) -> SettingsResult<Box<dyn Send + Sync>>;

    /// Called after a soft-delete: stores `deletedAgentName` in session
    /// metadata, clears cached ACP options and install state.
    fn on_agent_deleted(&self, agent_id: &str, display_name: &str) -> SettingsResult<()>;

    /// Called after an update with the connection/install change flags.
    fn on_agent_updated(
        &self,
        agent_id: &str,
        connection_changed: bool,
        install_changed: bool,
    ) -> SettingsResult<()>;

    /// Called after proxy settings are saved or cleared so the runtime can
    /// close tunnels using the previous upstream synchronously.
    fn on_proxy_config_changed(&self, connection: Option<ProxyConnection>) -> SettingsResult<()>;
}

/// Cross-domain cleanup of `projects.default_agent_id` when an agent is
/// deleted (`plangent-node` implements it over `plangent-projects`).
pub trait ProjectAgentCleaner: Send + Sync {
    /// Clears project defaults that pointed at the deleted agent.
    fn clear_default_agent(&self, agent_id: &str) -> SettingsResult<()>;
}

/// Default no-op runtime guard used by the synchronous SQLite facade until the
/// composition root installs the real bridge.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopAgentRuntimeGuard;

#[async_trait::async_trait]
impl AgentRuntimeGuard for NoopAgentRuntimeGuard {
    async fn prepare_agent_mutation(
        &self,
        _agent_id: &str,
    ) -> SettingsResult<Box<dyn Send + Sync>> {
        Ok(Box::new(()))
    }

    fn on_agent_deleted(&self, _agent_id: &str, _display_name: &str) -> SettingsResult<()> {
        Ok(())
    }

    fn on_agent_updated(
        &self,
        _agent_id: &str,
        _connection_changed: bool,
        _install_changed: bool,
    ) -> SettingsResult<()> {
        Ok(())
    }

    fn on_proxy_config_changed(&self, _connection: Option<ProxyConnection>) -> SettingsResult<()> {
        Ok(())
    }
}

/// Default no-op project cleaner used by the synchronous SQLite facade until
/// the composition root installs the real bridge.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopProjectAgentCleaner;

impl ProjectAgentCleaner for NoopProjectAgentCleaner {
    fn clear_default_agent(&self, _agent_id: &str) -> SettingsResult<()> {
        Ok(())
    }
}

/// Access to the project/group slice required for settings inheritance.
pub trait ProjectSettingsLookup: Send + Sync {
    /// Reads the stored Git settings and defaults of a project or group;
    /// `None` when the record does not exist.
    fn get_project_settings(&self, id: &str) -> SettingsResult<Option<ProjectSettingsRecord>>;
}
