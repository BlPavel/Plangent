//! Worktree lifecycle on temporary repositories.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use plangent_git::contract::{
    CreateWorktree, GitContext, GitError, RemoveWorktree, RepoPath, Revision, WorktreeRemovalQuery,
    WorktreeSource,
};
use plangent_git::{Git, Worktrees};

fn git_in(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .output()
        .unwrap_or_else(|error| panic!("git {args:?}: {error}"));
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn git_fails_in(root: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map(|output| !output.status.success())
        .unwrap_or(true)
}

fn configure(root: &Path) {
    git_in(root, &["config", "core.autocrlf", "false"]);
    git_in(root, &["config", "user.name", "Plangent Test"]);
    git_in(root, &["config", "user.email", "test@example.com"]);
}

struct Repository {
    directory: tempfile::TempDir,
    root: PathBuf,
}

impl Repository {
    fn init() -> Self {
        let directory = tempfile::TempDir::new().expect("temp directory");
        let root = directory.path().join("repo");
        std::fs::create_dir_all(&root).expect("repository folder");
        git_in(&root, &["init", "-q", "-b", "main"]);
        configure(&root);
        std::fs::write(root.join("file.txt"), "initial\n").expect("tracked file");
        git_in(&root, &["add", "-A"]);
        git_in(&root, &["commit", "-q", "-m", "initial"]);
        Self { directory, root }
    }

    fn sibling(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn head(&self) -> String {
        git_in(&self.root, &["rev-parse", "HEAD"])
    }

    fn git(&self, args: &[&str]) -> String {
        git_in(&self.root, args)
    }

    fn git_fails(&self, args: &[&str]) -> bool {
        git_fails_in(&self.root, args)
    }

    fn repo(&self) -> RepoPath {
        RepoPath::from_verified(&self.root)
    }

    fn index_bytes(&self) -> Vec<u8> {
        std::fs::read(self.root.join(".git").join("index")).expect("index")
    }
}

fn context() -> GitContext {
    GitContext::new().with_timeout(Duration::from_secs(120))
}

#[tokio::test]
async fn creates_existing_new_tracking_and_detached_worktrees() {
    let repository = Repository::init();
    let git = Git::new(context());
    let worktrees = git.worktrees(context());
    let repo = repository.repo();
    let head = repository.head();

    repository.git(&["branch", "feature"]);
    let existing = worktrees
        .create(
            &repo,
            CreateWorktree::new(
                repository.sibling("existing"),
                WorktreeSource::existing("feature"),
            ),
        )
        .await
        .expect("existing branch worktree");
    assert_eq!(existing.branch.as_deref(), Some("feature"));
    assert_eq!(existing.reference.as_deref(), Some("refs/heads/feature"));
    assert_eq!(
        existing.head.as_ref().map(|value| value.as_str()),
        Some(head.as_str())
    );
    assert!(!existing.detached);
    assert!(!existing.missing);
    assert_eq!(
        std::fs::read_to_string(repository.sibling("existing").join("file.txt"))
            .expect("checked out file"),
        "initial\n"
    );

    let created = worktrees
        .create(
            &repo,
            CreateWorktree::new(
                repository.sibling("created"),
                WorktreeSource::new("task/one", "main"),
            ),
        )
        .await
        .expect("new branch worktree");
    assert_eq!(created.branch.as_deref(), Some("task/one"));
    assert_eq!(repository.git(&["rev-parse", "refs/heads/task/one"]), head);

    // A remote-tracking branch becomes a local tracking branch.
    repository.git(&[
        "remote",
        "add",
        "origin",
        "https://example.invalid/repo.git",
    ]);
    repository.git(&["update-ref", "refs/remotes/origin/remote-feature", &head]);
    let tracking = worktrees
        .create(
            &repo,
            CreateWorktree::new(
                repository.sibling("tracking"),
                WorktreeSource::tracking("origin/remote-feature"),
            ),
        )
        .await
        .expect("tracking worktree");
    assert_eq!(tracking.branch.as_deref(), Some("remote-feature"));
    assert_eq!(
        repository.git(&["rev-parse", "refs/heads/remote-feature"]),
        head
    );
    let checkout = repository.sibling("tracking");
    assert_eq!(
        git_in(&checkout, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
        "origin/remote-feature"
    );

    let revision = Revision::new(head.as_str()).expect("revision");
    let detached = worktrees
        .create(
            &repo,
            CreateWorktree::new(
                repository.sibling("detached"),
                WorktreeSource::detached(revision),
            ),
        )
        .await
        .expect("detached worktree");
    assert!(detached.detached);
    assert!(detached.branch.is_none());
    assert_eq!(
        detached.head.as_ref().map(|value| value.as_str()),
        Some(head.as_str())
    );

    let entries = worktrees.list(&repo).await.expect("worktree list");
    assert_eq!(entries.len(), 5);
    assert_eq!(entries[0].branch.as_deref(), Some("main"));
    assert!(!entries[0].missing);
}

#[tokio::test]
async fn new_worktree_resolves_local_and_origin_base_branches() {
    let repository = Repository::init();
    let git = Git::new(context());
    let worktrees = git.worktrees(context());
    let repo = repository.repo();
    let initial = repository.head();

    repository.git(&["switch", "-q", "-c", "feature"]);
    std::fs::write(repository.root.join("file.txt"), "local\n").expect("local change");
    repository.git(&["add", "file.txt"]);
    repository.git(&["commit", "-q", "-m", "local base"]);
    let local = repository.head();
    repository.git(&["update-ref", "refs/remotes/origin/feature", &initial]);

    worktrees
        .create(
            &repo,
            CreateWorktree::new(
                repository.sibling("from-local"),
                WorktreeSource::new("task/from-local", "feature"),
            ),
        )
        .await
        .expect("local base worktree");
    assert_eq!(
        repository.git(&["rev-parse", "refs/heads/task/from-local"]),
        local,
        "a plain branch name starts from the local branch"
    );

    worktrees
        .create(
            &repo,
            CreateWorktree::new(
                repository.sibling("from-origin"),
                WorktreeSource::new("task/from-origin", "origin/feature"),
            ),
        )
        .await
        .expect("origin base worktree");
    assert_eq!(
        repository.git(&["rev-parse", "refs/heads/task/from-origin"]),
        initial,
        "an explicit origin branch starts from the fetched remote branch"
    );

    repository.git(&["update-ref", "refs/remotes/origin/remote-only", &initial]);
    worktrees
        .create(
            &repo,
            CreateWorktree::new(
                repository.sibling("from-remote-only"),
                WorktreeSource::new("task/from-remote-only", "remote-only"),
            ),
        )
        .await
        .expect("remote-only fallback worktree");
    assert_eq!(
        repository.git(&["rev-parse", "refs/heads/task/from-remote-only"]),
        initial,
        "a missing local branch falls back to its origin branch"
    );
}

#[tokio::test]
async fn rejects_an_invalid_new_branch_without_side_effects() {
    let repository = Repository::init();
    let git = Git::new(context());
    let worktrees = git.worktrees(context());
    let repo = repository.repo();
    let head = repository.head();
    let destination = repository.sibling("invalid");

    let error = worktrees
        .create(
            &repo,
            CreateWorktree::new(&destination, WorktreeSource::new("bad name", "main")),
        )
        .await
        .expect_err("invalid branch name");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");

    assert!(!destination.exists(), "no folder may be created");
    let entries = worktrees.list(&repo).await.expect("worktree list");
    assert_eq!(entries.len(), 1, "no worktree may be registered");
    assert!(repository.git_fails(&["show-ref", "--verify", "--quiet", "refs/heads/bad name"]));
    assert_eq!(repository.head(), head);
}

#[tokio::test]
async fn refuses_a_branch_open_in_another_worktree() {
    let repository = Repository::init();
    let git = Git::new(context());
    let worktrees = git.worktrees(context());
    let repo = repository.repo();
    repository.git(&["branch", "feature"]);

    let first = repository.sibling("first");
    worktrees
        .create(
            &repo,
            CreateWorktree::new(&first, WorktreeSource::existing("feature")),
        )
        .await
        .expect("first worktree");

    let second = repository.sibling("second");
    let error = worktrees
        .create(
            &repo,
            CreateWorktree::new(&second, WorktreeSource::existing("feature")),
        )
        .await
        .expect_err("occupied branch");
    match error {
        GitError::BranchInUse { branch, path } => {
            assert_eq!(branch, "feature");
            assert_eq!(
                std::fs::canonicalize(path).expect("occupant path"),
                std::fs::canonicalize(&first).expect("first path")
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(!second.exists());

    // The main checkout holds `main`, so it is occupied too.
    let error = worktrees
        .create(
            &repo,
            CreateWorktree::new(
                repository.sibling("main-copy"),
                WorktreeSource::existing("main"),
            ),
        )
        .await
        .expect_err("main is checked out");
    assert!(matches!(error, GitError::BranchInUse { .. }), "{error:?}");
    assert_eq!(worktrees.list(&repo).await.expect("list").len(), 2);
}

#[tokio::test]
async fn concurrent_requests_for_one_new_branch_register_once() {
    let repository = Repository::init();
    let git = Git::new(context());
    let repo = repository.repo();
    let first_destination = repository.sibling("one");
    let second_destination = repository.sibling("two");

    let first = {
        let worktrees = git.worktrees(context());
        let repo = repo.clone();
        let destination = first_destination.clone();
        tokio::spawn(async move {
            worktrees
                .create(
                    &repo,
                    CreateWorktree::new(destination, WorktreeSource::new("task/one", "main")),
                )
                .await
        })
    };
    let second = {
        let worktrees = git.worktrees(context());
        let repo = repo.clone();
        let destination = second_destination.clone();
        tokio::spawn(async move {
            worktrees
                .create(
                    &repo,
                    CreateWorktree::new(destination, WorktreeSource::new("task/one", "main")),
                )
                .await
        })
    };
    let (first, second) = (first.await.expect("join"), second.await.expect("join"));
    let successes = [&first, &second]
        .iter()
        .filter(|result| result.is_ok())
        .count();
    assert_eq!(
        successes, 1,
        "exactly one request may win: {first:?} {second:?}"
    );
    let failure = if first.is_err() { first } else { second };
    assert!(
        matches!(failure, Err(GitError::InvalidInput { .. })),
        "{failure:?}"
    );

    let entries = git
        .worktrees(context())
        .list(&repo)
        .await
        .expect("worktree list");
    assert_eq!(entries.len(), 2, "main and one task worktree");
    assert_eq!(
        [first_destination, second_destination]
            .iter()
            .filter(|path| path.exists())
            .count(),
        1
    );
}

#[tokio::test]
async fn inspects_clean_and_dirty_worktrees() {
    let repository = Repository::init();
    let git = Git::new(context());
    let worktrees = git.worktrees(context());
    let repo = repository.repo();
    let destination = repository.sibling("task");

    worktrees
        .create(
            &repo,
            CreateWorktree::new(&destination, WorktreeSource::new("task/one", "main")),
        )
        .await
        .expect("worktree");

    let check = worktrees
        .inspect_removal(
            &repo,
            WorktreeRemovalQuery::new(&destination).with_fallback_base("main"),
        )
        .await
        .expect("clean check");
    assert!(check.registered);
    assert!(check.usable);
    assert!(check.files.is_empty(), "{:?}", check.files);
    assert!(check.commits.is_empty(), "{:?}", check.commits);

    std::fs::write(destination.join("file.txt"), "changed\n").expect("modified file");
    std::fs::write(destination.join("new.txt"), "new\n").expect("new file");
    let check = worktrees
        .inspect_removal(
            &repo,
            WorktreeRemovalQuery::new(&destination).with_fallback_base("main"),
        )
        .await
        .expect("dirty check");
    let mut files: Vec<String> = check
        .files
        .iter()
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .collect();
    files.sort();
    assert_eq!(files, vec!["file.txt".to_owned(), "new.txt".to_owned()]);
    assert!(check.commits.is_empty(), "{:?}", check.commits);

    git_in(&destination, &["add", "-A"]);
    git_in(&destination, &["commit", "-q", "-m", "task change"]);
    let commit = git_in(&destination, &["rev-parse", "HEAD"]);
    let check = worktrees
        .inspect_removal(
            &repo,
            WorktreeRemovalQuery::new(&destination).with_fallback_base("main"),
        )
        .await
        .expect("committed check");
    assert!(check.files.is_empty(), "{:?}", check.files);
    assert_eq!(
        check
            .commits
            .iter()
            .map(|value| value.as_str())
            .collect::<Vec<_>>(),
        vec![commit.as_str()]
    );

    // A commit reachable from a remote reference is published.
    repository.git(&["update-ref", "refs/remotes/origin/task-one", &commit]);
    let check = worktrees
        .inspect_removal(
            &repo,
            WorktreeRemovalQuery::new(&destination).with_fallback_base("main"),
        )
        .await
        .expect("published check");
    assert!(
        check.commits.is_empty(),
        "remote references are the baseline: {:?}",
        check.commits
    );

    let unknown = worktrees
        .inspect_removal(
            &repo,
            WorktreeRemovalQuery::new(repository.sibling("nowhere")).with_fallback_base("main"),
        )
        .await
        .expect("unknown path");
    assert!(!unknown.registered);
    assert!(!unknown.usable);
    assert!(unknown.worktree.is_none());
    assert!(unknown.files.is_empty());
    assert!(unknown.commits.is_empty());
}

#[tokio::test]
async fn removes_a_worktree_and_keeps_the_branch() {
    let repository = Repository::init();
    let git = Git::new(context());
    let worktrees = git.worktrees(context());
    let repo = repository.repo();
    let destination = repository.sibling("task");
    let head_before = repository.head();
    let index_before = repository.index_bytes();

    worktrees
        .create(
            &repo,
            CreateWorktree::new(&destination, WorktreeSource::new("task/one", "main")),
        )
        .await
        .expect("worktree");
    std::fs::write(destination.join("file.txt"), "task\n").expect("task file");
    git_in(&destination, &["add", "-A"]);
    git_in(&destination, &["commit", "-q", "-m", "task change"]);
    let commit = git_in(&destination, &["rev-parse", "HEAD"]);

    worktrees
        .remove(&repo, RemoveWorktree::new(&destination))
        .await
        .expect("remove");
    assert!(!destination.exists(), "Git deletes the folder");
    assert_eq!(
        repository.git(&["rev-parse", "refs/heads/task/one"]),
        commit,
        "the branch and its commit survive"
    );
    assert_eq!(repository.head(), head_before);
    assert_eq!(repository.index_bytes(), index_before);
    assert_eq!(repository.git(&["status", "--porcelain"]), "");
    let entries = worktrees.list(&repo).await.expect("worktree list");
    assert_eq!(entries.len(), 1);
}

#[tokio::test]
async fn refuses_removal_with_uncommitted_files_without_discard() {
    let repository = Repository::init();
    let git = Git::new(context());
    let worktrees = git.worktrees(context());
    let repo = repository.repo();
    let destination = repository.sibling("task");

    worktrees
        .create(
            &repo,
            CreateWorktree::new(&destination, WorktreeSource::new("task/one", "main")),
        )
        .await
        .expect("worktree");
    std::fs::write(destination.join("file.txt"), "changed\n").expect("modified file");
    std::fs::write(destination.join("new.txt"), "new\n").expect("new file");

    let error = worktrees
        .remove(&repo, RemoveWorktree::new(&destination))
        .await
        .expect_err("dirty worktree");
    match error {
        GitError::DirtyWorktree { files } => {
            let mut files: Vec<String> = files
                .iter()
                .map(|path| path.to_string_lossy().replace('\\', "/"))
                .collect();
            files.sort();
            assert_eq!(files, vec!["file.txt".to_owned(), "new.txt".to_owned()]);
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(
        destination.exists(),
        "nothing is deleted without discarding"
    );
    assert_eq!(worktrees.list(&repo).await.expect("list").len(), 2);

    worktrees
        .remove(&repo, RemoveWorktree::new(&destination).discard_changes())
        .await
        .expect("discard removes the worktree");
    assert!(!destination.exists());
    assert_eq!(
        repository.git(&["rev-parse", "refs/heads/task/one"]),
        repository.head()
    );
}

#[tokio::test]
async fn retries_after_a_partially_removed_worktree() {
    let repository = Repository::init();
    let git = Git::new(context());
    let worktrees = git.worktrees(context());
    let repo = repository.repo();
    // Inside the parent repository: a leftover folder that still has a broken
    // Git link must never be read as part of the enclosing repository.
    let destination = repository.root.join("tasks").join("one");
    let head_before = repository.head();
    let index_before = repository.index_bytes();

    worktrees
        .create(
            &repo,
            CreateWorktree::new(&destination, WorktreeSource::new("task/one", "main")),
        )
        .await
        .expect("worktree");

    // A failed removal drops Git's working tree record and leaves the folder,
    // or Git already forgot it and the folder remains.
    std::fs::remove_file(destination.join(".git")).expect("drop the Git link");
    std::fs::write(repository.root.join("file.txt"), "parent change\n").expect("parent change");

    let check = worktrees
        .inspect_removal(
            &repo,
            WorktreeRemovalQuery::new(&destination).with_fallback_base("main"),
        )
        .await
        .expect("partial check");
    assert!(check.registered, "Git still lists the folder");
    assert!(
        !check.usable,
        "a broken Git link makes the folder a leftover"
    );
    assert!(
        check.files.is_empty(),
        "the parent repository's changes must not be reported: {:?}",
        check.files
    );

    worktrees
        .remove(&repo, RemoveWorktree::new(&destination))
        .await
        .expect("unregister the partially removed worktree");
    assert!(
        worktrees.list(&repo).await.expect("list").len() == 1,
        "the registration is gone"
    );
    assert!(
        destination.exists(),
        "the leftover folder belongs to the application"
    );
    std::fs::remove_dir_all(&destination).expect("application removes leftovers");

    // The retry at the same folder reuses the branch removal kept.
    worktrees
        .create(
            &repo,
            CreateWorktree::new(&destination, WorktreeSource::existing("task/one")),
        )
        .await
        .expect("retry after partial removal");

    assert_eq!(repository.head(), head_before);
    assert_eq!(repository.index_bytes(), index_before);
    assert_eq!(
        repository.git(&["rev-parse", "refs/heads/task/one"]),
        head_before
    );
}

#[tokio::test]
async fn prunes_worktrees_whose_folders_are_gone() {
    let repository = Repository::init();
    let git = Git::new(context());
    let worktrees = git.worktrees(context());
    let repo = repository.repo();
    let destination = repository.sibling("task");

    worktrees
        .create(
            &repo,
            CreateWorktree::new(&destination, WorktreeSource::new("task/one", "main")),
        )
        .await
        .expect("worktree");
    std::fs::remove_dir_all(&destination).expect("folder disappears");

    let entries = worktrees.list(&repo).await.expect("list");
    assert_eq!(entries.len(), 2);
    assert!(entries[1].prunable, "Git marks the entry prunable");
    assert!(entries[1].missing);

    let check = worktrees
        .inspect_removal(&repo, WorktreeRemovalQuery::new(&destination))
        .await
        .expect("check");
    assert!(check.registered);
    assert!(!check.usable);
    assert!(check.files.is_empty());

    worktrees.prune(&repo).await.expect("prune");
    assert_eq!(worktrees.list(&repo).await.expect("list").len(), 1);
    worktrees
        .create(
            &repo,
            CreateWorktree::new(&destination, WorktreeSource::existing("task/one")),
        )
        .await
        .expect("create after prune");
}

#[tokio::test]
async fn refuses_to_remove_the_main_or_an_unknown_worktree() {
    let repository = Repository::init();
    let git = Git::new(context());
    let worktrees = git.worktrees(context());
    let repo = repository.repo();

    let error = worktrees
        .remove(&repo, RemoveWorktree::new(&repository.root))
        .await
        .expect_err("main worktree");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
    assert!(repository.root.exists());

    let error = worktrees
        .remove(&repo, RemoveWorktree::new(repository.sibling("unknown")))
        .await
        .expect_err("unknown worktree");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
}

#[tokio::test]
async fn refuses_a_destination_that_exists() {
    let repository = Repository::init();
    let git = Git::new(context());
    let worktrees = git.worktrees(context());
    let repo = repository.repo();
    let destination = repository.sibling("occupied");
    std::fs::create_dir_all(&destination).expect("existing folder");

    let error = worktrees
        .create(
            &repo,
            CreateWorktree::new(&destination, WorktreeSource::new("task/one", "main")),
        )
        .await
        .expect_err("existing folder");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
    assert!(repository.git_fails(&["show-ref", "--verify", "--quiet", "refs/heads/task/one"]));
}
