//! Cross-domain instruction workflows over SQLite, projects and filesystem
//! projection.
//!
//! All mutations open one `SqliteDatabase::in_transaction` (`BEGIN IMMEDIATE`)
//! and use only transactional `plangent_settings::unchecked::*_in_tx`
//! operations inside it. Files are projected before commit and restored from
//! the accumulated backup journal when the transaction or commit fails.
//! `.git/info/exclude` is updated after commit separately for every repository
//! so a failure in one repository does not cancel the committed change or stop
//! the remaining repositories from being updated.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use plangent_agent_instructions::{
    AgentInstructions, AgentLayoutDescriptor, FileBackupEntry, InstructionExportItem,
    InstructionKind, InstructionScope, LayoutProfile as ExportLayoutProfile,
    LayoutSlot as ExportLayoutSlot, MainLayout as ExportMainLayout, ProjectExcludeTarget,
};
use plangent_platform::db::sqlite::{SqliteDatabase, SqliteTransaction};
use plangent_platform::db::DbError;
use plangent_projects::models::{Project, ProjectKind};
use plangent_projects::Projects;
use plangent_settings::models::{
    is_text_instruction_type, LayoutProfile, LayoutSlot, LibraryAvailability, LibraryItemFilter,
    LibraryItemRecord, LibraryItemType, LibraryItemWithContent, LibraryOrigin, LibraryScope,
    MainLayout, ResolvedInstructionText, SaveLibraryItemInput,
};
use plangent_settings::{unchecked, Settings};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{WorkflowError, WorkflowResult};

/// Reads active worktree folders of a project from the Node-owned `workspaces`
/// table until the `workspaces` domain moves to Level 2.
pub trait WorkspaceRootsLookup: Send + Sync {
    /// Active worktree roots of the project.
    fn list_workspace_roots(&self, project_id: &str) -> WorkflowResult<Vec<PathBuf>>;
}

/// Action stored in a library proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LibraryProposalAction {
    /// Creates a new library item.
    Create,
    /// Updates an existing library item.
    Update,
}

/// Snapshot row of `library_proposals` loaded inside an active transaction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryProposalApplyContext {
    /// Project the proposal belongs to.
    pub project_id: String,
    /// Create or update action.
    pub action: LibraryProposalAction,
    /// Library item type.
    #[serde(rename = "type")]
    pub item_type: LibraryItemType,
    /// Item slug.
    #[serde(default)]
    pub slug: String,
    /// Item title.
    #[serde(default)]
    pub title: String,
    /// Item description.
    #[serde(default)]
    pub description: String,
    /// Proposed instruction text.
    #[serde(default)]
    pub content: String,
    /// Proposed frontmatter.
    #[serde(default = "empty_frontmatter")]
    pub frontmatter: Value,
    /// Existing item identifier for update proposals.
    #[serde(default)]
    pub item_id: Option<String>,
    /// Proposed availability scope.
    pub scope: LibraryScope,
    /// Proposed direct targets.
    #[serde(default)]
    pub targets: Vec<String>,
    /// Proposed group own-folder targets.
    #[serde(default)]
    pub own_only: Vec<String>,
    /// Snapshot of the updated item at proposal creation time.
    #[serde(default)]
    pub snapshot: Option<LibraryItemWithContent>,
    /// Snapshot of the effective instruction text at proposal creation time.
    #[serde(default)]
    pub instruction_snapshot: Option<ResolvedInstructionText>,
}

fn empty_frontmatter() -> Value {
    json!({})
}

/// Temporary transactional port for the Node-owned `library_proposals` table.
/// Every method works on the supplied transaction without acquiring the
/// database mutex again.
pub trait LibraryProposalBridge: Send + Sync {
    /// Loads a pending proposal inside `tx`. Non-pending rows return a
    /// `Conflict` workflow error.
    fn load_for_apply_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        proposal_id: &str,
    ) -> WorkflowResult<LibraryProposalApplyContext>;

    /// Marks the proposal `stale` inside `tx`.
    fn mark_stale_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        proposal_id: &str,
    ) -> WorkflowResult<()>;

    /// Marks the proposal `applied` with the resulting item id inside `tx`.
    fn mark_applied_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        proposal_id: &str,
        applied_item_id: &str,
    ) -> WorkflowResult<()>;
}

/// Warning about a partial `.git/info/exclude` update after a successful
/// SQLite commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcludeSyncWarning {
    /// Repository whose exclude file could not be updated.
    pub repo_root: PathBuf,
    /// Failure description.
    pub message: String,
}

/// Result of a committed instruction mutation. The change is committed even
/// when some repositories failed to update `.git/info/exclude`; callers must
/// publish the change and log `exclude_warnings`.
#[derive(Debug, Clone, PartialEq)]
pub struct LibraryMutationResult<T> {
    /// Resulting item or item snapshot.
    pub item: T,
    /// Best-effort exclude update warnings.
    pub exclude_warnings: Vec<ExcludeSyncWarning>,
}

