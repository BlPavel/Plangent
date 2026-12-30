//! Transactional cross-domain application of Assistant settings proposals.
//!
//! Every card is applied in a single `BEGIN IMMEDIATE` SQLite transaction with
//! one file backup journal. Guards (`prepare_agent_mutation`, the instruction
//! write lock and the workspace-root snapshot) are acquired before the
//! transaction starts; the transaction itself uses only Level 1 `*_in_tx`
//! primitives and `InstructionWorkflows::resync_after_regroup_in_tx`. Files
//! are restored from the journal when the transaction or commit fails, and
//! best-effort excludes, group READMEs and agent caches are updated after a
//! successful commit.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, MutexGuard};

use plangent_agent_instructions::FileBackupEntry;
use plangent_agents::Agents;
use plangent_assistant::redaction::validate_extra_env_patch;
use plangent_assistant::{
    AgentUpdatePatch, Assistant, ProjectUpdatePatch, ProposalFreshness,
    QueueOrchestratorSettingsPatch, RoleAgentSettingsPatch, SettingsChangeOp,
    SettingsProposalScope, SettingsProposalStatus, SettingsProposalView, SourceUpdatePatch,
};
use plangent_platform::db::sqlite::{SqliteDatabase, SqliteTransaction};
use plangent_platform::db::DbError;
use plangent_projects::models::{GroupRepoLinkInput, Project, ProjectKind};
use plangent_projects::repositories::DocsSourceHooks;
use plangent_projects::{unchecked as projects_unchecked, Projects};
use plangent_settings::models::{
    AgentPatch, FeedbackSettingKey, FeedbackSettingsScope, PartialGitSettings,
    SaveFeedbackSettingsInput, GIT_SETTING_FIELDS,
};
use plangent_settings::{unchecked as settings_unchecked, Settings};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::{WorkflowError, WorkflowResult};
use crate::instructions::{ExcludeSyncWarning, InstructionWorkflows, RegroupExcludePlan};

/// Settings areas affected by an applied proposal (`settings_changed` areas).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsChangedArea {
    /// Generic `app_settings` values.
    AppSettings,
    /// `git_settings` fields.
    GitSettings,
    /// Role agent assignments.
    Roles,
    /// Queue and orchestrator settings.
    Queue,
    /// «Замечания» settings.
    Feedback,
    /// Projects and groups.
    Projects,
    /// Reference sources.
    Sources,
    /// Group repository links.
    RepoLinks,
    /// Agent catalog records.
    Agents,
    /// Restriction rules.
    Restrictions,
}

/// Result of `AssistantWorkflows::apply_settings_proposal`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ApplySettingsProposalOutcome {
    /// Proposal was applied and committed.
    Applied {
        /// Updated public proposal view (`status = applied`).
        proposal: SettingsProposalView,
        /// Settings areas changed by the applied operations.
        changed_areas: Vec<SettingsChangedArea>,
        /// Best-effort `.git/info/exclude` synchronization warnings.
        exclude_warnings: Vec<ExcludeSyncWarning>,
    },
    /// The target changed after the card was created; `stale` was committed.
    Stale {
        /// Updated public proposal view (`status = stale`).
        proposal: SettingsProposalView,
        /// Human-readable stale reason.
        reason: String,
    },
}

/// Transactional cross-domain coordinator applying Assistant proposals.
pub struct AssistantWorkflows {
    db: SqliteDatabase,
    assistant: Arc<Assistant>,
    settings: Arc<Settings>,
    projects: Arc<Projects>,
    agents: Arc<Agents>,
    instructions: Arc<InstructionWorkflows>,
}

struct PreTxRequirements {
    agent_guard_id: Option<String>,
    regroup: bool,
}

#[derive(Default)]
struct ApplyState {
    changed_areas: Vec<SettingsChangedArea>,
    groups_to_refresh: BTreeSet<String>,
    regroup_pairs: Vec<(Project, Project)>,
    agent_update: Option<(String, bool, bool)>,
}

impl ApplyState {
    fn mark_area(&mut self, area: SettingsChangedArea) {
        push_area(&mut self.changed_areas, area);
    }
}

enum ApplyTxOutcome {
    Applied {
        proposal: SettingsProposalView,
        changed_areas: Vec<SettingsChangedArea>,
        exclude_plan: Option<RegroupExcludePlan>,
        groups_to_refresh: BTreeSet<String>,
        agent_update: Option<(String, bool, bool)>,
    },
    Stale {
        proposal: SettingsProposalView,
        reason: String,
    },
}

fn validation(message: impl Into<String>) -> WorkflowError {
    WorkflowError::validation(message)
}

fn internal(message: impl Into<String>) -> WorkflowError {
    WorkflowError::internal(message)
}

fn to_json<T: Serialize>(value: &T) -> WorkflowResult<Value> {
    serde_json::to_value(value).map_err(|error| internal(error.to_string()))
}

