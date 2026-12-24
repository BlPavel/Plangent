//! Storage contracts of the projects domain.
//!
//! [`ProjectsRepository`] owns the `projects` table; the SQLite implementation
//! lives in [`sqlite`]. Every other trait here is a cross-domain dependency
//! declared by this crate and implemented at the composition level
//! (`plangent-node`), so Level 1 crates never link each other: the Git
//! settings validator comes from `plangent-settings`, connections from
//! `plangent-integrations`, Git operations from `plangent-git`, docs hooks from
//! the Node engine and the active-task counter from a temporary bridge.

pub mod sqlite;

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;
pub use tokio_util::sync::CancellationToken;

use crate::models::{
    ConnectionSummary, DocsSelection, OutputCallback, ParsedRemote, Project, ProjectKind,
    ProjectsResult, SourceType,
};

/// A row to insert into `projects`.
#[derive(Debug, Clone, PartialEq)]
pub struct NewProjectRecord {
    /// Primary key.
    pub id: String,
    /// Project, group or source.
    pub kind: ProjectKind,
    /// Display name.
    pub name: String,
    /// Unique `@key`, `None` for groups.
    pub key: Option<String>,
    /// Absolute folder.
    pub repo_path: String,
    /// Parent group of a project.
    pub group_id: Option<String>,
    /// Icon name.
    pub icon: String,
    /// Agent-facing description.
    pub description: String,
    /// Default agent.
    pub default_agent_id: Option<String>,
    /// Project configuration.
    pub config: Value,
    /// Whether the project is hidden from Git operations.
    pub hide_from_git: bool,
    /// Normalized remote URL without credentials.
    pub clone_url: String,
    /// Project path on the code host.
    pub host_project_path: String,
    /// Validated Git settings.
    pub git_settings: Value,
    /// Folder or docs source.
    pub source_type: SourceType,
    /// Integration connection of a docs source.
    pub connection_id: Option<String>,
    /// Provider-specific documentation configuration.
    pub docs_config: Value,
    /// Selected documentation nodes.
    pub docs_selection: Vec<DocsSelection>,
}

/// The mutable part of a `projects` row.
///
/// `kind` never changes after creation, so it is not part of an update.
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateProjectRecord {
    /// Display name.
    pub name: String,
    /// Unique `@key`, `None` for groups.
    pub key: Option<String>,
    /// Absolute folder.
    pub repo_path: String,
    /// Parent group of a project.
    pub group_id: Option<String>,
    /// Icon name.
    pub icon: String,
    /// Agent-facing description.
    pub description: String,
    /// Default agent.
    pub default_agent_id: Option<String>,
    /// Project configuration.
    pub config: Value,
    /// Whether the project is hidden from Git operations.
    pub hide_from_git: bool,
    /// Normalized remote URL without credentials.
    pub clone_url: String,
    /// Project path on the code host.
    pub host_project_path: String,
    /// Validated Git settings.
    pub git_settings: Value,
    /// Folder or docs source.
    pub source_type: SourceType,
    /// Integration connection of a docs source.
    pub connection_id: Option<String>,
    /// Provider-specific documentation configuration.
    pub docs_config: Value,
    /// Selected documentation nodes.
    pub docs_selection: Vec<DocsSelection>,
}

/// Storage of the `projects` table.
///
/// All SQL stays behind this contract; services never see rows, column names
/// or JSON encoding. `list` and `group_members` order rows by name with
/// SQLite's `COLLATE NOCASE`.
pub trait ProjectsRepository: Send + Sync {
    /// All rows, optionally filtered by kind.
    fn list(&self, kind: Option<ProjectKind>) -> ProjectsResult<Vec<Project>>;
    /// One row by primary key.
    fn get(&self, id: &str) -> ProjectsResult<Option<Project>>;
    /// One project or source by `@key`; groups are never returned.
    fn get_by_key(&self, key: &str) -> ProjectsResult<Option<Project>>;
    /// Projects of a group ordered by name.
    fn group_members(&self, group_id: &str) -> ProjectsResult<Vec<Project>>;
    /// Inserts a complete row.
    fn insert(&self, record: &NewProjectRecord) -> ProjectsResult<()>;
    /// Updates every mutable field of an existing row.
    fn update(&self, id: &str, record: &UpdateProjectRecord) -> ProjectsResult<()>;
    /// Deletes a row; `false` when it did not exist.
    fn delete(&self, id: &str) -> ProjectsResult<bool>;
    /// Whether any project or source still references the connection.
    fn is_connection_in_use(&self, connection_id: &str) -> ProjectsResult<bool>;
    /// Clears `default_agent_id` on every row that still points at the agent.
    fn clear_default_agent(&self, agent_id: &str) -> ProjectsResult<()>;
}