/// Outcome of applying a library proposal.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ApplyLibraryProposalOutcome {
    /// Proposal was applied and committed.
    Applied(LibraryMutationResult<LibraryItemWithContent>),
    /// Proposal snapshots no longer match; `stale` was committed separately.
    Stale {
        /// Proposal identifier.
        proposal_id: String,
        /// Human-readable stale reason.
        reason: String,
    },
}

/// Cross-domain instruction mutation and projection workflows.
pub struct InstructionWorkflows {
    db: SqliteDatabase,
    settings: Arc<Settings>,
    projects: Arc<Projects>,
    instructions: Arc<AgentInstructions>,
    workspaces: Arc<dyn WorkspaceRootsLookup>,
    proposals: Arc<dyn LibraryProposalBridge>,
    write_lock: Arc<Mutex<()>>,
}

pub(crate) struct SyncAllPlan {
    targets: Vec<ProjectExcludeTarget>,
    agents: Vec<AgentLayoutDescriptor>,
}

/// Plan of post-commit `.git/info/exclude` updates after a project regroup.
pub(crate) struct RegroupExcludePlan {
    pub targets: Vec<ProjectExcludeTarget>,
    pub active_agents: Vec<AgentLayoutDescriptor>,
}

struct Environment {
    projects: Vec<Project>,
    roots_by_project: BTreeMap<String, Vec<PathBuf>>,
    active_agents: Vec<AgentLayoutDescriptor>,
    all_agents: Vec<AgentLayoutDescriptor>,
}

#[derive(Clone)]
struct ProjectRoot {
    project: Project,
    root: PathBuf,
}

#[allow(clippy::large_enum_variant)]
enum ApplyTxOutcome {
    Applied(plangent_settings::models::LibraryItemMutationOutcome),
    Stale { proposal_id: String, reason: String },
}

fn export_profile(profile: &LayoutProfile) -> ExportLayoutProfile {
    let slot = |slot: &LayoutSlot| ExportLayoutSlot {
        dir: slot.dir.clone(),
        global: slot.global.clone(),
        file: slot.file.clone(),
        as_skill: slot.as_skill,
        as_merged: slot.as_merged,
    };
    let main = |main: &MainLayout| ExportMainLayout {
        file: main.file.clone(),
        global: main.global.clone(),
    };
    ExportLayoutProfile {
        skills: profile.skills.as_ref().map(slot),
        commands: profile.commands.as_ref().map(slot),
        main: profile.main.as_ref().map(main),
    }
}

pub(crate) fn layout_descriptor(agent: &plangent_settings::AgentRecord) -> AgentLayoutDescriptor {
    AgentLayoutDescriptor {
        agent_id: agent.id.clone(),
        agent_name: agent.name.clone(),
        active: agent.active,
        layout_profile: agent.layout_profile.as_ref().map(export_profile),
    }
}

fn push_unique_path(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.iter().any(|existing| existing == &path) {
        paths.push(path);
    }
}

fn project_roots(project: &Project, environment: &Environment) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    push_unique_path(&mut roots, PathBuf::from(&project.repo_path));
    if project.kind == ProjectKind::Project {
        if let Some(workspaces) = environment.roots_by_project.get(&project.id) {
            for workspace in workspaces {
                push_unique_path(&mut roots, workspace.clone());
            }
        }
    }
    roots
}

fn find_project<'a>(projects: &'a [Project], id: &str) -> Option<&'a Project> {
    projects.iter().find(|project| project.id == id)
}

fn origin_for(item: &LibraryItemRecord, project: &Project) -> Option<LibraryOrigin> {
    if item.scope == LibraryScope::Global {
        return Some(LibraryOrigin::Global);
    }
    if item.excluded.iter().any(|id| id == &project.id) {
        return None;
    }
    if item.targets.iter().any(|id| id == &project.id) {
        return Some(LibraryOrigin::Direct);
    }
    if let Some(group_id) = project.group_id.as_deref() {
        if item.targets.iter().any(|id| id == group_id)
            && !item.own_only.iter().any(|id| id == group_id)
        {
            return Some(LibraryOrigin::Group);
        }
    }
    None
}

fn project_has_main(project: &Project, main_items: &[LibraryItemRecord]) -> bool {
    main_items.iter().any(|item| {
        item.item_type == LibraryItemType::Main
            && item.enabled
            && matches!(
                origin_for(item, project),
                Some(origin) if origin != LibraryOrigin::Global
            )
    })
}

fn item_export_kind(item_type: LibraryItemType) -> Option<InstructionKind> {
    match item_type {
        LibraryItemType::Skill => Some(InstructionKind::Skill),
        LibraryItemType::Command => Some(InstructionKind::Command),
        LibraryItemType::Main => Some(InstructionKind::Main),
        _ => None,
    }
}

/// Expands a project-scope item to the projects whose folders receive it.
fn item_projects(item: &LibraryItemRecord, projects: &[Project]) -> Vec<Project> {
    if item.scope == LibraryScope::Global {
        return Vec::new();
    }
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    for target in &item.targets {
        let Some(project) = find_project(projects, target) else {
            continue;
        };
        if project.kind == ProjectKind::Source {
            continue;
        }
        if seen.insert(project.id.clone()) {
            result.push(project.clone());
        }
        if project.kind == ProjectKind::Group && !item.own_only.iter().any(|id| id == &project.id) {
            for member in projects.iter().filter(|candidate| {
                candidate.kind == ProjectKind::Project
                    && candidate.group_id.as_deref() == Some(project.id.as_str())
            }) {
                if seen.insert(member.id.clone()) {
                    result.push(member.clone());
                }
            }
        }
    }
    result.retain(|project| !item.excluded.iter().any(|id| id == &project.id));
    result
}

