//! Typed Git failures.

use std::path::PathBuf;

use thiserror::Error;

use super::CommitViolation;

pub type GitResult<T> = Result<T, GitError>;

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum GitError {
    /// Git itself is not available on this machine.
    #[error("Git is unavailable: {message}")]
    GitUnavailable { message: String },

    /// The working folder is not a Git repository.
    #[error("Project is not a Git repository")]
    NotRepository,

    /// The caller passed an invalid path, name, reference or argument.
    #[error("{message}")]
    InvalidInput { message: String },

    /// The checked out commit changed between the caller's check and the write.
    #[error("HEAD changed: expected {expected}, actual {actual:?}")]
    StaleHead {
        expected: String,
        actual: Option<String>,
    },

    /// The checked out branch changed between the caller's check and the write.
    #[error("Ветка изменилась: ожидалась {expected}, сейчас {actual:?}")]
    StaleBranch {
        expected: String,
        actual: Option<String>,
    },

    /// The working tree no longer matches the reviewed snapshot.
    #[error("Рабочие файлы изменились вне завершения. Откройте внешний клиент")]
    StaleSnapshot { expected: String, actual: String },

    /// The commits of the range are already reachable from the remote.
    #[error("Коммиты уже опубликованы. Пересборка недоступна")]
    CommitsPublished,

    /// The base commit is not part of the history of the expected HEAD.
    #[error("Базовый коммит {base} не является предком {head}")]
    BaseNotAncestor { base: String, head: String },

    /// Another merge, rebase, cherry-pick or revert is in progress.
    #[error("Идёт {operation}: завершите или отмените его в своём git-клиенте")]
    OperationInProgress { operation: String },

    /// No merge, rebase, cherry-pick or revert is in progress.
    #[error("Нет незавершённого merge, rebase, cherry-pick или revert")]
    NoOperationInProgress,

    /// A branch is checked out in a worktree and cannot be switched to or
    /// deleted from another checkout.
    #[error("Ветка {branch} уже открыта в другой рабочей папке: {path}")]
    BranchInUse { branch: String, path: String },

    /// The operation needs a clean index and working tree.
    #[error("В рабочей папке есть незакоммиченные изменения")]
    DirtyWorktree { files: Vec<PathBuf> },

    /// The commit message contains forbidden text and needs an explicit
    /// override.
    #[error("Forbidden text in commit message. Explicit override is required.")]
    ForbiddenMessage { violations: Vec<CommitViolation> },

    /// Git stopped on a merge conflict.
    #[error("Git operation stopped at a conflict")]
    Conflict { output: String },

    /// A repository hook rejected the operation.
    #[error("Git hook rejected the operation")]
    HookRejected { output: String },

    /// The remote rejected the credentials.
    #[error("Ошибка авторизации. Для SSO используйте PAT вместо пароля или SSH.")]
    Authentication { output: String },

    /// Pull cannot fast-forward the local branch.
    #[error("Ветки разошлись. Откройте внешний Git-клиент.")]
    Diverged { output: String },

    /// A rebase pull failed; the aborted operation left the folder as it was.
    #[error("Rebase не удался: конфликты или незакоммиченные изменения. Он отменён, ничего не изменилось.")]
    RebaseFailed { output: String },

    /// The operation exceeded its timeout. The process tree was terminated.
    #[error("Git operation timed out")]
    Timeout { output: String },

    /// The operation was cancelled by its caller. The process tree was terminated.
    #[error("Git operation cancelled")]
    Cancelled { output: String },

    /// Other Git failure. `output` is redacted diagnostics.
    #[error("Git operation failed")]
    Failed { code: Option<i32>, output: String },

    /// The process could not be spawned or reaped.
    #[error("Git process failed: {message}")]
    Io { message: String },
}

impl GitError {
    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::InvalidInput {
            message: message.into(),
        }
    }

    pub fn cancelled() -> Self {
        Self::Cancelled {
            output: String::new(),
        }
    }

    /// Attaches diagnostics collected before cancellation or timeout.
    pub(crate) fn with_output(mut self, output: String) -> Self {
        match &mut self {
            Self::Timeout { output: current } | Self::Cancelled { output: current }
                if current.is_empty() =>
            {
                *current = output;
            }
            _ => {}
        }
        self
    }
}
