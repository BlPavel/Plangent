//! Public facade of the Assistant domain.
//!
//! [`Assistant`] owns help access, safe inspection, proposal lifecycle and the
//! Assistant chat context registration. It reads other domains only through
//! their public facades and repositories; proposal application and
//! cross-domain writes belong to Level 3 `AssistantWorkflows`.

use std::path::PathBuf;
use std::sync::Arc;

use plangent_agents::models::CreateSessionInput;
use plangent_agents::repositories::sqlite::SqliteAgentSessionsRepository;
use plangent_agents::repositories::AgentSessionsRepository;
use plangent_chat::ports::ChatContext;
use plangent_chat::ChatService;
use plangent_integrations::repositories::sqlite::SqliteIntegrationsRepository;
use plangent_integrations::repositories::IntegrationsRepository;
use plangent_platform::db::sqlite::{SqliteDatabase, SqliteTransaction};
use plangent_projects::repositories::sqlite::SqliteProjectsRepository;
use plangent_projects::repositories::ProjectsRepository;
use plangent_projects::Projects;
use plangent_settings::repositories::sqlite::SqliteSettingsRepository;
use plangent_settings::repositories::{AgentsRepository, SettingsRepository};
use plangent_settings::Settings;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::chat_context::{AssistantChatContext, ASSISTANT_CONTEXT_KEY};
use crate::help;
use crate::inspect;
use crate::models::{
    AssistantError, AssistantResult, CreateAssistantSessionInput, CreateSettingsProposalInput,
    HelpTopicDocument, HelpTopicSummary, PlangentOverview, PlangentTargetSettings,
    ProposalFreshness, SettingsProposalScope, SettingsProposalStatus, SettingsProposalView,
    StoredSettingsProposal,
};
use crate::ports::McpConfigProvider;
use crate::proposals;
use crate::repositories::sqlite::SqliteSettingsProposalsRepository;
use crate::repositories::SettingsProposalsRepository;

/// Fully assembled Assistant domain.
pub struct Assistant {
    pub(crate) chat: Arc<ChatService>,
    pub(crate) settings: Arc<Settings>,
    pub(crate) projects: Arc<Projects>,
    pub(crate) help_dir: PathBuf,
    pub(crate) assistant_work_dir: PathBuf,
    pub(crate) settings_repo: Arc<dyn SettingsRepository>,
    pub(crate) agents_repo: Arc<dyn AgentsRepository>,
    pub(crate) projects_repo: Arc<dyn ProjectsRepository>,
    pub(crate) integrations_repo: Arc<dyn IntegrationsRepository>,
    sessions_repo: Arc<dyn AgentSessionsRepository>,
    proposals_repo: Arc<dyn SettingsProposalsRepository>,
}

impl Assistant {
    /// Builds the Assistant over the shared database and public domain facades.
    pub fn with_sqlite(
        db: SqliteDatabase,
        chat: Arc<ChatService>,
        settings: Arc<Settings>,
        projects: Arc<Projects>,
        help_dir: PathBuf,
        assistant_work_dir: PathBuf,
    ) -> Self {
        let settings_store = Arc::new(SqliteSettingsRepository::new(db.clone()));
        let settings_repo: Arc<dyn SettingsRepository> = settings_store.clone();
        let agents_repo: Arc<dyn AgentsRepository> = settings_store;
        let projects_repo: Arc<dyn ProjectsRepository> =
            Arc::new(SqliteProjectsRepository::new(db.clone()));
        let integrations_repo: Arc<dyn IntegrationsRepository> =
            Arc::new(SqliteIntegrationsRepository::new(db.clone()));
        let sessions_repo: Arc<dyn AgentSessionsRepository> =
            Arc::new(SqliteAgentSessionsRepository::new(db.clone()));
        let proposals_repo: Arc<dyn SettingsProposalsRepository> =
            Arc::new(SqliteSettingsProposalsRepository::new(db));
        Self {
            chat,
            settings,
            projects,
            help_dir,
            assistant_work_dir,
            settings_repo,
            agents_repo,
            projects_repo,
            integrations_repo,
            sessions_repo,
            proposals_repo,
        }
    }

    /// Applies the minimal DDL of `settings_proposals` for standalone tests.
    pub fn init_sqlite_schema(db: &SqliteDatabase) -> AssistantResult<()> {
        crate::repositories::sqlite::init_sqlite_schema(db)
    }

    /// Native `ChatContext` implementation for the `"assistant"` key.
    pub fn chat_context(self: &Arc<Self>, mcp: Arc<dyn McpConfigProvider>) -> Arc<dyn ChatContext> {
        Arc::new(AssistantChatContext::new(self.clone(), mcp))
    }

    // Assistant sessions -----------------------------------------------------

    /// Lists Assistant sessions (`role = 'assistant'`), newest first.
    pub fn list_sessions(&self) -> AssistantResult<Vec<plangent_agents::AgentSessionRecord>> {
        Ok(self
            .sessions_repo
            .list_sessions_by_role(ASSISTANT_CONTEXT_KEY)?)
    }