fn item_target_roots(item: &LibraryItemRecord, environment: &Environment) -> Vec<PathBuf> {
    if item.scope == LibraryScope::Global {
        return Vec::new();
    }
    let mut roots = Vec::new();
    for project in item_projects(item, &environment.projects) {
        for root in project_roots(&project, environment) {
            push_unique_path(&mut roots, root);
        }
    }
    roots
}

fn item_root_projects(item: &LibraryItemRecord, environment: &Environment) -> Vec<ProjectRoot> {
    if item.scope == LibraryScope::Global {
        return Vec::new();
    }
    let mut roots: Vec<ProjectRoot> = Vec::new();
    for project in item_projects(item, &environment.projects) {
        for root in project_roots(&project, environment) {
            if roots
                .iter()
                .any(|existing| existing.root == root && existing.project.id == project.id)
            {
                continue;
            }
            roots.push(ProjectRoot {
                project: project.clone(),
                root,
            });
        }
    }
    roots
}

fn all_project_root_projects(environment: &Environment) -> Vec<ProjectRoot> {
    let mut roots = Vec::new();
    for project in environment
        .projects
        .iter()
        .filter(|project| project.kind == ProjectKind::Project)
    {
        for root in project_roots(project, environment) {
            if roots
                .iter()
                .any(|existing: &ProjectRoot| existing.root == root)
            {
                continue;
            }
            roots.push(ProjectRoot {
                project: project.clone(),
                root,
            });
        }
    }
    roots
}

fn build_export_instruction_item(
    item: &LibraryItemWithContent,
    agents: &[AgentLayoutDescriptor],
    target_roots: Vec<PathBuf>,
) -> Option<InstructionExportItem> {
    let kind = item_export_kind(item.item_type)?;
    let agent_ids: BTreeSet<&str> = agents.iter().map(|agent| agent.agent_id.as_str()).collect();
    let overrides = item
        .overrides
        .iter()
        .filter(|(agent_id, _)| agent_ids.contains(agent_id.as_str()))
        .map(|(agent_id, content)| (agent_id.clone(), content.clone()))
        .collect();
    Some(InstructionExportItem {
        slug: item.slug.clone(),
        name: item.title.clone(),
        description: item.description.clone(),
        kind,
        scope: match item.scope {
            LibraryScope::Global => InstructionScope::Global,
            LibraryScope::Project => InstructionScope::Project,
        },
        enabled: item.enabled,
        agent_filter: item.agent_filter.clone(),
        default_body: item.content.clone(),
        overrides,
        frontmatter: item.frontmatter.clone(),
        target_roots,
    })
}

fn export_instruction_item(
    item: &LibraryItemWithContent,
    environment: &Environment,
    agents: &[AgentLayoutDescriptor],
) -> Option<InstructionExportItem> {
    build_export_instruction_item(item, agents, item_target_roots(&item.item, environment))
}

fn build_exclude_targets(
    roots: &[ProjectRoot],
    main_items: &[LibraryItemRecord],
    hidden_only: bool,
) -> Vec<ProjectExcludeTarget> {
    roots
        .iter()
        .filter(|entry| !hidden_only || entry.project.hide_from_git)
        .map(|entry| ProjectExcludeTarget {
            repo_path: entry.root.clone(),
            hide_from_git: entry.project.hide_from_git,
            has_project_main: project_has_main(&entry.project, main_items),
        })
        .collect()
}

fn exclude_targets_for_item(
    item: &LibraryItemRecord,
    environment: &Environment,
    main_items: &[LibraryItemRecord],
) -> Vec<ProjectExcludeTarget> {
    if item_export_kind(item.item_type).is_none() || !item.enabled {
        return Vec::new();
    }
    let roots = item_root_projects(item, environment);
    build_exclude_targets(&roots, main_items, true)
}

impl InstructionWorkflows {
    /// Builds the instruction workflows over the database, settings facade,
    /// projects facade, filesystem projection engine and temporary Node ports.
    pub fn new(
        db: SqliteDatabase,
        settings: Arc<Settings>,
        projects: Arc<Projects>,
        instructions: Arc<AgentInstructions>,
        workspaces: Arc<dyn WorkspaceRootsLookup>,
        proposals: Arc<dyn LibraryProposalBridge>,
    ) -> Self {
        Self {
            db,
            settings,
            projects,
            instructions,
            workspaces,
            proposals,
            write_lock: Arc::new(Mutex::new(())),
        }
    }

