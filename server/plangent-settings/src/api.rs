//! Public facade of the settings domain.
//!
//! [`Settings`] assembles the app-wide settings, the hierarchical Git
//! settings, the agent catalog and presets, agent selection and the
//! agent-proxy configuration over caller-provided repositories, a secret vault
//! and a project slice. It contains no business logic and no SQL: every method
//! delegates to `services/`.

use std::sync::Arc;

use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::secrets::SecretVault;
use plangent_projects::Projects;
use serde_json::Value;

use crate::models::{
    AgentChoice, AgentChoiceInput, AgentInput, AgentPatch, AgentPreset, AgentProxySettings,
    AgentRecord, AppSetting, CodeReviewSkillSelection, ExplicitAgentOverride,
    FeedbackSettingsScope, FeedbackSettingsState, GitSettings, InstructionTextState,
    LibraryAvailability, LibraryItemFilter, LibraryItemRecord, LibraryItemType,
    LibraryItemWithContent, LibraryScope, MaterialReviewSkillType, PartialGitSettings,
    ProxyConnection, ResolvedGitSettings, ResolvedInstructionText, ResolvedLibraryItem,
    ResolvedRestrictionRule, ResolvedReviewSkill, RestrictionRuleInput, RestrictionRuleOverrides,
    RestrictionRuleRecord, RestrictionScope, ReviewSkillSummary, SaveFeedbackSettingsInput,
    SettingsError, SettingsResult, WorkspacePort,
};
use crate::repositories::sqlite::{init_sqlite_schema, SqliteSettingsRepository};
use crate::repositories::{
    AgentsRepository, InstructionsRepository, RestrictionRulesRepository, SettingsRepository,
};
use crate::services;

/// Fully assembled settings domain.
pub struct Settings {
    repo: Arc<dyn SettingsRepository>,
    restrictions: Arc<dyn RestrictionRulesRepository>,
    agents: Arc<dyn AgentsRepository>,
    instructions: Arc<dyn InstructionsRepository>,
    vault: Arc<dyn SecretVault>,
    projects: Arc<Projects>,
}

/// Placeholder used only by the legacy separate-repository constructor until
/// the caller installs an agents repository through
/// [`Settings::with_agents_repository`].
struct EmptyAgentsRepository;

impl AgentsRepository for EmptyAgentsRepository {
    fn list(&self, _active_only: bool) -> SettingsResult<Vec<AgentRecord>> {
        Ok(Vec::new())
    }

    fn list_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
        _active_only: bool,
    ) -> SettingsResult<Vec<AgentRecord>> {
        Ok(Vec::new())
    }

    fn list_all_including_deleted(&self) -> SettingsResult<Vec<AgentRecord>> {
        Ok(Vec::new())
    }

    fn list_all_including_deleted_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
    ) -> SettingsResult<Vec<AgentRecord>> {
        Ok(Vec::new())
    }

    fn get(&self, _id: &str) -> SettingsResult<Option<AgentRecord>> {
        Ok(None)
    }

    fn get_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
        _id: &str,
    ) -> SettingsResult<Option<AgentRecord>> {
        Ok(None)
    }

    fn create(&self, _input: &AgentInput) -> SettingsResult<AgentRecord> {
        Err(SettingsError::Internal {
            message: "Agent catalog repository is not configured".to_string(),
        })
    }

    fn update(&self, _id: &str, _patch: &AgentPatch) -> SettingsResult<Option<AgentRecord>> {
        Ok(None)
    }

    fn update_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
        _id: &str,
        _patch: &AgentPatch,
    ) -> SettingsResult<Option<AgentRecord>> {
        Ok(None)
    }

    fn soft_delete(&self, _id: &str) -> SettingsResult<Option<AgentRecord>> {
        Ok(None)
    }

    fn pending_deletion(&self, _id: &str) -> SettingsResult<Option<String>> {
        Ok(None)
    }

    fn finish_deletion(&self, _id: &str) -> SettingsResult<()> {
        Ok(())
    }

    fn seed_presets(&self, _presets: &[AgentPreset]) -> SettingsResult<()> {
        Ok(())
    }
}

/// Placeholder used only by the legacy separate-repository constructor until
/// callers use [`Settings::new`] or [`Settings::with_sqlite`].
struct MissingInstructionsRepository;

impl MissingInstructionsRepository {
    fn error() -> SettingsError {
        SettingsError::Internal {
            message: "Instructions repository is not configured".to_string(),
        }
    }
}

impl InstructionsRepository for MissingInstructionsRepository {
    fn list_library_items(
        &self,
        _filter: &LibraryItemFilter,
    ) -> SettingsResult<Vec<LibraryItemRecord>> {
        Err(Self::error())
    }