    /// Creates a global Assistant session (`project_id = None`,
    /// `policy = 'read-only'`) through `ChatService`.
    pub fn create_session(
        &self,
        input: CreateAssistantSessionInput,
    ) -> AssistantResult<plangent_agents::AgentSessionRecord> {
        let agent_id = input.agent_id.trim().to_string();
        if agent_id.is_empty() {
            return Err(AssistantError::validation("agent_id is required"));
        }
        let mut metadata = Map::new();
        if let Some(mode) = input
            .mode
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            metadata.insert("mode".to_string(), Value::String(mode.to_string()));
        }
        if !input.config.is_empty() {
            metadata.insert("config".to_string(), serde_json::to_value(&input.config)?);
        }
        let session = self.chat.create_session(CreateSessionInput {
            project_id: None,
            task_id: None,
            step_ids: Vec::new(),
            role: ASSISTANT_CONTEXT_KEY.to_string(),
            agent_id,
            model: input.model.unwrap_or_default(),
            title: input.title,
            policy: "read-only".to_string(),
            metadata: Value::Object(metadata),
        })?;
        Ok(session)
    }

    // Help -------------------------------------------------------------------

    /// Lists help topics from `help/index.json`.
    pub fn list_help_topics(&self) -> AssistantResult<Vec<HelpTopicSummary>> {
        help::list_topics(&self.help_dir)
    }

    /// Reads one help topic by exact slug from `help/index.json`.
    pub fn read_help_topic(&self, topic: &str) -> AssistantResult<HelpTopicDocument> {
        help::read_topic(&self.help_dir, topic)
    }

    // Inspection -------------------------------------------------------------

    /// Safe overview of projects, groups, sources, agents and global settings.
    pub fn get_overview(&self) -> AssistantResult<PlangentOverview> {
        inspect::get_overview(self)
    }

    /// Safe settings view of one target scope.
    pub fn get_target_settings(
        &self,
        scope: SettingsProposalScope,
        target_id: Option<&str>,
    ) -> AssistantResult<PlangentTargetSettings> {
        inspect::get_target_settings(self, scope, target_id)
    }

    // Proposals --------------------------------------------------------------

    /// Lists public proposal views, optionally filtered by session.
    pub fn list_proposals(
        &self,
        session_id: Option<&str>,
    ) -> AssistantResult<Vec<SettingsProposalView>> {
        self.proposals_repo.list(session_id)
    }

    /// Reads one public proposal view.
    pub fn get_proposal(&self, id: &str) -> AssistantResult<SettingsProposalView> {
        self.proposals_repo
            .get(id)?
            .map(|stored| stored.public)
            .ok_or_else(|| AssistantError::not_found("Settings proposal not found"))
    }

    /// Validates operations and target, computes the public diff and stores a
    /// pending proposal with its internal snapshot.
    pub fn create_proposal(
        &self,
        session_id: &str,
        input: CreateSettingsProposalInput,
    ) -> AssistantResult<SettingsProposalView> {
        let session = self.sessions_repo.get_session(session_id)?;
        if session.role != ASSISTANT_CONTEXT_KEY {
            return Err(AssistantError::validation(
                "Settings proposals are available only for assistant sessions",
            ));
        }
        let plan = proposals::validate_and_plan(self, &input)?;
        let stored = proposals::new_stored_proposal(
            Uuid::new_v4().to_string(),
            session_id.to_string(),
            &input,
            plan,
        );
        self.proposals_repo.insert(&stored)
    }

    /// Rejects a pending proposal.
    pub fn reject_proposal(&self, id: &str) -> AssistantResult<SettingsProposalView> {
        self.proposals_repo.reject(id)
    }

    /// Loads a pending proposal inside the supplied transaction; non-pending
    /// proposals return `Conflict` (HTTP 409).
    pub fn load_pending_proposal_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
    ) -> AssistantResult<StoredSettingsProposal> {
        let stored = self
            .proposals_repo
            .get_in_tx(tx, id)?
            .ok_or_else(|| AssistantError::not_found("Settings proposal not found"))?;
        if stored.public.status != SettingsProposalStatus::Pending {
            return Err(AssistantError::conflict(format!(
                "Proposal is already {}",
                stored.public.status.as_str()
            )));
        }
        Ok(stored)
    }

    /// Compares the current target state in `tx` with the proposal snapshot.
    pub fn check_proposal_freshness_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        proposal: &StoredSettingsProposal,
    ) -> AssistantResult<ProposalFreshness> {
        proposals::check_freshness(self, tx, proposal)
    }

    /// Marks a proposal stale with a reason inside `tx`.
    pub fn mark_proposal_stale_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        id: &str,
        reason: &str,
    ) -> AssistantResult<SettingsProposalView> {
        self.proposals_repo
            .update_status_in_tx(tx, id, SettingsProposalStatus::Stale, Some(reason))
    }

    /// Marks a proposal applied inside `tx`.
    pub fn mark_proposal_applied_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        id: &str,
    ) -> AssistantResult<SettingsProposalView> {
        self.proposals_repo
            .update_status_in_tx(tx, id, SettingsProposalStatus::Applied, None)
    }
}