    pub(crate) fn lock_write(&self) -> MutexGuard<'_, ()> {
        self.write_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn sync_all_projection_locked(&self) -> WorkflowResult<SyncAllPlan> {
        let environment = self.prepare_environment()?;
        let all_items = self.read_all_items()?;
        let main_items: Vec<LibraryItemRecord> = all_items
            .iter()
            .filter(|item| item.item.item_type == LibraryItemType::Main && item.item.enabled)
            .map(|item| item.item.clone())
            .collect();
        let export_items: Vec<InstructionExportItem> = all_items
            .iter()
            .filter(|item| item.enabled)
            .filter_map(|item| export_instruction_item(item, &environment, &environment.all_agents))
            .collect();
        let roots = all_project_root_projects(&environment);
        let targets = build_exclude_targets(&roots, &main_items, false);
        self.instructions
            .sync_all_files(&export_items, &environment.all_agents, &targets)?;
        Ok(SyncAllPlan {
            targets,
            agents: environment.all_agents,
        })
    }

    pub(crate) async fn sync_all_excludes_for_plan(
        &self,
        plan: SyncAllPlan,
    ) -> Vec<ExcludeSyncWarning> {
        let mut warnings = Vec::new();
        for target in &plan.targets {
            if let Err(error) = self
                .instructions
                .sync_excludes(std::slice::from_ref(target), &plan.agents)
                .await
            {
                warnings.push(ExcludeSyncWarning {
                    repo_root: target.repo_path.clone(),
                    message: error.to_string(),
                });
            }
        }
        warnings
    }

    fn prepare_environment(&self) -> WorkflowResult<Environment> {
        let projects = self.projects.list_projects(None)?;
        let mut roots_by_project = BTreeMap::new();
        for project in &projects {
            if project.kind == ProjectKind::Project {
                let roots = self.workspaces.list_workspace_roots(&project.id)?;
                roots_by_project.insert(project.id.clone(), roots);
            }
        }
        let active_agents = self
            .settings
            .list_agents(true)?
            .iter()
            .map(layout_descriptor)
            .collect();
        let all_agents = self
            .settings
            .list_all_agents()?
            .iter()
            .map(layout_descriptor)
            .collect();
        Ok(Environment {
            projects,
            roots_by_project,
            active_agents,
            all_agents,
        })
    }

    fn read_all_items(&self) -> WorkflowResult<Vec<LibraryItemWithContent>> {
        let records = self
            .settings
            .list_library_items(LibraryItemFilter::default())?;
        let mut items = Vec::with_capacity(records.len());
        for record in records {
            if let Some(item) = self.settings.get_library_item(&record.id)? {
                items.push(item);
            }
        }
        Ok(items)
    }

    fn read_main_items(&self) -> WorkflowResult<Vec<LibraryItemRecord>> {
        Ok(self.settings.list_library_items(LibraryItemFilter {
            item_type: Some(LibraryItemType::Main),
            enabled_only: true,
            ..LibraryItemFilter::default()
        })?)
    }

    fn run_with_file_rollback<T>(
        &self,
        work: impl FnOnce(&mut SqliteTransaction<'_>, &mut Vec<FileBackupEntry>) -> WorkflowResult<T>,
    ) -> WorkflowResult<T> {
        let mut backups: Vec<FileBackupEntry> = Vec::new();
        let mut work_error: Option<WorkflowError> = None;
        let transaction_result = self.db.in_transaction(|tx| match work(tx, &mut backups) {
            Ok(value) => Ok(value),
            Err(error) => {
                let message = error.to_string();
                work_error = Some(error);
                Err(DbError::Query { message })
            }
        });
        match transaction_result {
            Ok(value) => Ok(value),
            Err(db_error) => {
                let original = work_error.unwrap_or_else(|| WorkflowError::from(db_error));
                if backups.is_empty() {
                    return Err(original);
                }
                match self.instructions.rollback_files(&backups) {
                    Ok(()) => Err(original),
                    Err(rollback_error) => Err(WorkflowError::RollbackFailed {
                        original: Box::new(original),
                        rollback: rollback_error.to_string(),
                    }),
                }
            }
        }
    }

    async fn sync_exclude_targets(
        &self,
        targets: &[ProjectExcludeTarget],
        agents: &[AgentLayoutDescriptor],
    ) -> Vec<ExcludeSyncWarning> {
        let mut warnings = Vec::new();
        for target in targets {
            if let Err(error) = self
                .instructions
                .sync_excludes(std::slice::from_ref(target), agents)
                .await
            {
                warnings.push(ExcludeSyncWarning {
                    repo_root: target.repo_path.clone(),
                    message: error.to_string(),
                });
            }
        }
        warnings
    }

    async fn sync_excludes_for_item(
        &self,
        item: &LibraryItemWithContent,
        environment: &Environment,
    ) -> WorkflowResult<Vec<ExcludeSyncWarning>> {
        if item_export_kind(item.item_type).is_none()
            || !item.enabled
            || item.scope == LibraryScope::Global
        {
            return Ok(Vec::new());
        }
        let roots = item_root_projects(&item.item, environment);
        if !roots.iter().any(|entry| entry.project.hide_from_git) {
            return Ok(Vec::new());
        }
        let main_items = self.read_main_items()?;
        let targets = exclude_targets_for_item(&item.item, environment, &main_items);
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .sync_exclude_targets(&targets, &environment.active_agents)
            .await)
    }