    fn list_library_items_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
        _filter: &LibraryItemFilter,
    ) -> SettingsResult<Vec<LibraryItemRecord>> {
        Err(Self::error())
    }

    fn list_library_items_with_content(
        &self,
        _filter: &LibraryItemFilter,
    ) -> SettingsResult<Vec<LibraryItemWithContent>> {
        Err(Self::error())
    }

    fn get_library_item(&self, _id: &str) -> SettingsResult<Option<LibraryItemWithContent>> {
        Err(Self::error())
    }

    fn get_library_item_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
        _id: &str,
    ) -> SettingsResult<Option<LibraryItemWithContent>> {
        Err(Self::error())
    }

    fn list_library_items_with_content_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
        _filter: &LibraryItemFilter,
    ) -> SettingsResult<Vec<LibraryItemWithContent>> {
        Err(Self::error())
    }

    fn project_info_in_tx(
        &self,
        _tx: &plangent_platform::db::sqlite::SqliteTransaction<'_>,
        _id: &str,
    ) -> SettingsResult<Option<crate::models::InstructionProjectInfo>> {
        Err(Self::error())
    }

    fn insert_library_item_in_tx(
        &self,
        _tx: &mut plangent_platform::db::sqlite::SqliteTransaction<'_>,
        _values: &crate::models::LibraryItemWriteValues,
    ) -> SettingsResult<LibraryItemWithContent> {
        Err(Self::error())
    }

    fn update_library_item_in_tx(
        &self,
        _tx: &mut plangent_platform::db::sqlite::SqliteTransaction<'_>,
        _values: &crate::models::LibraryItemWriteValues,
    ) -> SettingsResult<LibraryItemWithContent> {
        Err(Self::error())
    }

    fn delete_library_item_in_tx(
        &self,
        _tx: &mut plangent_platform::db::sqlite::SqliteTransaction<'_>,
        _id: &str,
    ) -> SettingsResult<bool> {
        Err(Self::error())
    }

    fn set_library_excluded_in_tx(
        &self,
        _tx: &mut plangent_platform::db::sqlite::SqliteTransaction<'_>,
        _item_id: &str,
        _project_id: &str,
        _excluded: bool,
    ) -> SettingsResult<()> {
        Err(Self::error())
    }

    fn set_library_override_in_tx(
        &self,
        _tx: &mut plangent_platform::db::sqlite::SqliteTransaction<'_>,
        _item_id: &str,
        _agent_type: &str,
        _content: Option<&str>,
    ) -> SettingsResult<LibraryItemWithContent> {
        Err(Self::error())
    }

    fn copy_library_overrides_in_tx(
        &self,
        _tx: &mut plangent_platform::db::sqlite::SqliteTransaction<'_>,
        _from_id: &str,
        _to_id: &str,
    ) -> SettingsResult<Vec<String>> {
        Err(Self::error())
    }
}

impl Settings {
    /// Builds the facade for a repository implementing all settings storage
    /// contracts, a vault and a project lookup (SQLite and the Node-owned
    /// vault today; mocks and PostgreSQL later).
    pub fn new<R>(repo: Arc<R>, vault: Arc<dyn SecretVault>, projects: Arc<Projects>) -> Self
    where
        R: SettingsRepository
            + RestrictionRulesRepository
            + AgentsRepository
            + InstructionsRepository
            + 'static,
    {
        let settings_repo: Arc<dyn SettingsRepository> = repo.clone();
        let restrictions_repo: Arc<dyn RestrictionRulesRepository> = repo.clone();
        let agents_repo: Arc<dyn AgentsRepository> = repo.clone();
        let instructions_repo: Arc<dyn InstructionsRepository> = repo;
        Self::assemble(
            settings_repo,
            restrictions_repo,
            agents_repo,
            instructions_repo,
            vault,
            projects,
        )
    }

    /// Builds the facade from separate storage contracts.
    pub fn with_repositories(
        repo: Arc<dyn SettingsRepository>,
        restrictions: Arc<dyn RestrictionRulesRepository>,
        vault: Arc<dyn SecretVault>,
        projects: Arc<Projects>,
    ) -> Self {
        Self::assemble(
            repo,
            restrictions,
            Arc::new(EmptyAgentsRepository),
            Arc::new(MissingInstructionsRepository),
            vault,
            projects,
        )
    }

    fn assemble(
        repo: Arc<dyn SettingsRepository>,
        restrictions: Arc<dyn RestrictionRulesRepository>,
        agents: Arc<dyn AgentsRepository>,
        instructions: Arc<dyn InstructionsRepository>,
        vault: Arc<dyn SecretVault>,
        projects: Arc<Projects>,
    ) -> Self {
        Self {
            repo,
            restrictions,
            agents,
            instructions,
            vault,
            projects,
        }
    }