/// Validation and normalization of `git_settings` (implemented over
/// `plangent-settings` in `plangent-node`).
pub trait GitSettingsValidator: Send + Sync {
    /// Validates an arbitrary `git_settings` object and returns the stored
    /// normalized form.
    fn validate(&self, value: &Value) -> ProjectsResult<Value>;
}

/// Lookup of integration connections (implemented over
/// `plangent-integrations` in `plangent-node`).
pub trait ConnectionsLookup: Send + Sync {
    /// Fails with an integration error when the connection does not exist.
    fn require_connection(&self, id: &str) -> ProjectsResult<()>;
    /// All connections, for host matching during Git inspection.
    fn list_connections(&self) -> ProjectsResult<Vec<ConnectionSummary>>;
}

/// Git operations needed to inspect and clone project folders (implemented
/// over `plangent-git` in `plangent-node`).
#[async_trait::async_trait]
pub trait ProjectGitOperations: Send + Sync {
    /// Parses a supported SSH, SCP or HTTP(S) address; local paths and aliases
    /// return `None`.
    fn parse_url(&self, raw: &str) -> Option<ParsedRemote>;
    /// Whether both addresses point to the same repository.
    fn same_url(&self, left: &str, right: &str) -> bool;
    /// Whether the folder is inside a Git repository.
    async fn discover(&self, path: &Path) -> ProjectsResult<bool>;
    /// The actual `origin` of the repository, if any.
    async fn origin(&self, path: &Path) -> ProjectsResult<Option<String>>;
    /// Clones a remote into a destination with a timeout, streaming the output.
    async fn clone_repo(
        &self,
        source: &str,
        destination: &Path,
        cancel: Option<CancellationToken>,
        timeout: Duration,
        on_output: Option<OutputCallback>,
    ) -> ProjectsResult<()>;
}

/// Boundary of the Node.js `docs-sources` engine that stays outside this crate.
pub trait DocsSourceHooks: Send + Sync {
    /// Whether a synchronization of the source is currently running.
    fn is_sync_running(&self, project_id: &str) -> ProjectsResult<bool>;
    /// Validates and normalizes a provider-specific docs configuration.
    fn validate_config(&self, value: &Value) -> ProjectsResult<Value>;
}

/// Count of open tasks per project (temporary bridge in `plangent-node` until
/// the `tasks` domain moves to Rust).
pub trait ActiveTasksCounter: Send + Sync {
    /// Open tasks (`status <> 'done'`) grouped by project identifier.
    fn count_active_by_project(&self) -> ProjectsResult<HashMap<String, u64>>;
    /// Open multitasks whose `multitask_repos` include the project:
    /// `(parent_task_id, parent_task_key)`.
    fn active_multitasks_for_project(
        &self,
        _project_id: &str,
    ) -> ProjectsResult<Vec<(String, String)>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn contracts_are_object_safe_and_thread_safe() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<NewProjectRecord>();
        assert_send_sync::<UpdateProjectRecord>();

        fn accepts_repository(_repo: Arc<dyn ProjectsRepository>) {}
        fn accepts_git_settings(_validator: Arc<dyn GitSettingsValidator>) {}
        fn accepts_connections(_connections: Arc<dyn ConnectionsLookup>) {}
        fn accepts_git(_git: Arc<dyn ProjectGitOperations>) {}
        fn accepts_docs(_hooks: Arc<dyn DocsSourceHooks>) {}
        fn accepts_tasks(_tasks: Arc<dyn ActiveTasksCounter>) {}
        let _ = accepts_repository;
        let _ = accepts_git_settings;
        let _ = accepts_connections;
        let _ = accepts_git;
        let _ = accepts_docs;
        let _ = accepts_tasks;
    }
}