    /// Saves, updates or detaches a library item in one transaction with
    /// filesystem projection and best-effort exclude updates after commit.
    pub async fn save_library_item(
        &self,
        input: SaveLibraryItemInput,
    ) -> WorkflowResult<LibraryMutationResult<LibraryItemWithContent>> {
        let (environment, outcome) = {
            let _guard = self.lock_write();
            let environment = self.prepare_environment()?;
            let detach_project_id = input
                .project_id
                .clone()
                .filter(|project_id| !project_id.is_empty());
            let outcome = self.run_with_file_rollback(|tx, backups| {
                let before = match input.id.as_deref() {
                    Some(id) => unchecked::get_library_item_in_tx(&self.settings, tx, id)?,
                    None => None,
                };
                if let Some(before_item) = before.as_ref() {
                    if let Some(export) = export_instruction_item(
                        before_item,
                        &environment,
                        &environment.active_agents,
                    ) {
                        let only_roots = detach_project_id
                            .as_deref()
                            .and_then(|id| find_project(&environment.projects, id))
                            .map(|project| project_roots(project, &environment));
                        let entries = self.instructions.unsync_item_files(
                            &export,
                            &environment.active_agents,
                            only_roots.as_deref(),
                        )?;
                        backups.extend(entries);
                    }
                }
                let mutation = unchecked::save_library_item_in_tx(&self.settings, tx, input)?;
                if let Some(export) = export_instruction_item(
                    &mutation.item,
                    &environment,
                    &environment.active_agents,
                ) {
                    let entries = self.instructions.sync_items_files(
                        std::slice::from_ref(&export),
                        &environment.active_agents,
                    )?;
                    backups.extend(entries);
                }
                Ok(mutation)
            })?;
            (environment, outcome)
        };
        let exclude_warnings = self
            .sync_excludes_for_item(&outcome.item, &environment)
            .await?;
        Ok(LibraryMutationResult {
            item: outcome.item,
            exclude_warnings,
        })
    }

    /// Applies a library proposal atomically. Stale snapshots commit the
    /// `stale` status through the bridge and return a separate outcome without
    /// touching the item or files.
    pub async fn apply_library_proposal(
        &self,
        proposal_id: &str,
        override_availability: Option<LibraryAvailability>,
    ) -> WorkflowResult<ApplyLibraryProposalOutcome> {
        let (environment, outcome) = {
            let _guard = self.lock_write();
            let environment = self.prepare_environment()?;
            let outcome = self.run_with_file_rollback(|tx, backups| {
                let context = self.proposals.load_for_apply_in_tx(tx, proposal_id)?;
                let before = match context.item_id.as_deref() {
                    Some(id) => unchecked::get_library_item_in_tx(&self.settings, tx, id)?,
                    None => None,
                };
                if context.action == LibraryProposalAction::Update {
                    let snapshot_matches = match (&before, &context.snapshot) {
                        (Some(current), Some(snapshot)) => {
                            current.item == snapshot.item && current.content == snapshot.content
                        }
                        _ => false,
                    };
                    if !snapshot_matches {
                        let reason = "Proposal is stale: the library item changed".to_string();
                        self.proposals.mark_stale_in_tx(tx, proposal_id)?;
                        return Ok(ApplyTxOutcome::Stale {
                            proposal_id: proposal_id.to_string(),
                            reason,
                        });
                    }
                }
                if let Some(expected) = &context.instruction_snapshot {
                    if is_text_instruction_type(context.item_type) {
                        let current = unchecked::instruction_text_for_in_tx(
                            &self.settings,
                            tx,
                            context.item_type,
                            Some(&context.project_id),
                            context.scope,
                        )?;
                        if &current != expected {
                            let reason =
                                "Proposal is stale: the effective instruction changed".to_string();
                            self.proposals.mark_stale_in_tx(tx, proposal_id)?;
                            return Ok(ApplyTxOutcome::Stale {
                                proposal_id: proposal_id.to_string(),
                                reason,
                            });
                        }
                    }
                }
                let project = find_project(&environment.projects, &context.project_id)
                    .cloned()
                    .ok_or_else(|| WorkflowError::NotFound {
                        message: "Project not found".to_string(),
                    })?;
                let detached = before.as_ref().is_some_and(|item| {
                    origin_for(&item.item, &project) == Some(LibraryOrigin::Group)
                });
                let (scope, targets, own_only) = match override_availability.clone() {
                    Some(availability) => (
                        availability.scope,
                        availability.targets,
                        availability.own_only,
                    ),
                    None => (
                        context.scope,
                        context.targets.clone(),
                        context.own_only.clone(),
                    ),
                };
                let input = SaveLibraryItemInput {
                    id: context.item_id.clone(),
                    project_id: detached.then(|| context.project_id.clone()),
                    item_type: Some(context.item_type),
                    slug: Some(context.slug.clone()),
                    title: Some(context.title.clone()),
                    description: Some(context.description.clone()),
                    scope: Some(scope),
                    targets: Some(targets),
                    own_only: Some(own_only),
                    frontmatter: Some(context.frontmatter.clone()),
                    agent_filter: None,
                    enabled: None,
                    content: Some(context.content.clone()),
                };
                if let Some(before_item) = before.as_ref() {
                    if let Some(export) = export_instruction_item(
                        before_item,
                        &environment,
                        &environment.active_agents,
                    ) {
                        let only_roots = detached.then(|| project_roots(&project, &environment));
                        let entries = self.instructions.unsync_item_files(
                            &export,
                            &environment.active_agents,
                            only_roots.as_deref(),
                        )?;
                        backups.extend(entries);
                    }
                }
                let mutation = unchecked::save_library_item_in_tx(&self.settings, tx, input)?;
                if let Some(export) = export_instruction_item(
                    &mutation.item,
                    &environment,
                    &environment.active_agents,
                ) {
                    let entries = self.instructions.sync_items_files(
                        std::slice::from_ref(&export),
                        &environment.active_agents,
                    )?;
                    backups.extend(entries);
                }
                self.proposals
                    .mark_applied_in_tx(tx, proposal_id, &mutation.item.id)?;
                Ok(ApplyTxOutcome::Applied(mutation))
            })?;
            (environment, outcome)
        };
        match outcome {
            ApplyTxOutcome::Stale {
                proposal_id,
                reason,
            } => Ok(ApplyLibraryProposalOutcome::Stale {
                proposal_id,
                reason,
            }),
            ApplyTxOutcome::Applied(mutation) => {
                let exclude_warnings = self
                    .sync_excludes_for_item(&mutation.item, &environment)
                    .await?;
                Ok(ApplyLibraryProposalOutcome::Applied(
                    LibraryMutationResult {
                        item: mutation.item,
                        exclude_warnings,
                    },
                ))
            }
        }
    }