    pub(crate) fn instructions_repository(&self) -> &dyn InstructionsRepository {
        self.instructions.as_ref()
    }

    pub(crate) fn agents_repository(&self) -> &dyn AgentsRepository {
        self.agents.as_ref()
    }

    pub(crate) fn settings_repository(&self) -> &dyn SettingsRepository {
        self.repo.as_ref()
    }

    pub(crate) fn secret_vault(&self) -> &dyn SecretVault {
        self.vault.as_ref()
    }

    /// Installs an explicit agent catalog repository (used with separate
    /// storage contracts and in-memory tests).
    pub fn with_agents_repository(mut self, agents: Arc<dyn AgentsRepository>) -> Self {
        self.agents = agents;
        self
    }

    /// Convenience factory for the standard SQLite storage.
    pub fn with_sqlite(
        db: SqliteDatabase,
        vault: Arc<dyn SecretVault>,
        projects: Arc<Projects>,
    ) -> Self {
        Self::new(Arc::new(SqliteSettingsRepository::new(db)), vault, projects)
    }

    /// Applies the minimal DDL of the settings tables (standalone SQLite tests
    /// only; Node owns production migrations).
    pub fn init_sqlite_schema(db: &SqliteDatabase) -> SettingsResult<()> {
        init_sqlite_schema(db)
    }

    // Instruction library (`library_items`, targets, exclusions, overrides)

    /// Lists stored library item metadata matching `filter`.
    pub fn list_library_items(
        &self,
        filter: LibraryItemFilter,
    ) -> SettingsResult<Vec<LibraryItemRecord>> {
        services::instructions::list_library_items(self.instructions.as_ref(), &filter)
    }

    /// Reads one library item with content and agent overrides.
    pub fn get_library_item(&self, id: &str) -> SettingsResult<Option<LibraryItemWithContent>> {
        services::instructions::get_library_item(self.instructions.as_ref(), id)
    }

    /// Items applicable to a project or group, with their origin.
    pub fn library_items_for(
        &self,
        project_id: &str,
        item_type: Option<LibraryItemType>,
    ) -> SettingsResult<Vec<ResolvedLibraryItem>> {
        services::instructions::library_items_for(
            self.instructions.as_ref(),
            self.projects.as_ref(),
            project_id,
            item_type,
        )
    }

    /// Effective instruction text with the built-in fallback.
    pub fn resolve_instruction_text(
        &self,
        item_type: LibraryItemType,
        project_id: Option<&str>,
    ) -> SettingsResult<ResolvedInstructionText> {
        services::instructions::resolve_instruction_text(
            self.instructions.as_ref(),
            self.projects.as_ref(),
            item_type,
            project_id,
        )
    }

    /// Full state of the instruction editor for a type, scope and project.
    pub fn instruction_text_state(
        &self,
        item_type: LibraryItemType,
        scope: LibraryScope,
        project_id: Option<&str>,
    ) -> SettingsResult<InstructionTextState> {
        services::instructions::instruction_text_state(
            self.instructions.as_ref(),
            self.projects.as_ref(),
            item_type,
            scope,
            project_id,
        )
    }

    /// Active review skills available to a project in `direct → group →
    /// global` order.
    pub fn list_review_skills(
        &self,
        item_type: LibraryItemType,
        project_id: &str,
    ) -> SettingsResult<Vec<ReviewSkillSummary>> {
        services::instructions::list_review_skills(
            self.instructions.as_ref(),
            self.projects.as_ref(),
            item_type,
            project_id,
        )
    }

    /// Resolves the code review skill without falling back to another skill.
    pub fn resolve_code_review_skill(
        &self,
        project_id: &str,
        selection: CodeReviewSkillSelection,
    ) -> SettingsResult<Option<ResolvedReviewSkill>> {
        services::instructions::resolve_code_review_skill(
            self.instructions.as_ref(),
            self.projects.as_ref(),
            project_id,
            selection,
        )
    }

    /// Resolves a material review skill with nearest-available fallback.
    pub fn resolve_material_review_skill(
        &self,
        item_type: MaterialReviewSkillType,
        project_id: &str,
        skill_id: Option<&str>,
    ) -> SettingsResult<Option<ResolvedReviewSkill>> {
        services::instructions::resolve_material_review_skill(
            self.instructions.as_ref(),
            self.projects.as_ref(),
            item_type,
            project_id,
            skill_id,
        )
    }

    /// Validates and normalizes requested item availability.
    pub fn validate_library_availability(
        &self,
        input: LibraryAvailability,
    ) -> SettingsResult<LibraryAvailability> {
        services::instructions::validate_library_availability(self.projects.as_ref(), input)
    }

