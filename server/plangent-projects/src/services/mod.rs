//! Business rules of the projects domain.
//!
//! The services receive a [`Context`] of storage, direct Level 1 facades and
//! the remaining temporary Node bridges; they never touch SQL.

pub mod access_roots;
pub mod git_setup;
pub mod groups;
pub mod projects;
pub mod repo_links;

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use plangent_git::{
    CloneRequest, Git, GitContext, GitError, RemoteUrl, Remotes, RepoPath, Repository,
};
use plangent_integrations::{IntegrationError, Integrations};

use crate::models::{OutputCallback, ProjectError, ProjectsResult};
use crate::repositories::{ActiveTasksCounter, CancellationToken, ProjectsRepository};

/// Storage and direct facades shared by the project services.
///
/// Constructed by the [`crate::api::Projects`] facade.
pub struct Context<'a> {
    /// `projects` table storage.
    pub repo: &'a dyn ProjectsRepository,
    /// Integration connections from `plangent-integrations`.
    pub integrations: &'a Integrations,
    /// Git operations from `plangent-git`.
    pub git: &'a Git,
    /// Open task counts and open multitask participation from the Node-owned tasks.
    pub active_tasks: &'a dyn ActiveTasksCounter,
    /// Root of managed service folders (`groups/`, `sources/`).
    pub data_dir: &'a Path,
    /// Serializes uniqueness checks with inserts and updates of projects.
    pub write_lock: &'a Mutex<()>,
}

impl Context<'_> {
    /// Parses a supported SSH, SCP or HTTP(S) address through `plangent-git`.
    pub(crate) fn parse_remote_url(&self, raw: &str) -> Option<RemoteUrl> {
        self.git.remotes(GitContext::new()).parse_url(raw).ok()
    }

    /// Whether both addresses point to the same repository.
    pub(crate) fn same_url(&self, left: &str, right: &str) -> bool {
        self.git.remotes(GitContext::new()).same_url(left, right)
    }

    /// Whether the folder is inside a Git repository.
    pub(crate) async fn discover_repository(&self, path: &Path) -> ProjectsResult<bool> {
        self.git
            .repository(GitContext::new())
            .discover(path)
            .await
            .map(|repository| repository.is_some())
            .map_err(project_git_error)
    }

    /// The actual `origin` of the repository, if any.
    pub(crate) async fn repository_origin(&self, path: &Path) -> ProjectsResult<Option<String>> {
        let repository = RepoPath::from_verified(path.to_path_buf());
        self.git
            .remotes(GitContext::new())
            .origin(&repository)
            .await
            .map_err(project_git_error)
    }

    /// Clones a remote into a destination with a timeout, streaming the output.
    pub(crate) async fn clone_repository(
        &self,
        source: &str,
        destination: &Path,
        cancel: Option<CancellationToken>,
        timeout: Duration,
        on_output: Option<OutputCallback>,
    ) -> ProjectsResult<()> {
        let mut context = GitContext::new().with_timeout(timeout);
        if let Some(callback) = on_output {
            context = context.with_progress(move |chunk: &str| callback(chunk));
        }
        if cancel.as_ref().is_some_and(|token| token.is_cancelled()) {
            context.cancel();
        }
        let watcher = cancel
            .clone()
            .filter(|token| !token.is_cancelled())
            .map(|token| {
                let context = context.clone();
                tokio::spawn(async move {
                    token.cancelled().await;
                    context.cancel();
                })
            });
        let request = CloneRequest::new(source.to_string(), destination.to_path_buf());
        let result = self.git.remotes(context).clone(request).await;
        if let Some(watcher) = watcher {
            watcher.abort();
        }
        match result {
            Ok(_) => Ok(()),
            Err(GitError::Cancelled { .. }) => Err(ProjectError::Cancelled),
            Err(error) => Err(project_git_error(error)),
        }
    }
}

/// Converts an integrations failure into the projects error contract.
pub(crate) fn integration_to_project(error: IntegrationError) -> ProjectError {
    ProjectError::Integration {
        code: error.code().to_owned(),
        message: error.to_string(),
        status: error.status(),
    }
}

/// Converts a Git failure into the projects error contract.
pub(crate) fn project_git_error(error: GitError) -> ProjectError {
    let message = error.to_string();
    let (code, status, output) = match &error {
        GitError::GitUnavailable { .. } => ("git_unavailable", 500, None),
        GitError::NotRepository => ("not_repository", 400, None),
        GitError::InvalidInput { .. } => ("invalid_input", 400, None),
        GitError::StaleHead { .. } => ("stale_head", 409, None),
        GitError::StaleBranch { .. } => ("stale_branch", 409, None),
        GitError::StaleSnapshot { .. } => ("stale_snapshot", 409, None),
        GitError::CommitsPublished => ("commits_published", 409, None),
        GitError::BaseNotAncestor { .. } => ("base_not_ancestor", 409, None),
        GitError::OperationInProgress { .. } => ("operation_in_progress", 409, None),
        GitError::NoOperationInProgress => ("no_operation", 409, None),
        GitError::BranchInUse { .. } => ("branch_in_use", 409, None),
        GitError::DirtyWorktree { .. } => ("dirty_worktree", 409, None),
        GitError::ForbiddenMessage { .. } => ("forbidden_message", 409, None),
        GitError::Conflict { output } => ("conflict", 409, Some(output.clone())),
        GitError::HookRejected { output } => ("hook_rejected", 409, Some(output.clone())),
        GitError::Authentication { output } => ("authentication", 409, Some(output.clone())),
        GitError::Diverged { output } => ("diverged", 409, Some(output.clone())),
        GitError::RebaseFailed { output } => ("rebase_failed", 409, Some(output.clone())),
        GitError::Timeout { output } => ("timeout", 409, Some(output.clone())),
        GitError::Cancelled { output } => ("cancelled", 409, Some(output.clone())),
        GitError::Failed { output, .. } => ("git_failed", 409, Some(output.clone())),
        GitError::Io { .. } => ("git_io", 500, None),
    };
    ProjectError::Git {
        code: code.to_owned(),
        message,
        output,
        status,
    }
}