    /// Removes an item or excludes a shared group item for one project.
    pub async fn remove_library_item(
        &self,
        id: &str,
        project_id: Option<&str>,
    ) -> WorkflowResult<LibraryMutationResult<LibraryItemWithContent>> {
        let (environment, outcome) = {
            let _guard = self.lock_write();
            let environment = self.prepare_environment()?;
            let outcome = self.run_with_file_rollback(|tx, backups| {
                let before = unchecked::get_library_item_in_tx(&self.settings, tx, id)?
                    .ok_or_else(|| WorkflowError::NotFound {
                        message: "Not found".to_string(),
                    })?;
                if let Some(export) =
                    export_instruction_item(&before, &environment, &environment.active_agents)
                {
                    let only_roots = match project_id {
                        Some(pid) => {
                            let project =
                                find_project(&environment.projects, pid).ok_or_else(|| {
                                    WorkflowError::NotFound {
                                        message: "Project not found".to_string(),
                                    }
                                })?;
                            Some(project_roots(project, &environment))
                        }
                        None => None,
                    };
                    let entries = self.instructions.unsync_item_files(
                        &export,
                        &environment.active_agents,
                        only_roots.as_deref(),
                    )?;
                    backups.extend(entries);
                }
                let outcome = unchecked::remove_or_exclude_library_item_in_tx(
                    &self.settings,
                    tx,
                    id,
                    project_id,
                )?;
                Ok(outcome)
            })?;
            (environment, outcome)
        };
        let exclude_warnings = self
            .sync_excludes_for_item(&outcome.item, &environment)
            .await?;
        Ok(LibraryMutationResult {
            item: outcome.item,
            exclude_warnings,
        })
    }

    /// Stores or removes one agent override and resynchronizes its files.
    pub async fn set_library_override(
        &self,
        item_id: &str,
        agent_type: &str,
        content: Option<&str>,
    ) -> WorkflowResult<LibraryMutationResult<LibraryItemWithContent>> {
        let (environment, item) = {
            let _guard = self.lock_write();
            let environment = self.prepare_environment()?;
            let item = self.run_with_file_rollback(|tx, backups| {
                let before = unchecked::get_library_item_in_tx(&self.settings, tx, item_id)?
                    .ok_or_else(|| WorkflowError::NotFound {
                        message: "Not found".to_string(),
                    })?;
                if let Some(export) =
                    export_instruction_item(&before, &environment, &environment.active_agents)
                {
                    let entries = self.instructions.unsync_item_files(
                        &export,
                        &environment.active_agents,
                        None,
                    )?;
                    backups.extend(entries);
                }
                let after = unchecked::set_library_override_in_tx(
                    &self.settings,
                    tx,
                    item_id,
                    agent_type,
                    content,
                )?;
                if let Some(export) =
                    export_instruction_item(&after, &environment, &environment.active_agents)
                {
                    let entries = self.instructions.sync_items_files(
                        std::slice::from_ref(&export),
                        &environment.active_agents,
                    )?;
                    backups.extend(entries);
                }
                Ok(after)
            })?;
            (environment, item)
        };
        let exclude_warnings = self.sync_excludes_for_item(&item, &environment).await?;
        Ok(LibraryMutationResult {
            item,
            exclude_warnings,
        })
    }

    /// Runs a full synchronization of every instruction, cleans orphaned
    /// `plangent-*` files and updates excludes repository by repository.
    pub async fn sync_all_instructions(&self) -> WorkflowResult<Vec<ExcludeSyncWarning>> {
        let plan = {
            let _guard = self.lock_write();
            self.sync_all_projection_locked()?
        };
        Ok(self.sync_all_excludes_for_plan(plan).await)
    }

