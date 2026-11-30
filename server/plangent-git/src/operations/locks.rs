//! Coordination of Git writes and network operations.
//!
//! Writes are serialized by the canonical checkout; fetch, push and pull, which
//! share refs between linked worktrees, are serialized by the canonical common
//! Git directory. If an operation needs both keys, the checkout key is taken
//! first and the common directory key second.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::contract::{GitContext, GitError, GitResult};
use crate::operations::process::run_git;

/// Holds one checkout or common-directory key until dropped.
#[derive(Debug)]
pub(crate) struct GitLockGuard {
    _guard: OwnedMutexGuard<()>,
}

/// Keyed asynchronous locks shared by every operation of one `Git` instance.
#[derive(Clone, Default)]
pub(crate) struct LockManager {
    entries: Arc<Mutex<HashMap<String, Weak<AsyncMutex<()>>>>>,
}

impl LockManager {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Serializes writes to one checkout.
    pub(crate) async fn acquire_checkout(
        &self,
        checkout: &Path,
        context: &GitContext,
    ) -> GitResult<GitLockGuard> {
        let key = checkout_key(checkout).await?;
        self.acquire_key(key, context).await
    }

    /// Serializes network operations, which share refs across linked worktrees.
    pub(crate) async fn acquire_network(
        &self,
        repo: &Path,
        context: &GitContext,
    ) -> GitResult<GitLockGuard> {
        let key = shared_key(repo, context).await?;
        self.acquire_key(key, context).await
    }

    /// Takes the checkout key and then the common-directory key, in that order.
    pub(crate) async fn acquire_compound(
        &self,
        repo: &Path,
        context: &GitContext,
    ) -> GitResult<Vec<GitLockGuard>> {
        let checkout = self.acquire_checkout(repo, context).await?;
        let network = self.acquire_network(repo, context).await?;
        Ok(vec![checkout, network])
    }

    /// A clone has no Git directory yet, so its parent path is the key.
    pub(crate) async fn acquire_clone(
        &self,
        destination: &Path,
        context: &GitContext,
    ) -> GitResult<GitLockGuard> {
        let key = clone_key(destination).await?;
        self.acquire_key(key, context).await
    }

    async fn acquire_key(&self, key: String, context: &GitContext) -> GitResult<GitLockGuard> {
        context.check_cancelled()?;
        let lock = self.lock_for(&key);
        let guard = tokio::select! {
            guard = lock.lock_owned() => guard,
            _ = context.cancelled() => return Err(GitError::cancelled()),
        };
        // A cancellation may have raced with the lock becoming free.
        context.check_cancelled()?;
        Ok(GitLockGuard { _guard: guard })
    }

    fn lock_for(&self, key: &str) -> Arc<AsyncMutex<()>> {
        let mut entries = self.entries.lock().expect("Git lock registry");
        if let Some(lock) = entries.get(key).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(AsyncMutex::new(()));
        // A weak entry lets the map shrink when the last waiter leaves.
        entries.insert(key.to_owned(), Arc::downgrade(&lock));
        lock
    }
}

/// Canonical checkout key. Windows paths are lowercased because the file system
/// is case-insensitive.
pub(crate) async fn checkout_key(checkout: &Path) -> GitResult<String> {
    canonical_key(checkout)
        .await
        .map(|value| format!("checkout:{value}"))
}

/// Canonical key of the common Git directory of `repo`.
pub(crate) async fn shared_key(repo: &Path, context: &GitContext) -> GitResult<String> {
    let output = run_git(repo, &["rev-parse", "--git-common-dir"], None, context).await?;
    let reported = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if reported.is_empty() {
        return Err(GitError::Io {
            message: "Git did not report its common directory".into(),
        });
    }
    let common = resolve_relative(repo, &reported);
    canonical_key(&common)
        .await
        .map(|value| format!("shared:{value}"))
}

/// Key of a clone destination before its Git directory exists.
pub(crate) async fn clone_key(destination: &Path) -> GitResult<String> {
    let parent = destination.parent().ok_or_else(|| {
        GitError::invalid_input(format!(
            "Clone destination has no parent: {}",
            destination.display()
        ))
    })?;
    checkout_key(parent).await
}

fn resolve_relative(repo: &Path, reported: &str) -> PathBuf {
    let path = PathBuf::from(reported);
    if path.is_absolute() {
        path
    } else {
        repo.join(path)
    }
}

async fn canonical_key(path: &Path) -> GitResult<String> {
    let resolved = tokio::fs::canonicalize(path)
        .await
        .or_else(|_| std::path::absolute(path))
        .map_err(|error| GitError::Io {
            message: format!("{}: {error}", path.display()),
        })?;
    Ok(normalize_key(&resolved))
}

#[cfg(windows)]
fn normalize_key(path: &Path) -> String {
    let mut text = path.to_string_lossy().into_owned();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        text = format!(r"\\{rest}");
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        text = rest.to_owned();
    }
    text.to_lowercase()
}

