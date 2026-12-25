//! Storage contracts of the projects domain.
//!
//! [`ProjectsRepository`] owns the `projects` table; the SQLite implementation
//! lives in [`sqlite`]. Level 1 crates may link each other: the services call
//! the real `plangent-git` and `plangent-integrations` facades directly. Only
//! the temporary Node bridges (docs hooks and active-task counting) remain
//! traits implemented at the composition level.

pub mod sqlite;

use std::collections::HashMap;

use plangent_platform::db::sqlite::SqliteTransaction;
use serde_json::Value;
pub use tokio_util::sync::CancellationToken;

use crate::models::{DocsSelection, Project, ProjectKind, ProjectsResult, SourceType};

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
    /// Inserts a complete row inside an active transaction.
    fn insert_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        record: &NewProjectRecord,
    ) -> ProjectsResult<()>;
    /// Updates every mutable field of an existing row.
    fn update(&self, id: &str, record: &UpdateProjectRecord) -> ProjectsResult<()>;
    /// Updates every mutable field of an existing row inside an active
    /// transaction.
    fn update_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
        record: &UpdateProjectRecord,
    ) -> ProjectsResult<()>;
    /// Runs `work` inside one top-level write transaction.
    fn with_write_transaction(
        &self,
        work: &mut dyn FnMut(&mut SqliteTransaction<'_>) -> ProjectsResult<()>,
    ) -> ProjectsResult<()>;
    /// Deletes a row; `false` when it did not exist.
    fn delete(&self, id: &str) -> ProjectsResult<bool>;
    /// Whether any project or source still references the connection.
    fn is_connection_in_use(&self, connection_id: &str) -> ProjectsResult<bool>;
    /// Whether any project or source references the connection inside `tx`.
    fn is_connection_in_use_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        connection_id: &str,
    ) -> ProjectsResult<bool>;
    /// Clears `default_agent_id` on every row that still points at the agent.
    fn clear_default_agent(&self, agent_id: &str) -> ProjectsResult<()>;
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
        fn accepts_docs(_hooks: Arc<dyn DocsSourceHooks>) {}
        fn accepts_tasks(_tasks: Arc<dyn ActiveTasksCounter>) {}
        let _ = accepts_repository;
        let _ = accepts_docs;
        let _ = accepts_tasks;
    }
}
