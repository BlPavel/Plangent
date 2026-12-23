//! Business rules of the projects domain.
//!
//! The services receive a [`Context`] of storage and cross-domain ports and
//! never touch SQL or concrete implementation types.

pub mod access_roots;
pub mod git_setup;
pub mod groups;
pub mod projects;

use std::path::Path;
use std::sync::Mutex;

use crate::repositories::{
    ActiveTasksCounter, ConnectionsLookup, GitSettingsValidator, ProjectGitOperations,
    ProjectsRepository,
};

/// Storage and cross-domain ports shared by the project services.
///
/// Constructed by the [`crate::api::Projects`] facade; services never build
/// one from concrete implementation types.
pub struct Context<'a> {
    /// `projects` table storage.
    pub repo: &'a dyn ProjectsRepository,
    /// `git_settings` validation from `plangent-settings`.
    pub git_settings: &'a dyn GitSettingsValidator,
    /// Integration connections from `plangent-integrations`.
    pub connections: &'a dyn ConnectionsLookup,
    /// Git operations from `plangent-git`.
    pub git: &'a dyn ProjectGitOperations,
    /// Open task counts and open multitask participation from the Node-owned tasks.
    pub active_tasks: &'a dyn ActiveTasksCounter,
    /// Root of managed service folders (`groups/`, `sources/`).
    pub data_dir: &'a Path,
    /// Serializes uniqueness checks with inserts and updates of projects.
    pub write_lock: &'a Mutex<()>,
}