#[cfg(not(windows))]
fn normalize_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tempfile::TempDir;

    fn context() -> GitContext {
        GitContext::new().with_timeout(Duration::from_secs(30))
    }

    async fn git(directory: &Path, args: &[&str]) -> String {
        let output = run_git(directory, args, None, &context())
            .await
            .unwrap_or_else(|error| panic!("git {args:?}: {error}"));
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    async fn init_repo(directory: &Path) {
        git(directory, &["init", "-q"]).await;
        git(directory, &["config", "user.email", "test@example.com"]).await;
        git(directory, &["config", "user.name", "Plangent Test"]).await;
        std::fs::write(directory.join("file.txt"), "content\n").expect("file");
        git(directory, &["add", "file.txt"]).await;
        git(directory, &["commit", "-q", "-m", "initial"]).await;
    }

    #[tokio::test]
    async fn writes_of_one_checkout_run_sequentially() {
        let directory = TempDir::new().expect("temp directory");
        init_repo(directory.path()).await;
        let manager = LockManager::new();
        let first = manager
            .acquire_checkout(directory.path(), &context())
            .await
            .expect("first lock");

        let waiter = {
            let manager = manager.clone();
            let path = directory.path().to_path_buf();
            tokio::spawn(async move { manager.acquire_checkout(&path, &context()).await })
        };
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(!waiter.is_finished(), "second write must wait");

        drop(first);
        let second = tokio::time::timeout(Duration::from_secs(5), waiter)
            .await
            .expect("second write released")
            .expect("join")
            .expect("second lock");
        drop(second);
    }

    #[tokio::test]
    async fn cancellation_while_queued_does_not_wait_for_the_lock() {
        let directory = TempDir::new().expect("temp directory");
        init_repo(directory.path()).await;
        let manager = LockManager::new();
        let first = manager
            .acquire_checkout(directory.path(), &context())
            .await
            .expect("first lock");

        let waiter_context = context();
        let waiter = {
            let manager = manager.clone();
            let path = directory.path().to_path_buf();
            let context = waiter_context.clone();
            tokio::spawn(async move { manager.acquire_checkout(&path, &context).await })
        };
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(!waiter.is_finished(), "second write must wait");

        waiter_context.cancel();
        let result = tokio::time::timeout(Duration::from_secs(5), waiter)
            .await
            .expect("cancelled waiter returns")
            .expect("join");
        assert!(
            matches!(result, Err(GitError::Cancelled { .. })),
            "{result:?}"
        );
        drop(first);
    }

    #[tokio::test]
    async fn independent_repositories_do_not_block_each_other() {
        let first = TempDir::new().expect("first directory");
        let second = TempDir::new().expect("second directory");
        init_repo(first.path()).await;
        init_repo(second.path()).await;
        let manager = LockManager::new();

        let first_lock = manager
            .acquire_checkout(first.path(), &context())
            .await
            .expect("first lock");
        let second_lock = tokio::time::timeout(
            Duration::from_secs(5),
            manager.acquire_checkout(second.path(), &context()),
        )
        .await
        .expect("independent repository is not blocked")
        .expect("second lock");
        drop(second_lock);
        drop(first_lock);
    }

    #[tokio::test]
    async fn linked_worktrees_share_the_network_key() {
        let directory = TempDir::new().expect("temp directory");
        init_repo(directory.path()).await;
        let linked = directory.path().join("linked");
        git(
            directory.path(),
            &[
                "worktree",
                "add",
                "-q",
                linked.to_str().expect("UTF-8 worktree path"),
                "-b",
                "linked",
            ],
        )
        .await;

        let root_shared = shared_key(directory.path(), &context())
            .await
            .expect("root common directory");
        let linked_shared = shared_key(&linked, &context())
            .await
            .expect("linked common directory");
        assert_eq!(root_shared, linked_shared);

        let root_checkout = checkout_key(directory.path()).await.expect("root key");
        let linked_checkout = checkout_key(&linked).await.expect("linked key");
        assert_ne!(root_checkout, linked_checkout);
    }

    #[tokio::test]
    async fn clone_uses_the_parent_checkout_key() {
        let directory = TempDir::new().expect("temp directory");
        init_repo(directory.path()).await;
        let destination = directory.path().join("cloned");
        assert_eq!(
            clone_key(&destination).await.expect("clone key"),
            checkout_key(directory.path()).await.expect("parent key")
        );
    }

    #[tokio::test]
    async fn compound_lock_takes_the_checkout_before_the_common_directory() {
        let directory = TempDir::new().expect("temp directory");
        init_repo(directory.path()).await;
        let manager = LockManager::new();
        let guards = manager
            .acquire_compound(directory.path(), &context())
            .await
            .expect("compound lock");
        assert_eq!(guards.len(), 2);
        drop(guards);
    }
}
