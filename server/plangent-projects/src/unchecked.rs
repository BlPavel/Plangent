//! Single-domain write primitives for Level 3 workflows.
//!
//! Callers are responsible for validating cross-domain invariants (for example
//! `git_settings` through `plangent-settings`) before invoking these operations.

use plangent_platform::db::sqlite::SqliteTransaction;
use serde_json::Value;

use crate::api::Projects;
use crate::models::{
    CreateFromFolderOptions, GroupRepoLink, GroupRepoLinkInput, GroupRepoLinkPatch, OutputCallback,
    Project, ProjectsResult,
};
use crate::repositories::{CancellationToken, DocsSourceHooks};
use crate::services;

/// Creates a project, group or source with already validated `git_settings`.
pub fn create_project(
    projects: &Projects,
    input: &Value,
    git_settings: &Value,
    docs_hooks: &dyn DocsSourceHooks,
) -> ProjectsResult<Project> {
    services::projects::create_project(&projects.context(), input, git_settings, docs_hooks)
}

/// Updates a project; `git_settings` is supplied only when the patch contains
/// a new validated value, otherwise the stored settings are kept.
pub fn update_project(
    projects: &Projects,
    id: &str,
    input: &Value,
    git_settings: Option<&Value>,
    docs_hooks: &dyn DocsSourceHooks,
) -> ProjectsResult<Option<Project>> {
    services::projects::update_project(&projects.context(), id, input, git_settings, docs_hooks)
}

/// Lists all projects, groups and sources through the supplied transaction.
pub fn list_projects_in_tx(
    projects: &Projects,
    tx: &SqliteTransaction<'_>,
) -> ProjectsResult<Vec<Project>> {
    services::projects::list_projects_in_tx(&projects.context(), tx)
}

/// Reads one project through the supplied transaction.
pub fn get_project_in_tx(
    projects: &Projects,
    tx: &SqliteTransaction<'_>,
    id: &str,
) -> ProjectsResult<Option<Project>> {
    services::projects::get_project_in_tx(&projects.context(), tx, id)
}

/// Updates a project strictly inside the supplied transaction.
///
/// `git_settings` is supplied only when the patch contains a new validated
/// value, otherwise the stored settings are kept. Filesystem side effects
/// (`README.md`) are left to the workflow after commit.
pub fn update_project_in_tx(
    projects: &Projects,
    tx: &SqliteTransaction<'_>,
    id: &str,
    input: &Value,
    git_settings: Option<&Value>,
    docs_hooks: &dyn DocsSourceHooks,
) -> ProjectsResult<Option<Project>> {
    services::projects::update_project_in_tx(
        &projects.context(),
        tx,
        id,
        input,
        git_settings,
        docs_hooks,
    )
}

/// Lists group repository links through the supplied transaction.
pub fn list_group_repo_links_in_tx(
    projects: &Projects,
    tx: &SqliteTransaction<'_>,
    group_id: &str,
) -> ProjectsResult<Vec<GroupRepoLink>> {
    services::repo_links::list_group_repo_links_in_tx(&projects.context(), tx, group_id)
}

/// Creates a group repository link inside the supplied transaction.
pub fn create_group_repo_link_in_tx(
    projects: &Projects,
    tx: &SqliteTransaction<'_>,
    group_id: &str,
    input: &GroupRepoLinkInput,
) -> ProjectsResult<GroupRepoLink> {
    services::repo_links::create_group_repo_link_in_tx(&projects.context(), tx, group_id, input)
}

/// Applies a partial update to a group repository link inside `tx`.
pub fn update_group_repo_link_in_tx(
    projects: &Projects,
    tx: &SqliteTransaction<'_>,
    group_id: &str,
    link_id: &str,
    patch: &GroupRepoLinkPatch,
) -> ProjectsResult<GroupRepoLink> {
    services::repo_links::update_group_repo_link_in_tx(
        &projects.context(),
        tx,
        group_id,
        link_id,
        patch,
    )
}

/// Deletes a group repository link inside the supplied transaction.
pub fn delete_group_repo_link_in_tx(
    projects: &Projects,
    tx: &SqliteTransaction<'_>,
    group_id: &str,
    link_id: &str,
) -> ProjectsResult<()> {
    services::repo_links::delete_group_repo_link_in_tx(&projects.context(), tx, group_id, link_id)
}

/// Connects a folder or clones a repository with already validated `git_settings`.
#[allow(clippy::too_many_arguments)]
pub async fn create_project_from_folder(
    projects: &Projects,
    input: &Value,
    git_settings: &Value,
    options: CreateFromFolderOptions,
    docs_hooks: &dyn DocsSourceHooks,
    cancel: Option<CancellationToken>,
    on_output: Option<OutputCallback>,
) -> ProjectsResult<Project> {
    services::git_setup::create_project_from_folder(
        &projects.context(),
        input,
        git_settings,
        options,
        docs_hooks,
        cancel,
        on_output,
    )
    .await
}