    // Agent catalog (`agents`) and presets

    /// All built-in agent presets in stable declaration order.
    pub fn agent_presets() -> Vec<AgentPreset> {
        services::agent_presets::agent_presets()
    }

    /// Preset of a seeded built-in agent id (`agent-claude`, `agent-codex`).
    pub fn preset_for_agent_id(agent_id: &str) -> Option<AgentPreset> {
        services::agent_presets::preset_for_agent_id(agent_id)
    }

    /// Seeds built-in agents without overwriting existing or deleted rows.
    pub fn initialize_agent_presets(&self) -> SettingsResult<()> {
        services::agent_presets::initialize_agent_presets(self.agents.as_ref())
    }

    /// Lists non-deleted agents; `active_only` hides inactive agents too.
    pub fn list_agents(&self, active_only: bool) -> SettingsResult<Vec<AgentRecord>> {
        services::agents::list_agents(self.agents.as_ref(), active_only)
    }

    /// Lists every agent row, including soft-deleted records.
    pub fn list_all_agents(&self) -> SettingsResult<Vec<AgentRecord>> {
        services::agents::list_all_agents(self.agents.as_ref())
    }

    /// Reads one non-deleted agent.
    pub fn get_agent(&self, id: &str) -> SettingsResult<Option<AgentRecord>> {
        services::agents::get_agent(self.agents.as_ref(), id)
    }

    /// Validates and inserts a new agent.
    pub fn create_agent(&self, input: AgentInput) -> SettingsResult<AgentRecord> {
        services::agents::create_agent(self.agents.as_ref(), input)
    }

    /// Name of a soft-deleted agent whose file cleanup has not finished yet.
    pub fn pending_deletion(&self, id: &str) -> SettingsResult<Option<String>> {
        self.agents.pending_deletion(id)
    }

    /// Stores adapter arguments discovered by the runtime CLI update.
    pub fn persist_agent_acp_args(
        &self,
        id: &str,
        acp_args: Vec<String>,
    ) -> SettingsResult<Option<AgentRecord>> {
        services::agents::update_agent(
            self.agents.as_ref(),
            id,
            AgentPatch {
                acp_args: Some(acp_args),
                ..AgentPatch::default()
            },
        )
        .map(|outcome| outcome.map(|outcome| outcome.agent))
    }

    // General app settings (`app_settings`)

    /// Reads one of the generic settings keys; an absent row reads as an empty
    /// value.
    pub fn read_setting(&self, key: &str) -> SettingsResult<AppSetting> {
        services::app_settings::read_setting(self.repo.as_ref(), key)
    }

    /// Validates and writes one of the generic settings keys.
    pub fn write_setting(&self, key: &str, value: &str) -> SettingsResult<()> {
        services::app_settings::write_setting(self.repo.as_ref(), key, value)
    }

    // Feedback («Замечания») settings

    /// Effective feedback settings of a scope with inheritance sources.
    pub fn get_feedback_settings(
        &self,
        scope: FeedbackSettingsScope,
        scope_id: Option<&str>,
    ) -> SettingsResult<FeedbackSettingsState> {
        let projects = self.projects.as_ref();
        let lookup_group = |id: &str| -> SettingsResult<Option<Option<String>>> {
            Ok(projects.get_project(id)?.map(|project| project.group_id))
        };
        services::feedback_settings::get_feedback_settings(
            self.repo.as_ref(),
            &lookup_group,
            scope,
            scope_id,
        )
    }

    /// Validates and saves feedback settings of a scope.
    pub fn save_feedback_settings(
        &self,
        scope: FeedbackSettingsScope,
        scope_id: Option<&str>,
        input: SaveFeedbackSettingsInput,
    ) -> SettingsResult<FeedbackSettingsState> {
        let projects = self.projects.as_ref();
        let agents = self.agents.as_ref();
        let lookup_group = |id: &str| -> SettingsResult<Option<Option<String>>> {
            Ok(projects.get_project(id)?.map(|project| project.group_id))
        };
        let lookup_agent = |id: &str| -> SettingsResult<bool> { Ok(agents.get(id)?.is_some()) };
        services::feedback_settings::save_feedback_settings(
            self.repo.as_ref(),
            &lookup_group,
            &lookup_agent,
            scope,
            scope_id,
            input,
        )
    }

    // Hierarchical Git settings

    /// Built-in Git settings.
    pub fn default_git_settings() -> GitSettings {
        services::git_settings::default_git_settings()
    }

    /// Drops the project-only fields from group settings.
    pub fn without_project_only(settings: &PartialGitSettings) -> PartialGitSettings {
        services::git_settings::without_project_only(settings)
    }

