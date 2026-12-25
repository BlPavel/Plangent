//! Single-domain write primitives for Level 3 workflows.
//!
//! Callers are responsible for validating cross-domain invariants (for example
//! `git_settings` through `plangent-settings`) before invoking these operations.

use serde_json::Value;

use crate::api::Projects;
use crate::models::{CreateFromFolderOptions, OutputCallback, Project, ProjectsResult};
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
