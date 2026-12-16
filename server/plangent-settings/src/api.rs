//! Public facade of the settings domain.
//!
//! [`Settings`] assembles the app-wide settings, the hierarchical Git
//! settings, agent selection and the agent-proxy configuration over a
//! caller-provided `app_settings` repository, secret vault and project slice.
//! It contains no business logic and no SQL: every method delegates to
//! `services/`.

use std::sync::Arc;

use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::secrets::SecretVault;
use serde_json::Value;

use crate::models::{
    AgentChoice, AgentChoiceInput, AgentProxySettings, AppSetting, ExplicitAgentOverride,
    GitSettings, PartialGitSettings, ProxyConnection, ResolvedGitSettings, SavedAgentProxy,
    SettingsResult, WorkspacePort,
};
use crate::repositories::sqlite::{init_sqlite_schema, SqliteSettingsRepository};
use crate::repositories::{ProjectSettingsLookup, SettingsRepository};
use crate::services;

/// Fully assembled settings domain.
pub struct Settings {
    repo: Arc<dyn SettingsRepository>,
    vault: Arc<dyn SecretVault>,
    projects: Arc<dyn ProjectSettingsLookup>,
}

impl Settings {
    /// Builds the facade for any repository, vault and project lookup
    /// (SQLite and the Node-owned vault today; mocks and PostgreSQL later).
    pub fn new(
        repo: Arc<dyn SettingsRepository>,
        vault: Arc<dyn SecretVault>,
        projects: Arc<dyn ProjectSettingsLookup>,
    ) -> Self {
        Self {
            repo,
            vault,
            projects,
        }
    }

    /// Convenience factory for the standard SQLite storage.
    pub fn with_sqlite(
        db: SqliteDatabase,
        vault: Arc<dyn SecretVault>,
        projects: Arc<dyn ProjectSettingsLookup>,
    ) -> Self {
        Self::new(Arc::new(SqliteSettingsRepository::new(db)), vault, projects)
    }

    /// Applies the minimal DDL of `app_settings` (standalone SQLite tests
    /// only; Node owns production migrations).
    pub fn init_sqlite_schema(db: &SqliteDatabase) -> SettingsResult<()> {
        init_sqlite_schema(db)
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

    /// Validates, encrypts and stores the proxy settings using the facade's
    /// vault.
    pub fn save_agent_proxy(&self, input: &Value) -> SettingsResult<SavedAgentProxy> {
        services::agent_proxy::save_agent_proxy(self.repo.as_ref(), self.vault.as_ref(), input)
    }

    /// Validates, encrypts and stores the proxy settings using an explicitly
    /// given vault.
    pub fn save_agent_proxy_with(
        &self,
        input: &Value,
        vault: &dyn SecretVault,
    ) -> SettingsResult<SavedAgentProxy> {
        services::agent_proxy::save_agent_proxy(self.repo.as_ref(), vault, input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AgentPurpose, SettingSource, SettingsError};
    use crate::test_support::{record, StubProjects};
    use plangent_platform::secrets::InMemoryVault;
    use serde_json::json;

    fn facade() -> (Settings, Arc<StubProjects>) {
        let db = SqliteDatabase::open_in_memory().expect("open database");
        Settings::init_sqlite_schema(&db).expect("schema");
        let projects = Arc::new(StubProjects::new());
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
        let settings = Settings::with_sqlite(db, Arc::new(InMemoryVault::new()), projects.clone());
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

        let saved = settings
            .save_agent_proxy(&json!({
                "url": "http://proxy.example:3128",
                "username": "alice",
                "password": "secret",
            }))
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
        let saved_with = settings
            .save_agent_proxy_with(
                &json!({
                    "url": "socks5://proxy.example:1080",
                    "username": "bob",
                    "password": "other",
                }),
                &InMemoryVault::new(),
            )
            .expect("explicit vault");
        assert_eq!(saved_with.settings.username, "bob");
        assert_eq!(saved_with.connection.unwrap().password, "other");
    }
}