    /// Parses a `NAME=PORT` entry of `workspace_ports`.
    pub fn parse_port_setting(entry: &str) -> SettingsResult<WorkspacePort> {
        services::git_settings::parse_port_setting(entry)
    }

    /// Validates a stored `git_settings` object.
    pub fn validate_git_settings(value: &Value) -> SettingsResult<PartialGitSettings> {
        services::git_settings::validate_git_settings(value)
    }

    /// Reads stored `git_settings` tolerantly, migrating legacy field names.
    pub fn parse_stored_git_settings(value: &Value) -> PartialGitSettings {
        services::git_settings::stored_git_settings(value)
    }

    /// Effective values and per-field sources of the four levels.
    pub fn resolve_git_settings(
        group: &PartialGitSettings,
        project: &PartialGitSettings,
        global: &PartialGitSettings,
    ) -> ResolvedGitSettings {
        services::git_settings::resolve_git_settings(group, project, global)
    }

    /// App-wide Git settings from «Настройки».
    pub fn global_git_settings(&self) -> SettingsResult<PartialGitSettings> {
        services::git_settings::global_git_settings(self.repo.as_ref())
    }

    /// Validates and stores the app-wide Git settings.
    pub fn save_global_git_settings(&self, value: &Value) -> SettingsResult<PartialGitSettings> {
        services::git_settings::save_global_git_settings(self.repo.as_ref(), value)
    }

    /// Effective settings of a project with its group and the app-wide level.
    pub fn effective_git_settings(&self, project_id: &str) -> SettingsResult<ResolvedGitSettings> {
        services::git_settings::effective_git_settings(
            self.repo.as_ref(),
            self.projects.as_ref(),
            project_id,
        )
    }

    // Agent selection by role

    /// Resolves the agent of an operation.
    pub fn resolve_agent_choice(
        &self,
        project_id: &str,
        input: AgentChoiceInput,
    ) -> SettingsResult<AgentChoice> {
        services::agent_selection::resolve_agent_choice(
            self.repo.as_ref(),
            self.projects.as_ref(),
            project_id,
            input,
        )
    }

    /// Agent that prepares commits and merge requests.
    pub fn git_agent(&self, project_id: &str) -> SettingsResult<AgentChoice> {
        services::agent_selection::git_agent(self.repo.as_ref(), self.projects.as_ref(), project_id)
    }

    /// Agent that reviews code with the developer.
    pub fn review_agent(
        &self,
        project_id: &str,
        explicit: Option<ExplicitAgentOverride>,
    ) -> SettingsResult<AgentChoice> {
        services::agent_selection::review_agent(
            self.repo.as_ref(),
            self.projects.as_ref(),
            project_id,
            explicit,
        )
    }

    /// Agent that executes review remarks.
    pub fn fixer_agent(
        &self,
        project_id: &str,
        explicit: Option<ExplicitAgentOverride>,
    ) -> SettingsResult<AgentChoice> {
        services::agent_selection::fixer_agent(
            self.repo.as_ref(),
            self.projects.as_ref(),
            project_id,
            explicit,
        )
    }

    /// Agent that resolves merge/rebase conflicts.
    pub fn conflict_agent(&self, project_id: &str) -> SettingsResult<AgentChoice> {
        services::agent_selection::conflict_agent(
            self.repo.as_ref(),
            self.projects.as_ref(),
            project_id,
        )
    }

    /// Agent that supervises stuck queue steps.
    pub fn orchestrator_agent(
        &self,
        project_id: &str,
        explicit: Option<ExplicitAgentOverride>,
    ) -> SettingsResult<AgentChoice> {
        services::agent_selection::orchestrator_agent(
            self.repo.as_ref(),
            self.projects.as_ref(),
            project_id,
            explicit,
        )
    }

    /// Agent that executes queue steps.
    pub fn queue_agent(
        &self,
        project_id: &str,
        explicit: Option<ExplicitAgentOverride>,
    ) -> SettingsResult<AgentChoice> {
        services::agent_selection::queue_agent(
            self.repo.as_ref(),
            self.projects.as_ref(),
            project_id,
            explicit,
        )
    }

    // Agent proxy

    /// Public proxy settings (without the password).
    pub fn agent_proxy_settings(&self) -> SettingsResult<AgentProxySettings> {
        services::agent_proxy::agent_proxy_settings(self.repo.as_ref())
    }

    /// Decrypted proxy connection using the facade's vault.
    pub fn agent_proxy_connection(&self) -> SettingsResult<ProxyConnection> {
        services::agent_proxy::agent_proxy_connection(self.repo.as_ref(), self.vault.as_ref())
    }

