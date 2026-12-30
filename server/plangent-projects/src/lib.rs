//! Projects domain module of the Plangent server.
//!
//! The crate owns the lifecycle of projects, groups and reference sources,
//! the managed group/source folders and group `README.md`, the folder access
//! rules for agents (`writable_roots`, `read_only_roots`,
//! `mentioned_references`) and Git inspection/cloning when creating a project.
//! It stores rows in the `projects` table and never applies runtime policies:
//! the `docs-sources` engine, HTTP routing and code-host orchestration stay in
//! Node.js.
//!
//! Layers follow the standard database-domain layout: `models/` (data types
//! and errors), `services/` (business rules), `repositories/` (storage and
//! cross-domain traits) and `api.rs` (the public facade [`api::Projects`]).
//! The crate depends only on the Level 0 platform and utility crates; every
//! cross-domain call (`plangent-settings`, `plangent-integrations`,
//! `plangent-git`, the Node docs engine and active-task counting) goes through
//! a trait implemented at the composition level.

#![forbid(unsafe_code)]

pub mod api;
pub mod models;
pub mod repositories;
pub mod services;
pub mod unchecked;

#[cfg(test)]
mod test_support;

pub use api::Projects;
pub use models::{
    ConnectionSummary, CreateFromFolderOptions, DocsSelection, GroupRepoLink,
    GroupRepoLinkCopyRule, GroupRepoLinkInput, GroupRepoLinkPatch, OutputCallback, ParsedRemote,
    Project, ProjectError, ProjectGitInspection, ProjectKind, ProjectWithActiveTasks,
    ProjectsResult, SourceType,
};
pub use repositories::CancellationToken;