    /// Resynchronizes `.git/info/exclude` for all projects or the specified
    /// project identifiers.
    pub async fn sync_excludes(
        &self,
        project_ids: Option<&[String]>,
    ) -> WorkflowResult<Vec<ExcludeSyncWarning>> {
        let (targets, active_agents) = {
            let _guard = self.lock_write();
            let environment = self.prepare_environment()?;
            let selected: Vec<Project> = match project_ids {
                Some(ids) => {
                    let mut seen = BTreeSet::new();
                    let mut selected = Vec::new();
                    for id in ids {
                        if !seen.insert(id.clone()) {
                            continue;
                        }
                        if let Some(project) = find_project(&environment.projects, id) {
                            if project.kind == ProjectKind::Project {
                                selected.push(project.clone());
                            }
                        }
                    }
                    selected
                }
                None => environment
                    .projects
                    .iter()
                    .filter(|project| project.kind == ProjectKind::Project)
                    .cloned()
                    .collect(),
            };
            let mut roots = Vec::new();
            for project in &selected {
                for root in project_roots(project, &environment) {
                    roots.push(ProjectRoot {
                        project: project.clone(),
                        root,
                    });
                }
            }
            let main_items = self.read_main_items()?;
            let targets = build_exclude_targets(&roots, &main_items, false);
            (targets, environment.active_agents)
        };
        Ok(self.sync_exclude_targets(&targets, &active_agents).await)
    }

    /// Materializes project instructions into a new worktree root.
    pub fn sync_workspace_instructions(&self, project_id: &str, root: &Path) -> WorkflowResult<()> {
        let _guard = self.lock_write();
        let project =
            self.projects
                .get_project(project_id)?
                .ok_or_else(|| WorkflowError::NotFound {
                    message: "Project not found".to_string(),
                })?;
        let active_agents: Vec<AgentLayoutDescriptor> = self
            .settings
            .list_agents(true)?
            .iter()
            .map(layout_descriptor)
            .collect();
        let mut items = Vec::new();
        for resolved in self.settings.library_items_for(project_id, None)? {
            if !resolved.item.enabled
                || resolved.item.scope != LibraryScope::Project
                || origin_for(&resolved.item, &project).is_none()
            {
                continue;
            }
            let Some(item) = self.settings.get_library_item(&resolved.item.id)? else {
                continue;
            };
            if let Some(export) = build_export_instruction_item(&item, &active_agents, Vec::new()) {
                items.push(export);
            }
        }
        self.instructions
            .sync_workspace(root, &items, &active_agents)?;
        Ok(())
    }

    pub(crate) fn cleanup_agent_layout_locked(
        &self,
        layout: &AgentLayoutDescriptor,
    ) -> WorkflowResult<()> {
        let environment = self.prepare_environment()?;
        let mut roots = Vec::new();
        for project in environment
            .projects
            .iter()
            .filter(|project| project.kind == ProjectKind::Project)
        {
            for root in project_roots(project, &environment) {
                push_unique_path(&mut roots, root);
            }
        }
        let all_items = self.read_all_items()?;
        let exports: Vec<InstructionExportItem> = all_items
            .iter()
            .filter(|item| item.enabled)
            .filter_map(|item| export_instruction_item(item, &environment, &environment.all_agents))
            .collect();
        let keep_agents: Vec<AgentLayoutDescriptor> = environment
            .active_agents
            .iter()
            .filter(|agent| {
                !(agent.agent_id == layout.agent_id
                    && agent.layout_profile == layout.layout_profile)
            })
            .cloned()
            .collect();
        let keep_main_sections = self
            .instructions
            .main_sections_by_path(&exports, &keep_agents)?;
        self.instructions
            .remove_agent_files_keeping(layout, &roots, &keep_main_sections)?;
        Ok(())
    }

    /// Removes every `plangent-*` file of the given agent layout from project
    /// workspaces and global folders.
    pub fn cleanup_agent_layout(&self, layout: &AgentLayoutDescriptor) -> WorkflowResult<()> {
        let _guard = self.lock_write();
        self.cleanup_agent_layout_locked(layout)
    }