    /// Decrypted proxy connection using an explicitly given vault (the
    /// synchronous N-API path passes a vault bound to the calling JS thread).
    pub fn agent_proxy_connection_with(
        &self,
        vault: &dyn SecretVault,
    ) -> SettingsResult<ProxyConnection> {
        services::agent_proxy::agent_proxy_connection(self.repo.as_ref(), vault)
    }

    // Agent restriction rules (`restriction_rules`)

    /// Rules of a level or, for a project, its own and inherited rules.
    pub fn list_restriction_rules(
        &self,
        scope: RestrictionScope,
        target_id: Option<&str>,
    ) -> SettingsResult<Vec<ResolvedRestrictionRule>> {
        services::restrictions::list_restriction_rules(
            self.restrictions.as_ref(),
            self.projects.as_ref(),
            scope,
            target_id,
        )
    }

    /// Active rules effective for a project.
    pub fn effective_restriction_rules(
        &self,
        project_id: &str,
    ) -> SettingsResult<Vec<ResolvedRestrictionRule>> {
        services::restrictions::effective_restriction_rules(
            self.restrictions.as_ref(),
            self.projects.as_ref(),
            project_id,
        )
    }

    /// Creates a validated restriction rule.
    pub fn create_restriction_rule(
        &self,
        input: RestrictionRuleInput,
    ) -> SettingsResult<RestrictionRuleRecord> {
        services::restrictions::create_restriction_rule(
            self.restrictions.as_ref(),
            self.projects.as_ref(),
            input,
        )
    }

    /// Updates an existing restriction rule.
    pub fn update_restriction_rule(
        &self,
        id: &str,
        input: RestrictionRuleInput,
    ) -> SettingsResult<RestrictionRuleRecord> {
        services::restrictions::update_restriction_rule(
            self.restrictions.as_ref(),
            self.projects.as_ref(),
            id,
            input,
        )
    }

    /// Deletes a restriction rule.
    pub fn delete_restriction_rule(&self, id: &str) -> SettingsResult<()> {
        services::restrictions::delete_restriction_rule(self.restrictions.as_ref(), id)
    }

    /// Excludes or restores an inherited rule for one project.
    pub fn set_restriction_rule_excluded(
        &self,
        rule_id: &str,
        project_id: &str,
        excluded: bool,
    ) -> SettingsResult<RestrictionRuleRecord> {
        services::restrictions::set_restriction_rule_excluded(
            self.restrictions.as_ref(),
            self.projects.as_ref(),
            rule_id,
            project_id,
            excluded,
        )
    }