fn push_area(areas: &mut Vec<SettingsChangedArea>, area: SettingsChangedArea) {
    if !areas.contains(&area) {
        areas.push(area);
    }
}

fn effective_group_id(project: &Project) -> Option<&str> {
    project
        .group_id
        .as_deref()
        .filter(|value| !value.is_empty())
}

fn role_patch_partial(patch: &RoleAgentSettingsPatch) -> WorkflowResult<PartialGitSettings> {
    serde_json::from_value(to_json(patch)?).map_err(|error| internal(error.to_string()))
}

fn queue_patch_partial(
    patch: &QueueOrchestratorSettingsPatch,
) -> WorkflowResult<PartialGitSettings> {
    serde_json::from_value(to_json(patch)?).map_err(|error| internal(error.to_string()))
}

fn merge_git_settings(
    current: &PartialGitSettings,
    patch: Option<&PartialGitSettings>,
    reset: &[String],
    allowed_fields: &[&str],
) -> WorkflowResult<PartialGitSettings> {
    let mut object = match to_json(current)? {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    if let Some(patch) = patch {
        match to_json(patch)? {
            Value::Object(map) => {
                for (key, value) in map {
                    if !allowed_fields.contains(&key.as_str()) {
                        return Err(validation(format!("Field is not allowed here: {key}")));
                    }
                    object.insert(key, value);
                }
            }
            _ => return Err(validation("Invalid git settings patch")),
        }
    }
    for key in reset {
        if !allowed_fields.contains(&key.as_str()) {
            return Err(validation(format!("Unknown git setting reset key: {key}")));
        }
        object.remove(key);
    }
    serde_json::from_value(Value::Object(object)).map_err(|error| internal(error.to_string()))
}

fn push_git_areas(
    areas: &mut Vec<SettingsChangedArea>,
    patch: Option<&PartialGitSettings>,
    reset: &[String],
    include_base: bool,
) {
    if include_base {
        push_area(areas, SettingsChangedArea::GitSettings);
    }
    let mut touched: Vec<String> = reset.to_vec();
    if let Some(patch) = patch {
        if let Ok(Value::Object(map)) = serde_json::to_value(patch) {
            touched.extend(map.keys().cloned());
        }
    }
    if touched
        .iter()
        .any(|field| RoleAgentSettingsPatch::FIELDS.contains(&field.as_str()))
    {
        push_area(areas, SettingsChangedArea::Roles);
    }
    if touched
        .iter()
        .any(|field| QueueOrchestratorSettingsPatch::FIELDS.contains(&field.as_str()))
    {
        push_area(areas, SettingsChangedArea::Queue);
    }
}

fn operation_allowed(scope: SettingsProposalScope, op: &SettingsChangeOp) -> bool {
    match op {
        SettingsChangeOp::AppSetting { .. } | SettingsChangeOp::GlobalGitSettings { .. } => {
            scope == SettingsProposalScope::Global
        }
        SettingsChangeOp::RoleAgentsUpdate { .. }
        | SettingsChangeOp::QueueOrchestratorUpdate { .. }
        | SettingsChangeOp::FeedbackSettingsUpdate { .. } => matches!(
            scope,
            SettingsProposalScope::Global
                | SettingsProposalScope::Group
                | SettingsProposalScope::Project
        ),
        SettingsChangeOp::ProjectUpdate { .. } => matches!(
            scope,
            SettingsProposalScope::Group | SettingsProposalScope::Project
        ),
        SettingsChangeOp::SourceUpdate { .. } => scope == SettingsProposalScope::Source,
        SettingsChangeOp::GroupRepoLinkCreate { .. }
        | SettingsChangeOp::GroupRepoLinkUpdate { .. }
        | SettingsChangeOp::GroupRepoLinkDelete { .. } => scope == SettingsProposalScope::Group,
        SettingsChangeOp::AgentUpdate { .. } => scope == SettingsProposalScope::Agent,
    }
}

fn validate_operation_matrix(
    scope: SettingsProposalScope,
    target_id: Option<&str>,
    operations: &[SettingsChangeOp],
) -> WorkflowResult<()> {
    if operations.is_empty() {
        return Err(validation("At least one operation is required"));
    }
    if scope == SettingsProposalScope::Global {
        if target_id.is_some() {
            return Err(validation("Global scope must not have target_id"));
        }
    } else if target_id.is_none_or(|value| value.trim().is_empty()) {
        return Err(validation(format!(
            "target_id is required for scope {}",
            scope.as_str()
        )));
    }
    if scope == SettingsProposalScope::Agent && operations.len() != 1 {
        return Err(validation(
            "Agent proposals must contain exactly one agent_update operation",
        ));
    }
    for op in operations {
        if !operation_allowed(scope, op) {
            return Err(validation(format!(
                "Operation is not allowed for scope {}",
                scope.as_str()
            )));
        }
    }
    Ok(())
}

impl AssistantWorkflows {
    /// Builds the workflow over the shared database, Assistant domain,
    /// Level 1 facades and Level 3 instruction workflows.
    pub fn new(
        db: SqliteDatabase,
        assistant: Arc<Assistant>,
        settings: Arc<Settings>,
        projects: Arc<Projects>,
        agents: Arc<Agents>,
        instructions: Arc<InstructionWorkflows>,
    ) -> Self {
        Self {
            db,
            assistant,
            settings,
            projects,
            agents,
            instructions,
        }
    }

    /// Applies a pending settings proposal atomically.
    pub async fn apply_settings_proposal(
        &self,
        proposal_id: &str,
        docs_hooks: &dyn DocsSourceHooks,
    ) -> WorkflowResult<ApplySettingsProposalOutcome> {
        let public = self.assistant.get_proposal(proposal_id)?;
        let requirements = self.assess_pre_tx(&public)?;
        let agent_guard = match requirements.agent_guard_id.as_deref() {
            Some(agent_id) => Some(self.agents.prepare_agent_mutation(agent_id).await?),
            None => None,
        };
        let tx_result = {
            let write_guard = if requirements.regroup {
                Some(self.instructions.lock_write())
            } else {
                None
            };
            let roots_by_project = if requirements.regroup {
                let project_ids = self
                    .projects
                    .list_projects(Some(ProjectKind::Project))?
                    .into_iter()
                    .map(|project| project.id)
                    .collect::<Vec<_>>();
                Some(self.instructions.snapshot_workspace_roots(&project_ids)?)
            } else {
                None
            };
            self.apply_in_transaction(
                proposal_id,
                docs_hooks,
                write_guard.as_ref(),
                roots_by_project.as_ref(),
            )
        };
        drop(agent_guard);
        match tx_result? {
            ApplyTxOutcome::Stale { proposal, reason } => {
                Ok(ApplySettingsProposalOutcome::Stale { proposal, reason })
            }
            ApplyTxOutcome::Applied {
                proposal,
                changed_areas,
                exclude_plan,
                groups_to_refresh,
                agent_update,
            } => {
                let exclude_warnings = match &exclude_plan {
                    Some(plan) => self.instructions.sync_regroup_excludes(plan).await,
                    None => Vec::new(),
                };
                for group_id in groups_to_refresh {
                    if group_id.is_empty() {
                        continue;
                    }
                    if let Err(error) = self.projects.sync_group_readme(&group_id).await {
                        eprintln!(
                            "[assistant] failed to refresh README of group {group_id}: {error}"
                        );
                    }
                }
                if let Some((agent_id, connection_changed, install_changed)) = agent_update {
                    if let Err(error) =
                        self.agents
                            .on_agent_updated(&agent_id, connection_changed, install_changed)
                    {
                        eprintln!(
                            "[assistant] failed to refresh agent cache for {agent_id}: {error}"
                        );
                    }
                }
                Ok(ApplySettingsProposalOutcome::Applied {
                    proposal,
                    changed_areas,
                    exclude_warnings,
                })
            }
        }
    }

    fn assess_pre_tx(&self, public: &SettingsProposalView) -> WorkflowResult<PreTxRequirements> {
        let mut requirements = PreTxRequirements {
            agent_guard_id: None,
            regroup: false,
        };
        if public.status != SettingsProposalStatus::Pending {
            return Ok(requirements);
        }
        if public.scope == SettingsProposalScope::Agent {
            if let Some(target_id) = public.target_id.as_deref() {
                if let Some(current) = self.settings.get_agent(target_id)? {
                    let changes_use_proxy = public.operations.iter().any(|op| match op {
                        SettingsChangeOp::AgentUpdate { patch } => patch
                            .use_proxy
                            .is_some_and(|value| value != current.use_proxy),
                        _ => false,
                    });
                    if changes_use_proxy {
                        requirements.agent_guard_id = Some(target_id.to_string());
                    }
                }
            }
        }
        if public.scope == SettingsProposalScope::Project {
            if let Some(target_id) = public.target_id.as_deref() {
                if let Some(current) = self.projects.get_project(target_id)? {
                    let current_group = effective_group_id(&current);
                    let mut regroup = false;
                    for op in &public.operations {
                        if let SettingsChangeOp::ProjectUpdate { patch } = op {
                            if let Some(next) = &patch.group_id {
                                let next_group = match next {
                                    None => None,
                                    Some(value) if value.is_empty() => None,
                                    Some(value) => Some(value.as_str()),
                                };
                                if next_group != current_group {
                                    regroup = true;
                                    break;
                                }
                            }
                        }
                    }
                    requirements.regroup = regroup;
                }
            }
        }
        Ok(requirements)
    }

    fn apply_in_transaction(
        &self,
        proposal_id: &str,
        docs_hooks: &dyn DocsSourceHooks,
        write_guard: Option<&MutexGuard<'_, ()>>,
        roots_by_project: Option<&BTreeMap<String, Vec<PathBuf>>>,
    ) -> WorkflowResult<ApplyTxOutcome> {
        let mut backups: Vec<FileBackupEntry> = Vec::new();
        let mut work_error: Option<WorkflowError> = None;
        let mut outcome: Option<ApplyTxOutcome> = None;
        let result = self.db.in_transaction(|tx| {
            match self.apply_tx_body(
                tx,
                proposal_id,
                docs_hooks,
                write_guard,
                roots_by_project,
                &mut backups,
            ) {
                Ok(value) => {
                    outcome = Some(value);
                    Ok(())
                }
                Err(error) => {
                    let message = error.to_string();
                    work_error = Some(error);
                    Err(DbError::Query { message })
                }
            }
        });
        match result {
            Ok(()) => outcome.ok_or_else(|| internal("transaction produced no outcome")),
            Err(db_error) => {
                let original = work_error.unwrap_or_else(|| WorkflowError::from(db_error));
                if backups.is_empty() {
                    return Err(original);
                }
                match self.instructions.rollback_backups(&backups) {
                    Ok(()) => Err(original),
                    Err(rollback_error) => Err(WorkflowError::RollbackFailed {
                        original: Box::new(original),
                        rollback: rollback_error.to_string(),
                    }),
                }
            }
        }
    }

    fn apply_tx_body(
        &self,
        tx: &mut SqliteTransaction<'_>,
        proposal_id: &str,
        docs_hooks: &dyn DocsSourceHooks,
        write_guard: Option<&MutexGuard<'_, ()>>,
        roots_by_project: Option<&BTreeMap<String, Vec<PathBuf>>>,
        backups: &mut Vec<FileBackupEntry>,
    ) -> WorkflowResult<ApplyTxOutcome> {
        let proposal = self
            .assistant
            .load_pending_proposal_in_tx(&*tx, proposal_id)?;
        if let ProposalFreshness::Stale { reason } = self
            .assistant
            .check_proposal_freshness_in_tx(&*tx, &proposal)?
        {
            let view = self
                .assistant
                .mark_proposal_stale_in_tx(tx, proposal_id, &reason)?;
            return Ok(ApplyTxOutcome::Stale {
                proposal: view,
                reason,
            });
        }
        validate_operation_matrix(
            proposal.public.scope,
            proposal.public.target_id.as_deref(),
            &proposal.internal_operations,
        )?;
        let mut state = ApplyState::default();
        for op in &proposal.internal_operations {
            self.apply_operation(
                tx,
                proposal.public.scope,
                proposal.public.target_id.as_deref(),
                op,
                docs_hooks,
                &mut state,
            )?;
        }
        let mut exclude_plan: Option<RegroupExcludePlan> = None;
        if !state.regroup_pairs.is_empty() {
            let guard = write_guard
                .ok_or_else(|| internal("Instruction write lock is required for regroup"))?;
            let roots = roots_by_project
                .ok_or_else(|| internal("Workspace roots snapshot is required for regroup"))?;
            for (before, after) in &state.regroup_pairs {
                let plan = self
                    .instructions
                    .resync_after_regroup_in_tx(guard, tx, before, after, roots, backups)?;
                match &mut exclude_plan {
                    Some(existing) => {
                        for target in plan.targets {
                            if !existing
                                .targets
                                .iter()
                                .any(|current| current.repo_path == target.repo_path)
                            {
                                existing.targets.push(target);
                            }
                        }
                        if !plan.active_agents.is_empty() {
                            existing.active_agents = plan.active_agents;
                        }
                    }
                    None => exclude_plan = Some(plan),
                }
            }
        }
        let view = self
            .assistant
            .mark_proposal_applied_in_tx(tx, proposal_id)?;
        Ok(ApplyTxOutcome::Applied {
            proposal: view,
            changed_areas: state.changed_areas,
            exclude_plan,
            groups_to_refresh: state.groups_to_refresh,
            agent_update: state.agent_update,
        })
    }

    fn apply_operation(
        &self,
        tx: &mut SqliteTransaction<'_>,
        scope: SettingsProposalScope,
        target_id: Option<&str>,
        op: &SettingsChangeOp,
        docs_hooks: &dyn DocsSourceHooks,
        state: &mut ApplyState,
    ) -> WorkflowResult<()> {
        match op {
            SettingsChangeOp::AppSetting { key, value } => {
                if scope != SettingsProposalScope::Global {
                    return Err(validation("app_setting is only allowed for global scope"));
                }
                settings_unchecked::write_setting_in_tx(&self.settings, &*tx, key, value)?;
                state.mark_area(SettingsChangedArea::AppSettings);
            }
            SettingsChangeOp::GlobalGitSettings { patch, reset } => {
                if scope != SettingsProposalScope::Global {
                    return Err(validation(
                        "global_git_settings is only allowed for global scope",
                    ));
                }
                let patch_partial = patch.as_ref().map(|value| &value.0);
                self.apply_git_scope_update(
                    tx,
                    scope,
                    target_id,
                    patch_partial,
                    reset,
                    GIT_SETTING_FIELDS,
                    docs_hooks,
                )?;
                state.mark_area(SettingsChangedArea::GitSettings);
                push_git_areas(&mut state.changed_areas, patch_partial, reset, false);
            }
            SettingsChangeOp::RoleAgentsUpdate { patch, reset } => {
                let patch_partial = match patch {
                    Some(patch) => Some(role_patch_partial(patch)?),
                    None => None,
                };
                self.apply_git_scope_update(
                    tx,
                    scope,
                    target_id,
                    patch_partial.as_ref(),
                    reset,
                    &RoleAgentSettingsPatch::FIELDS,
                    docs_hooks,
                )?;
                state.mark_area(SettingsChangedArea::Roles);
            }
            SettingsChangeOp::QueueOrchestratorUpdate { patch, reset } => {
                let patch_partial = match patch {
                    Some(patch) => Some(queue_patch_partial(patch)?),
                    None => None,
                };
                self.apply_git_scope_update(
                    tx,
                    scope,
                    target_id,
                    patch_partial.as_ref(),
                    reset,
                    &QueueOrchestratorSettingsPatch::FIELDS,
                    docs_hooks,
                )?;
                state.mark_area(SettingsChangedArea::Queue);
            }
            SettingsChangeOp::FeedbackSettingsUpdate { settings, reset } => {
                let feedback_scope = match scope {
                    SettingsProposalScope::Global => FeedbackSettingsScope::Global,
                    SettingsProposalScope::Group => FeedbackSettingsScope::Group,
                    SettingsProposalScope::Project => FeedbackSettingsScope::Project,
                    other => {
                        return Err(validation(format!(
                            "scope {} does not support feedback settings",
                            other.as_str()
                        )))
                    }
                };
                let scope_id = match scope {
                    SettingsProposalScope::Global => None,
                    _ => Some(target_id.ok_or_else(|| validation("target_id is required"))?),
                };
                let mut reset_keys = Vec::with_capacity(reset.len());
                for key in reset {
                    let parsed = FeedbackSettingKey::parse(key)
                        .ok_or_else(|| validation(format!("Unknown feedback setting: {key}")))?;
                    reset_keys.push(parsed);
                }
                let input = SaveFeedbackSettingsInput {
                    settings: settings.clone(),
                    reset: reset_keys,
                };
                settings_unchecked::save_feedback_settings_in_tx(
                    &self.settings,
                    &*tx,
                    feedback_scope,
                    scope_id,
                    input,
                )?;
                state.mark_area(SettingsChangedArea::Feedback);
            }
            SettingsChangeOp::ProjectUpdate { patch } => {
                self.apply_project_update(tx, scope, target_id, patch, docs_hooks, state)?;
                state.mark_area(SettingsChangedArea::Projects);
                let patch_partial = patch.git_settings.as_ref().map(|value| value.0.clone());
                push_git_areas(
                    &mut state.changed_areas,
                    patch_partial.as_ref(),
                    &patch.git_settings_reset,
                    patch.git_settings.is_some() || !patch.git_settings_reset.is_empty(),
                );
            }
            SettingsChangeOp::SourceUpdate { patch } => {
                self.apply_source_update(tx, scope, target_id, patch, docs_hooks, state)?;
                state.mark_area(SettingsChangedArea::Sources);
            }
            SettingsChangeOp::GroupRepoLinkCreate {
                upstream_project_id,
                target_project_id,
                position,
                copy_files,
                after_complete,
                before_start,
                before_finish,
            } => {
                if scope != SettingsProposalScope::Group {
                    return Err(validation(
                        "group_repo_link_create is only allowed for group scope",
                    ));
                }
                let group_id = target_id.ok_or_else(|| validation("target_id is required"))?;
                let input = GroupRepoLinkInput {
                    upstream_project_id: upstream_project_id.clone(),
                    target_project_id: target_project_id.clone(),
                    position: *position,
                    copy_files: copy_files.clone().unwrap_or_default(),
                    after_complete: after_complete.clone().unwrap_or_default(),
                    before_start: before_start.clone().unwrap_or_default(),
                    before_finish: before_finish.clone().unwrap_or_default(),
                };
                projects_unchecked::create_group_repo_link_in_tx(
                    &self.projects,
                    &*tx,
                    group_id,
                    &input,
                )?;
                state.mark_area(SettingsChangedArea::RepoLinks);
            }
            SettingsChangeOp::GroupRepoLinkUpdate { link_id, patch } => {
                if scope != SettingsProposalScope::Group {
                    return Err(validation(
                        "group_repo_link_update is only allowed for group scope",
                    ));
                }
                let group_id = target_id.ok_or_else(|| validation("target_id is required"))?;
                let patch = patch.to_project_patch();
                projects_unchecked::update_group_repo_link_in_tx(
                    &self.projects,
                    &*tx,
                    group_id,
                    link_id,
                    &patch,
                )?;
                state.mark_area(SettingsChangedArea::RepoLinks);
            }
            SettingsChangeOp::GroupRepoLinkDelete { link_id } => {
                if scope != SettingsProposalScope::Group {
                    return Err(validation(
                        "group_repo_link_delete is only allowed for group scope",
                    ));
                }
                let group_id = target_id.ok_or_else(|| validation("target_id is required"))?;
                projects_unchecked::delete_group_repo_link_in_tx(
                    &self.projects,
                    &*tx,
                    group_id,
                    link_id,
                )?;
                state.mark_area(SettingsChangedArea::RepoLinks);
            }
            SettingsChangeOp::AgentUpdate { patch } => {
                if scope != SettingsProposalScope::Agent {
                    return Err(validation("agent_update is only allowed for agent scope"));
                }
                self.apply_agent_update(tx, target_id, patch, state)?;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_git_scope_update(
        &self,
        tx: &mut SqliteTransaction<'_>,
        scope: SettingsProposalScope,
        target_id: Option<&str>,
        patch: Option<&PartialGitSettings>,
        reset: &[String],
        allowed_fields: &[&str],
        docs_hooks: &dyn DocsSourceHooks,
    ) -> WorkflowResult<()> {
        match scope {
            SettingsProposalScope::Global => {
                let current = settings_unchecked::global_git_settings_in_tx(&self.settings, &*tx)?;
                let after = merge_git_settings(&current, patch, reset, allowed_fields)?;
                self.validate_git_result_in_tx(tx, SettingsProposalScope::Global, &after)?;
                let value = to_json(&after)?;
                settings_unchecked::save_global_git_settings_in_tx(&self.settings, &*tx, &value)?;
            }
            SettingsProposalScope::Group | SettingsProposalScope::Project => {
                let id = target_id.ok_or_else(|| validation("target_id is required"))?;
                let expected_kind = if scope == SettingsProposalScope::Group {
                    ProjectKind::Group
                } else {
                    ProjectKind::Project
                };
                let project = projects_unchecked::get_project_in_tx(&self.projects, &*tx, id)?
                    .filter(|project| project.kind == expected_kind)
                    .ok_or_else(|| validation("Target not found"))?;
                let current = Settings::parse_stored_git_settings(&project.git_settings);
                let merged = merge_git_settings(&current, patch, reset, allowed_fields)?;
                let after = if scope == SettingsProposalScope::Group {
                    Settings::without_project_only(&merged)
                } else {
                    merged
                };
                self.validate_git_result_in_tx(tx, scope, &after)?;
                let value = to_json(&after)?;
                projects_unchecked::update_project_in_tx(
                    &self.projects,
                    &*tx,
                    id,
                    &json!({}),
                    Some(&value),
                    docs_hooks,
                )?;
            }
            _ => return Err(validation("Git settings are not available for this scope")),
        }
        Ok(())
    }

    fn validate_git_result_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        scope: SettingsProposalScope,
        value: &PartialGitSettings,
    ) -> WorkflowResult<()> {
        let filtered = if scope == SettingsProposalScope::Group {
            Settings::without_project_only(value)
        } else {
            value.clone()
        };
        let json = to_json(&filtered)?;
        Settings::validate_git_settings(&json)?;
        self.validate_git_references_in_tx(tx, &filtered)
    }

    fn validate_git_references_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        settings: &PartialGitSettings,
    ) -> WorkflowResult<()> {
        let agent_ids = [
            settings.git_agent_id.as_deref(),
            settings.review_agent_id.as_deref(),
            settings.fixer_agent_id.as_deref(),
            settings.conflict_agent_id.as_deref(),
            settings.orchestrator_agent_id.as_deref(),
            settings.queue_agent_id.as_deref(),
        ];
        for agent_id in agent_ids.into_iter().flatten() {
            if agent_id.is_empty() {
                continue;
            }
            match settings_unchecked::get_agent_in_tx(&self.settings, &*tx, agent_id)? {
                Some(agent) if agent.active => {}
                Some(_) => return Err(validation(format!("Agent is inactive: {agent_id}"))),
                None => return Err(validation(format!("Agent not found: {agent_id}"))),
            }
        }
        if let Some(skill_id) = settings
            .review_skill_id
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        {
            let item = settings_unchecked::get_library_item_in_tx(&self.settings, tx, skill_id)?;
            if !matches!(
                item,
                Some(item) if item.item.item_type == plangent_settings::models::LibraryItemType::ReviewSkill
            ) {
                return Err(validation(format!("Review skill not found: {skill_id}")));
            }
        }
        Ok(())
    }

    fn apply_project_update(
        &self,
        tx: &mut SqliteTransaction<'_>,
        scope: SettingsProposalScope,
        target_id: Option<&str>,
        patch: &ProjectUpdatePatch,
        docs_hooks: &dyn DocsSourceHooks,
        state: &mut ApplyState,
    ) -> WorkflowResult<()> {
        let id = target_id.ok_or_else(|| validation("target_id is required"))?;
        let expected_kind = match scope {
            SettingsProposalScope::Group => ProjectKind::Group,
            SettingsProposalScope::Project => ProjectKind::Project,
            _ => {
                return Err(validation(
                    "project_update is only allowed for group or project scope",
                ))
            }
        };
        let before = projects_unchecked::get_project_in_tx(&self.projects, &*tx, id)?
            .filter(|project| project.kind == expected_kind)
            .ok_or_else(|| validation("Target not found"))?;
        let mut input = Map::new();
        let mut changed = false;
        let mut git_settings_value: Option<Value> = None;

        if let Some(name) = &patch.name {
            changed = true;
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(validation("Укажите название"));
            }
            input.insert("name".to_string(), json!(trimmed));
        }
        if let Some(key) = &patch.key {
            changed = true;
            if scope == SettingsProposalScope::Group {
                return Err(validation("Groups have no key"));
            }
            let Some(raw) = key else {
                return Err(validation("Key must not be empty"));
            };
            input.insert("key".to_string(), json!(raw.trim()));
        }
        if let Some(group_id) = &patch.group_id {
            changed = true;
            if scope == SettingsProposalScope::Group {
                return Err(validation("Groups cannot be nested"));
            }
            match group_id {
                None => {
                    input.insert("group_id".to_string(), Value::Null);
                }
                Some(value) => {
                    if value.trim().is_empty() {
                        return Err(validation("Группа не найдена"));
                    }
                    if value.as_str() == id {
                        return Err(validation("Группа не может входить в саму себя"));
                    }
                    let exists =
                        projects_unchecked::get_project_in_tx(&self.projects, &*tx, value)?
                            .is_some_and(|project| project.kind == ProjectKind::Group);
                    if !exists {
                        return Err(validation("Группа не найдена"));
                    }
                    input.insert("group_id".to_string(), json!(value));
                }
            }
        }
        if let Some(description) = &patch.description {
            changed = true;
            input.insert("description".to_string(), json!(description));
        }
        if let Some(default_agent_id) = &patch.default_agent_id {
            changed = true;
            match default_agent_id {
                None => {
                    input.insert("default_agent_id".to_string(), Value::Null);
                }
                Some(value) if value.trim().is_empty() => {
                    input.insert("default_agent_id".to_string(), Value::Null);
                }
                Some(value) => {
                    if settings_unchecked::get_agent_in_tx(&self.settings, &*tx, value)?.is_none() {
                        return Err(validation(format!("Agent not found: {value}")));
                    }
                    input.insert("default_agent_id".to_string(), json!(value));
                }
            }
        }
        if let Some(hide_from_git) = patch.hide_from_git {
            changed = true;
            input.insert("hide_from_git".to_string(), json!(hide_from_git));
        }
        if let Some(extra_env) = &patch.extra_env {
            changed = true;
            validate_extra_env_patch(extra_env)?;
            let mut config = before.config.as_object().cloned().unwrap_or_default();
            let mut env = config
                .get("extra_env")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for (key, value) in extra_env {
                match value {
                    Some(value) => {
                        env.insert(key.clone(), Value::String(value.clone()));
                    }
                    None => {
                        env.remove(key);
                    }
                }
            }
            config.insert("extra_env".to_string(), Value::Object(env));
            input.insert("config".to_string(), Value::Object(config));
        }
        if patch.git_settings.is_some() || !patch.git_settings_reset.is_empty() {
            changed = true;
            let current = Settings::parse_stored_git_settings(&before.git_settings);
            let patch_partial = patch.git_settings.as_ref().map(|value| &value.0);
            let merged = merge_git_settings(
                &current,
                patch_partial,
                &patch.git_settings_reset,
                GIT_SETTING_FIELDS,
            )?;
            let after = if scope == SettingsProposalScope::Group {
                Settings::without_project_only(&merged)
            } else {
                merged
            };
            self.validate_git_result_in_tx(tx, scope, &after)?;
            git_settings_value = Some(to_json(&after)?);
        }
        if !changed {
            return Err(validation("project_update has no changes"));
        }
        let after = projects_unchecked::update_project_in_tx(
            &self.projects,
            &*tx,
            id,
            &Value::Object(input),
            git_settings_value.as_ref(),
            docs_hooks,
        )?
        .ok_or_else(|| WorkflowError::NotFound {
            message: "Project not found".to_string(),
        })?;
        state
            .groups_to_refresh
            .extend(Projects::affected_groups_for_update(&before, &after));
        if scope == SettingsProposalScope::Project
            && effective_group_id(&before) != effective_group_id(&after)
        {
            state.regroup_pairs.push((before, after));
        }
        Ok(())
    }

    fn apply_source_update(
        &self,
        tx: &mut SqliteTransaction<'_>,
        scope: SettingsProposalScope,
        target_id: Option<&str>,
        patch: &SourceUpdatePatch,
        docs_hooks: &dyn DocsSourceHooks,
        state: &mut ApplyState,
    ) -> WorkflowResult<()> {
        if scope != SettingsProposalScope::Source {
            return Err(validation("source_update is only allowed for source scope"));
        }
        let id = target_id.ok_or_else(|| validation("target_id is required"))?;
        let before = projects_unchecked::get_project_in_tx(&self.projects, &*tx, id)?
            .filter(|project| project.kind == ProjectKind::Source)
            .ok_or_else(|| validation("Source not found"))?;
        let mut input = Map::new();
        let mut changed = false;
        if let Some(name) = &patch.name {
            changed = true;
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(validation("Укажите название"));
            }
            input.insert("name".to_string(), json!(trimmed));
        }
        if let Some(key) = &patch.key {
            changed = true;
            let Some(raw) = key else {
                return Err(validation("Key must not be empty"));
            };
            input.insert("key".to_string(), json!(raw.trim()));
        }
        if let Some(group_id) = &patch.group_id {
            changed = true;
            match group_id {
                None => {
                    input.insert("group_id".to_string(), Value::Null);
                }
                Some(_) => {
                    return Err(validation("В группу можно добавить только проект"));
                }
            }
        }
        if let Some(description) = &patch.description {
            changed = true;
            input.insert("description".to_string(), json!(description));
        }
        if let Some(connection_id) = &patch.connection_id {
            changed = true;
            match connection_id {
                None => {
                    input.insert("connection_id".to_string(), Value::Null);
                }
                Some(value) if value.trim().is_empty() => {
                    input.insert("connection_id".to_string(), Value::Null);
                }
                Some(value) => {
                    input.insert("connection_id".to_string(), json!(value));
                }
            }
        }
        if let Some(docs_config) = &patch.docs_config {
            changed = true;
            if !docs_config.is_object() {
                return Err(validation("Invalid docs config"));
            }
            input.insert("docs_config".to_string(), docs_config.clone());
        }
        if let Some(docs_selection) = &patch.docs_selection {
            changed = true;
            for item in docs_selection {
                if item.id.is_empty() || item.id.chars().count() > 512 {
                    return Err(validation("Invalid document selection"));
                }
                if let Some(excluded) = &item.excluded_ids {
                    for id in excluded {
                        if id.is_empty() || id.chars().count() > 512 {
                            return Err(validation("Invalid document selection"));
                        }
                    }
                }
            }
            input.insert("docs_selection".to_string(), to_json(docs_selection)?);
        }
        if !changed {
            return Err(validation("source_update has no changes"));
        }
        let after = projects_unchecked::update_project_in_tx(
            &self.projects,
            &*tx,
            id,
            &Value::Object(input),
            None,
            docs_hooks,
        )?
        .ok_or_else(|| WorkflowError::NotFound {
            message: "Source not found".to_string(),
        })?;
        state
            .groups_to_refresh
            .extend(Projects::affected_groups_for_update(&before, &after));
        Ok(())
    }

    fn apply_agent_update(
        &self,
        tx: &mut SqliteTransaction<'_>,
        target_id: Option<&str>,
        patch: &AgentUpdatePatch,
        state: &mut ApplyState,
    ) -> WorkflowResult<()> {
        let id = target_id.ok_or_else(|| validation("target_id is required"))?;
        let has_changes = patch.name.is_some()
            || patch.model.is_some()
            || patch.reasoning_effort.is_some()
            || patch.use_proxy.is_some()
            || patch.active.is_some();
        if !has_changes {
            return Err(validation("agent_update has no changes"));
        }
        let agent_patch: AgentPatch = patch.to_agent_patch();
        let outcome =
            settings_unchecked::update_agent_in_tx(&self.settings, &*tx, id, &agent_patch)?
                .ok_or_else(|| WorkflowError::NotFound {
                    message: "Agent not found".to_string(),
                })?;
        state.agent_update = Some((
            id.to_string(),
            outcome.connection_changed,
            outcome.install_changed,
        ));
        state.mark_area(SettingsChangedArea::Agents);
        Ok(())
    }
}