    /// Unsyncs files inherited from the old group and syncs files inherited
    /// from the new group for one project, recording every touched file in
    /// `backups`.
    fn resync_group_items(
        &self,
        environment: &Environment,
        all_items: &[LibraryItemWithContent],
        before: &Project,
        after: &Project,
        backups: &mut Vec<FileBackupEntry>,
    ) -> WorkflowResult<Vec<ProjectExcludeTarget>> {
        let after_group_ids: BTreeSet<String> = all_items
            .iter()
            .filter(|item| origin_for(&item.item, after) == Some(LibraryOrigin::Group))
            .map(|item| item.id.clone())
            .collect();
        let after_roots = project_roots(after, environment);
        for item in all_items {
            if origin_for(&item.item, before) != Some(LibraryOrigin::Group) {
                continue;
            }
            if after_group_ids.contains(&item.id) {
                continue;
            }
            if let Some(export) =
                export_instruction_item(item, environment, &environment.active_agents)
            {
                let entries = self.instructions.unsync_item_files_with_backups(
                    &export,
                    &environment.active_agents,
                    Some(&after_roots),
                )?;
                backups.extend(entries);
            }
        }
        let mut exclude_targets = Vec::new();
        let main_items: Vec<LibraryItemRecord> = all_items
            .iter()
            .filter(|item| item.item.item_type == LibraryItemType::Main && item.item.enabled)
            .map(|item| item.item.clone())
            .collect();
        for item in all_items {
            if !item.enabled || origin_for(&item.item, after) != Some(LibraryOrigin::Group) {
                continue;
            }
            if let Some(export) =
                export_instruction_item(item, environment, &environment.active_agents)
            {
                let entries = self
                    .instructions
                    .sync_items_files(std::slice::from_ref(&export), &environment.active_agents)?;
                backups.extend(entries);
                exclude_targets.extend(exclude_targets_for_item(
                    &item.item,
                    environment,
                    &main_items,
                ));
            }
        }
        Ok(exclude_targets)
    }

    /// Captures active worktree roots of the projects before a SQLite
    /// transaction is opened.
    pub(crate) fn snapshot_workspace_roots(
        &self,
        project_ids: &[String],
    ) -> WorkflowResult<BTreeMap<String, Vec<PathBuf>>> {
        let mut roots = BTreeMap::new();
        for project_id in project_ids {
            if roots.contains_key(project_id) {
                continue;
            }
            let entries = self.workspaces.list_workspace_roots(project_id)?;
            roots.insert(project_id.clone(), entries);
        }
        Ok(roots)
    }

    /// Resynchronizes group-inherited instruction files when a project moves
    /// from one group to another.
    pub async fn resync_after_regroup(
        &self,
        before: &Project,
        after: &Project,
    ) -> WorkflowResult<()> {
        if before.group_id == after.group_id {
            return Ok(());
        }
        let (exclude_targets, active_agents) = {
            let _guard = self.lock_write();
            let environment = self.prepare_environment()?;
            let all_items = self.read_all_items()?;
            let mut backups = Vec::new();
            let targets = match self.resync_group_items(
                &environment,
                &all_items,
                before,
                after,
                &mut backups,
            ) {
                Ok(targets) => targets,
                Err(error) => {
                    if !backups.is_empty() {
                        if let Err(rollback) = self.rollback_backups(&backups) {
                            return Err(WorkflowError::RollbackFailed {
                                original: Box::new(error),
                                rollback: rollback.to_string(),
                            });
                        }
                    }
                    return Err(error);
                }
            };
            (targets, environment.active_agents)
        };
        if !exclude_targets.is_empty() {
            let _warnings = self
                .sync_exclude_targets(&exclude_targets, &active_agents)
                .await;
        }
        Ok(())
    }

    /// Resynchronizes group-inherited instruction files strictly inside the
    /// supplied transaction. The caller holds `write_guard` and passes the
    /// worktree-root snapshot captured before opening the transaction; every
    /// touched file is recorded in `backups`.
    pub(crate) fn resync_after_regroup_in_tx(
        &self,
        write_guard: &MutexGuard<'_, ()>,
        tx: &mut SqliteTransaction<'_>,
        before: &Project,
        after: &Project,
        roots_by_project: &BTreeMap<String, Vec<PathBuf>>,
        backups: &mut Vec<FileBackupEntry>,
    ) -> WorkflowResult<RegroupExcludePlan> {
        let _ = write_guard;
        if before.group_id == after.group_id {
            return Ok(RegroupExcludePlan {
                targets: Vec::new(),
                active_agents: Vec::new(),
            });
        }
        let projects = plangent_projects::unchecked::list_projects_in_tx(&self.projects, &*tx)?;
        let active_agents: Vec<AgentLayoutDescriptor> =
            unchecked::list_agents_in_tx(&self.settings, &*tx, true)?
                .iter()
                .map(layout_descriptor)
                .collect();
        let all_agents: Vec<AgentLayoutDescriptor> =
            unchecked::list_all_agents_in_tx(&self.settings, &*tx)?
                .iter()
                .map(layout_descriptor)
                .collect();
        let all_items = unchecked::list_library_items_with_content_in_tx(
            &self.settings,
            tx,
            LibraryItemFilter::default(),
        )?;
        let environment = Environment {
            projects,
            roots_by_project: roots_by_project.clone(),
            active_agents,
            all_agents,
        };
        let targets = self.resync_group_items(&environment, &all_items, before, after, backups)?;
        Ok(RegroupExcludePlan {
            targets,
            active_agents: environment.active_agents,
        })
    }

    /// Best-effort `.git/info/exclude` synchronization after a committed regroup.
    pub(crate) async fn sync_regroup_excludes(
        &self,
        plan: &RegroupExcludePlan,
    ) -> Vec<ExcludeSyncWarning> {
        self.sync_exclude_targets(&plan.targets, &plan.active_agents)
            .await
    }

    /// Restores files recorded in a workflow-wide backup journal.
    pub(crate) fn rollback_backups(&self, backups: &[FileBackupEntry]) -> WorkflowResult<()> {
        Ok(self.instructions.rollback_files(backups)?)
    }
}
