//! Data types and errors of the projects domain.
//!
//! The public shape of [`Project`] repeats the `@contracts/Project` contract
//! of the Node server field by field, so the native adapter can serialize it
//! without a translation table. Groups, projects and reference sources share
//! one table and one record; `kind` and `source_type` distinguish them.

pub mod error;
pub mod project;
pub mod repo_links;

/// Callback receiving streamed clone output chunks.
pub type OutputCallback = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

pub use error::{ProjectError, ProjectsResult};
pub use project::{
    ConnectionSummary, CreateFromFolderOptions, DocsSelection, ParsedRemote, Project,
    ProjectGitInspection, ProjectKind, ProjectWithActiveTasks, SourceType,
};
pub use repo_links::{
    GroupRepoLink, GroupRepoLinkCopyRule, GroupRepoLinkInput, GroupRepoLinkPatch,
};