    /// Atomically detaches an inherited rule into a project copy with
    /// optional partial overrides.
    pub fn detach_restriction_rule(
        &self,
        rule_id: &str,
        project_id: &str,
        overrides: Option<RestrictionRuleOverrides>,
    ) -> SettingsResult<RestrictionRuleRecord> {
        services::restrictions::detach_restriction_rule(
            self.restrictions.as_ref(),
            self.projects.as_ref(),
            rule_id,
            project_id,
            overrides,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        AgentPurpose, RestrictionAction, RestrictionMatchMode, RestrictionRuleKind, SettingSource,
        SettingsError,
    };
    use crate::test_support::{record, TestProjects};
    use plangent_platform::secrets::InMemoryVault;
    use serde_json::json;

    fn facade() -> (Settings, TestProjects) {
        let db = SqliteDatabase::open_in_memory().expect("open database");
        Settings::init_sqlite_schema(&db).expect("schema");
        let projects = TestProjects::new();
        projects.insert(record(
            "project",
            false,
            None,
            Settings::validate_git_settings(&json!({
                "git_agent_id": "git-agent",
                "git_agent_model": "model",
            }))
            .expect("settings"),
            Some("default-agent"),
        ));
        let settings = Settings::with_sqlite(db, Arc::new(InMemoryVault::new()), projects.shared());
        (settings, projects)
    }

    #[test]
    fn delegates_general_settings_to_the_repository() {
        let (settings, _) = facade();
        assert_eq!(
            settings.read_setting("improvement-notes").unwrap().value,
            ""
        );
        settings
            .write_setting("improvement-notes", "note")
            .expect("write");
        assert_eq!(
            settings.read_setting("improvement-notes").unwrap().value,
            "note"
        );
        assert!(matches!(
            settings.read_setting("unknown").unwrap_err(),
            SettingsError::NotFound { .. }
        ));
    }

    #[test]
    fn delegates_static_git_helpers() {
        let defaults = Settings::default_git_settings();
        assert_eq!(defaults.finish_scenario, "nothing");
        let port = Settings::parse_port_setting("PORT=3000").expect("port");
        assert_eq!(port.port, 3000);
        let parsed =
            Settings::validate_git_settings(&json!({ "auto_review": true })).expect("valid");
        assert_eq!(parsed.auto_review, Some(true));
        let legacy = Settings::parse_stored_git_settings(&json!({
            "review_agent_policy": "ask",
            "auto_review": true,
        }));
        assert_eq!(legacy.fixer_agent_policy.as_deref(), Some("ask"));
        assert_eq!(legacy.auto_review, Some(true));
        let resolved = Settings::resolve_git_settings(
            &PartialGitSettings::default(),
            &parsed,
            &PartialGitSettings::default(),
        );
        assert!(resolved.values.auto_review);
        assert_eq!(resolved.sources["auto_review"], SettingSource::Project);
        let group = Settings::validate_git_settings(&json!({
            "base_branch": "main",
            "mr_assignees": ["alice"],
            "review_skill_id": "skill",
            "auto_review": true,
        }))
        .expect("valid group settings");
        let filtered = Settings::without_project_only(&group);
        assert!(!filtered.is_set("base_branch"));
        assert!(!filtered.is_set("mr_assignees"));
        assert!(!filtered.is_set("review_skill_id"));
        assert!(filtered.is_set("auto_review"));
    }

    #[test]
    fn delegates_global_and_effective_git_settings() {
        let (settings, _) = facade();
        let saved = settings
            .save_global_git_settings(&json!({ "base_branch": "main" }))
            .expect("save");
        assert_eq!(saved.base_branch.as_deref(), Some("main"));
        assert_eq!(settings.global_git_settings().expect("global"), saved);
        let effective = settings
            .effective_git_settings("project")
            .expect("effective");
        assert_eq!(effective.values.base_branch, "main");
        assert_eq!(effective.sources["base_branch"], SettingSource::Global);
        let error = settings.effective_git_settings("missing").unwrap_err();
        assert!(matches!(error, SettingsError::NotFound { .. }));
    }

    #[test]
    fn delegates_agent_selection_to_the_project_lookup() {
        let (settings, _) = facade();
        assert_eq!(
            settings.git_agent("project").expect("git agent"),
            AgentChoice {
                agent_id: "git-agent".into(),
                model: "model".into(),
                effort: String::new(),
            }
        );
        assert_eq!(
            settings
                .resolve_agent_choice(
                    "project",
                    AgentChoiceInput {
                        purpose: Some(AgentPurpose::Git),
                        ..AgentChoiceInput::default()
                    },
                )
                .expect("choice")
                .model,
            "model"
        );
        let review = settings
            .review_agent(
                "project",
                Some(ExplicitAgentOverride {
                    model: Some("explicit".into()),
                    ..ExplicitAgentOverride::default()
                }),
            )
            .expect("review agent falls back to the project default");
        assert_eq!(review.agent_id, "default-agent");
        assert_eq!(review.model, "explicit");
        assert_eq!(
            settings
                .fixer_agent("project", None)
                .expect("fixer agent falls back to the project default")
                .agent_id,
            "default-agent"
        );
        assert_eq!(
            settings
                .conflict_agent("project")
                .expect("conflict")
                .agent_id,
            "git-agent",
            "conflict falls back to the git role"
        );
        assert_eq!(
            settings
                .orchestrator_agent("project", None)
                .expect("orchestrator")
                .agent_id,
            "default-agent"
        );
        assert_eq!(
            settings
                .queue_agent("project", None)
                .expect("queue")
                .agent_id,
            "default-agent"
        );
    }

    #[test]
    fn delegates_proxy_storage_and_the_explicit_vault() {
        let (settings, _) = facade();
        assert_eq!(
            settings.agent_proxy_settings().unwrap(),
            AgentProxySettings::default()
        );
        let error = settings.agent_proxy_connection().unwrap_err();
        assert_eq!(error.status(), 400);
        assert!(matches!(error, SettingsError::Validation { .. }));

        let saved = crate::unchecked::save_agent_proxy(
            &settings,
            &json!({
                "url": "http://proxy.example:3128",
                "username": "alice",
                "password": "secret",
            }),
            None,
        )
        .expect("save");
        assert!(saved.settings.has_password);
        assert_eq!(saved.connection.unwrap().password, "secret");
        assert_eq!(
            settings
                .agent_proxy_connection()
                .expect("same vault")
                .password,
            "secret"
        );
        assert_eq!(
            settings
                .agent_proxy_connection_with(&InMemoryVault::new())
                .expect_err("foreign vault cannot decrypt")
                .code(),
            "vault_unavailable"
        );
        let saved_with = crate::unchecked::save_agent_proxy(
            &settings,
            &json!({
                "url": "socks5://proxy.example:1080",
                "username": "bob",
                "password": "other",
            }),
            Some(&InMemoryVault::new()),
        )
        .expect("explicit vault");
        assert_eq!(saved_with.settings.username, "bob");
        assert_eq!(saved_with.connection.unwrap().password, "other");
    }

    #[test]
    fn delegates_agent_catalog_storage() {
        let (settings, _) = facade();

        assert_eq!(Settings::agent_presets().len(), 7);
        assert_eq!(
            Settings::preset_for_agent_id("agent-claude").map(|preset| preset.id),
            Some("claude".to_string())
        );
        assert!(Settings::preset_for_agent_id("unknown").is_none());

        settings.initialize_agent_presets().expect("seed");
        let seeded = settings.list_agents(false).expect("list");
        assert_eq!(seeded.len(), 2);
        assert_eq!(seeded[0].id, "agent-claude");
        assert_eq!(seeded[1].id, "agent-codex");
        settings
            .initialize_agent_presets()
            .expect("seed idempotent");
        assert_eq!(settings.list_agents(false).expect("list").len(), 2);
        assert!(settings.get_agent("agent-codex").expect("get").is_some());

        let created = settings
            .create_agent(AgentInput {
                name: "API agent".to_string(),
                acp_command: "npx".to_string(),
                acp_args: vec!["adapter".to_string()],
                ..AgentInput::default()
            })
            .expect("create");
        assert_eq!(created.name, "API agent");
        assert!(!settings.list_agents(true).expect("active").is_empty());
        assert!(!settings.list_all_agents().expect("all").is_empty());
        assert!(settings.pending_deletion(&created.id).unwrap().is_none());
    }

    fn restriction_input(scope: RestrictionScope, target_id: Option<&str>) -> RestrictionRuleInput {
        RestrictionRuleInput {
            scope,
            target_id: target_id.map(str::to_string),
            kind: RestrictionRuleKind::Command,
            pattern: "rm -rf".to_string(),
            match_mode: RestrictionMatchMode::Substring,
            action: RestrictionAction::Ask,
            enabled: true,
            title: "Dangerous command".to_string(),
            description: String::new(),
        }
    }

    #[test]
    fn delegates_restriction_rules_to_sqlite() {
        let (settings, _) = facade();

        let global = settings
            .create_restriction_rule(restriction_input(RestrictionScope::Global, None))
            .expect("create global");
        let own = settings
            .create_restriction_rule(restriction_input(
                RestrictionScope::Project,
                Some("project"),
            ))
            .expect("create project rule");
        assert_eq!(
            settings
                .list_restriction_rules(RestrictionScope::Global, None)
                .expect("list global")
                .len(),
            1
        );
        let effective = settings
            .effective_restriction_rules("project")
            .expect("effective");
        assert_eq!(effective.len(), 2);
        assert_eq!(effective[0].origin, RestrictionScope::Global);
        assert_eq!(effective[1].origin, RestrictionScope::Project);

        let detached = settings
            .detach_restriction_rule(
                &global.id,
                "project",
                Some(RestrictionRuleOverrides {
                    action: Some(RestrictionAction::Deny),
                    ..RestrictionRuleOverrides::default()
                }),
            )
            .expect("detach");
        assert_eq!(detached.detached_from.as_deref(), Some(global.id.as_str()));
        assert_eq!(detached.action, RestrictionAction::Deny);
        let effective = settings
            .effective_restriction_rules("project")
            .expect("effective after detach");
        assert_eq!(effective.len(), 2);
        assert!(effective
            .iter()
            .all(|entry| entry.origin == RestrictionScope::Project));
        assert!(effective.iter().any(|entry| entry.rule.id == own.id));
        assert!(effective.iter().any(|entry| {
            entry.rule.id == detached.id && entry.rule.action == RestrictionAction::Deny
        }));

        let restored = settings
            .set_restriction_rule_excluded(&global.id, "project", false)
            .expect("restore parent");
        assert!(restored.excluded.is_empty());
        let effective = settings
            .effective_restriction_rules("project")
            .expect("effective after restore");
        assert_eq!(effective.len(), 3);

        let mut updated_input = restriction_input(RestrictionScope::Project, Some("project"));
        updated_input.title = "Updated".to_string();
        updated_input.enabled = false;
        let updated = settings
            .update_restriction_rule(&own.id, updated_input)
            .expect("update");
        assert_eq!(updated.title, "Updated");
        assert!(!updated.enabled);

        settings
            .delete_restriction_rule(&own.id)
            .expect("delete rule");
        assert!(matches!(
            settings.delete_restriction_rule(&own.id),
            Err(SettingsError::NotFound { .. })
        ));
        assert!(matches!(
            settings.effective_restriction_rules("missing"),
            Err(SettingsError::NotFound { .. })
        ));
    }
}
