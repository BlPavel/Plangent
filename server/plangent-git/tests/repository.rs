//! Repository reads and the local exclude file on temporary repositories.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use plangent_git::contract::{
    ChangeKind, DiffQuery, DiffRange, ExcludeUpdate, FileQuery, GitContext, GitError, GitRef,
    HistoryQuery, RefPair, RefQuery, RepoPath, Revision, RevisionFile, SearchQuery,
};
use plangent_git::{Git, Repository, RepositoryHandle};
use tempfile::TempDir;

struct TestRepo {
    directory: TempDir,
}

impl TestRepo {
    fn init() -> Self {
        let directory = TempDir::new().expect("temp directory");
        let repo = Self { directory };
        repo.git(&["init", "-q"]);
        repo.git(&["config", "core.autocrlf", "false"]);
        repo.git(&["config", "user.name", "Plangent Test"]);
        repo.git(&["config", "user.email", "test@example.com"]);
        repo
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn git(&self, args: &[&str]) -> String {
        git_at(self.root(), args)
    }

    fn write(&self, relative: &str, bytes: &[u8]) {
        let full = self.root().join(relative);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("parent directory");
        }
        std::fs::write(full, bytes).expect("write file");
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn rev(&self, reference: &str) -> String {
        self.git(&["rev-parse", reference])
    }

    fn path(&self) -> RepoPath {
        RepoPath::from_verified(self.root())
    }
}

fn git_at(root: &Path, args: &[&str]) -> String {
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

fn context() -> GitContext {
    GitContext::new().with_timeout(Duration::from_secs(120))
}

fn handle() -> RepositoryHandle {
    Git::default().repository(context())
}

fn canon(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).expect("canonical path")
}

fn revision(value: &str) -> Revision {
    Revision::new(value).expect("valid revision")
}

#[tokio::test]
async fn discover_reports_repository_roots_and_rejects_nested_folders() {
    let repo = TestRepo::init();
    repo.write("file.txt", b"content\n");
    repo.commit("initial");

    let reader = handle();
    let info = reader
        .discover(repo.root())
        .await
        .expect("discover")
        .expect("repository");
    assert_eq!(canon(&info.root), canon(repo.root()));
    assert_eq!(canon(&info.git_dir), canon(&repo.root().join(".git")));
    assert_eq!(canon(&info.common_dir), canon(&repo.root().join(".git")));

    let nested = repo.root().join("nested");
    std::fs::create_dir_all(&nested).expect("nested folder");
    assert!(reader.discover(&nested).await.expect("nested").is_none());

    let outside = TempDir::new().expect("outside");
    assert!(reader
        .discover(outside.path())
        .await
        .expect("outside")
        .is_none());

    let linked_parent = TempDir::new().expect("linked parent");
    let linked = linked_parent.path().join("work");
    repo.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "linked",
        linked.to_str().expect("UTF-8 path"),
    ]);
    let linked_info = reader
        .discover(&linked)
        .await
        .expect("linked discover")
        .expect("linked repository");
    assert_eq!(canon(&linked_info.root), canon(&linked));
    assert_eq!(
        canon(&linked_info.common_dir),
        canon(&repo.root().join(".git"))
    );
    assert_ne!(canon(&linked_info.git_dir), canon(&linked_info.common_dir));
}

#[tokio::test]
async fn status_reads_head_changes_unborn_and_detached_state() {
    let repo = TestRepo::init();
    repo.write("tracked.txt", b"one\n");
    repo.commit("initial");
    let branch = repo.git(&["symbolic-ref", "--short", "HEAD"]);
    let head = repo.rev("HEAD");
    let reader = handle();

    let status = reader.status(&repo.path()).await.expect("status");
    assert_eq!(
        status.head.as_ref().map(|id| id.as_str()),
        Some(head.as_str())
    );
    assert_eq!(status.branch.as_deref(), Some(branch.as_str()));
    assert!(!status.detached);
    assert!(!status.unborn);
    assert!(status.upstream.is_none());
    assert!(status.changes.is_empty());
    assert!(status.detached_branches.contains(&branch));

    repo.write("tracked.txt", b"two\n");
    repo.write("новый файл.txt", b"new\n");
    let status = reader.status(&repo.path()).await.expect("changes");
    let modified = status
        .changes
        .iter()
        .find(|entry| entry.path.as_path() == Path::new("tracked.txt"))
        .expect("modified file");
    assert_eq!(modified.status, ChangeKind::Modified);
    assert_eq!(
        (modified.index_status, modified.worktree_status),
        ('.', 'M')
    );
    let untracked = status
        .changes
        .iter()
        .find(|entry| entry.path.as_path() == Path::new("новый файл.txt"))
        .expect("untracked file");
    assert_eq!(untracked.status, ChangeKind::Untracked);
    assert_eq!(
        (untracked.index_status, untracked.worktree_status),
        ('?', '?')
    );

    let fresh = TestRepo::init();
    let unborn = reader.status(&fresh.path()).await.expect("unborn status");
    assert!(unborn.head.is_none());
    assert!(unborn.unborn);
    assert!(!unborn.detached);
    assert!(unborn.branch.is_some());

    repo.git(&["checkout", "--detach", "HEAD"]);
    let detached = reader.status(&repo.path()).await.expect("detached status");
    assert!(detached.detached);
    assert!(!detached.unborn);
    assert!(detached.branch.is_none());
    assert!(detached.head.is_some());
}

#[tokio::test]
async fn status_parses_partial_index_renames_and_deletions() {
    let repo = TestRepo::init();
    repo.write("partial.txt", b"base\n");
    repo.write("rename.txt", b"rename content\n");
    repo.write("deleted.txt", b"delete\n");
    repo.commit("initial");

    repo.write("partial.txt", b"staged\n");
    repo.git(&["add", "partial.txt"]);
    repo.write("partial.txt", b"working\n");
    repo.git(&["mv", "rename.txt", "renamed file.txt"]);
    std::fs::remove_file(repo.root().join("deleted.txt")).expect("delete");
    repo.write("untracked.txt", b"new\n");

    let reader = handle();
    let status = reader.status(&repo.path()).await.expect("status");
    let partial = status
        .changes
        .iter()
        .find(|entry| entry.path.as_path() == Path::new("partial.txt"))
        .expect("partial");
    assert_eq!((partial.index_status, partial.worktree_status), ('M', 'M'));

    let renamed = status
        .changes
        .iter()
        .find(|entry| entry.path.as_path() == Path::new("renamed file.txt"))
        .expect("rename");
    assert_eq!(renamed.status, ChangeKind::Renamed);
    assert_eq!(renamed.original_path, Some(PathBuf::from("rename.txt")));
    assert_eq!(renamed.index_status, 'R');

    let deleted = status
        .changes
        .iter()
        .find(|entry| entry.path.as_path() == Path::new("deleted.txt"))
        .expect("delete");
    assert_eq!(deleted.status, ChangeKind::Deleted);

    let changes = reader.changes(&repo.path()).await.expect("changes only");
    assert_eq!(changes, status.changes);
}

#[tokio::test]
async fn status_reports_upstream_and_ahead_behind() {
    let repo = TestRepo::init();
    repo.write("a.txt", b"one\n");
    repo.commit("one");
    let bare = TempDir::new().expect("bare");
    git_at(bare.path(), &["init", "--bare", "-q"]);
    repo.git(&[
        "remote",
        "add",
        "origin",
        bare.path().to_str().expect("UTF-8 path"),
    ]);
    repo.git(&["push", "-q", "-u", "origin", "HEAD"]);
    let branch = repo.git(&["symbolic-ref", "--short", "HEAD"]);
    let reader = handle();

    let status = reader.status(&repo.path()).await.expect("status");
    let upstream = status.upstream.expect("upstream");
    assert_eq!(upstream.reference, format!("origin/{branch}"));
    assert_eq!((upstream.ahead, upstream.behind), (0, 0));

    repo.write("a.txt", b"two\n");
    repo.commit("two");
    let status = reader.status(&repo.path()).await.expect("ahead");
    let upstream = status.upstream.expect("upstream");
    assert_eq!((upstream.ahead, upstream.behind), (1, 0));
}

#[tokio::test]
async fn summary_reads_head_tracking_and_message_including_special_states() {
    let repo = TestRepo::init();
    repo.write("a.txt", b"one\n");
    repo.commit("initial");
    let branch = repo.git(&["symbolic-ref", "--short", "HEAD"]);
    let head = repo.rev("HEAD");
    let reader = handle();

    let summary = reader.summary(&repo.path()).await.expect("summary");
    assert_eq!(
        summary.head.as_ref().map(|id| id.as_str()),
        Some(head.as_str())
    );
    assert_eq!(summary.branch.as_deref(), Some(branch.as_str()));
    assert!(!summary.detached);
    assert!(!summary.unborn);
    assert!(summary.upstream.is_none());
    assert!(summary.detached_branches.contains(&branch));
    assert_eq!(summary.message.as_deref(), Some("initial"));

    let bare = TempDir::new().expect("bare");
    git_at(bare.path(), &["init", "--bare", "-q"]);
    repo.git(&[
        "remote",
        "add",
        "origin",
        bare.path().to_str().expect("UTF-8 path"),
    ]);
    repo.git(&["push", "-q", "-u", "origin", "HEAD"]);
    repo.write("a.txt", b"two\n");
    repo.commit("two");
    let summary = reader.summary(&repo.path()).await.expect("ahead");
    let upstream = summary.upstream.expect("upstream");
    assert_eq!(upstream.reference, format!("origin/{branch}"));
    assert_eq!((upstream.ahead, upstream.behind), (1, 0));
    assert_eq!(summary.message.as_deref(), Some("two"));

    repo.git(&["checkout", "--detach", "HEAD"]);
    let detached = reader.summary(&repo.path()).await.expect("detached");
    assert!(detached.detached);
    assert!(!detached.unborn);
    assert!(detached.branch.is_none());
    assert!(detached.head.is_some());
    assert_eq!(detached.message.as_deref(), Some("two"));

    let fresh = TestRepo::init();
    let unborn = reader.summary(&fresh.path()).await.expect("unborn");
    assert!(unborn.unborn);
    assert!(!unborn.detached);
    assert!(unborn.head.is_none());
    assert!(unborn.branch.is_some());
    assert!(unborn.message.is_none());
}

#[tokio::test]
async fn refs_merge_base_ancestor_and_history_use_typed_revisions() {
    let repo = TestRepo::init();
    repo.write("a.txt", b"one\n");
    repo.commit("one");
    let base = repo.rev("HEAD");
    repo.write("b.txt", b"two\n");
    repo.commit("two");
    let head = repo.rev("HEAD");
    repo.git(&["tag", "v1"]);
    repo.git(&["branch", "feature"]);
    repo.git(&["update-ref", "refs/remotes/origin/main", &head]);
    repo.git(&["update-ref", "refs/remotes/origin/HEAD", &head]);
    let reader = handle();

    let locals = reader
        .refs(&repo.path(), RefQuery::LocalBranches)
        .await
        .expect("local refs");
    let names: Vec<&str> = locals.iter().map(|info| info.name.as_str()).collect();
    assert!(names.contains(&"feature"), "{names:?}");
    assert!(locals
        .iter()
        .all(|info| info.kind == plangent_git::RefKind::LocalBranch));

    let remotes = reader
        .refs(&repo.path(), RefQuery::RemoteBranches { remote: None })
        .await
        .expect("remote refs");
    assert_eq!(remotes.len(), 1, "the symbolic origin/HEAD is skipped");
    assert_eq!(remotes[0].name, "origin/main");
    assert_eq!(remotes[0].commit.as_str(), head);

    let tags = reader
        .refs(&repo.path(), RefQuery::Tags)
        .await
        .expect("tags");
    assert_eq!(tags.len(), 1);
    assert_eq!(tags[0].name, "v1");

    let all = reader.refs(&repo.path(), RefQuery::All).await.expect("all");
    assert_eq!(
        all.iter()
            .filter(|info| info.kind == plangent_git::RefKind::RemoteBranch)
            .count(),
        1
    );

    assert_eq!(
        reader
            .resolve_ref(&repo.path(), &GitRef::new("feature").expect("ref"))
            .await
            .expect("resolve")
            .as_str(),
        head
    );
    let missing = reader
        .resolve_ref(&repo.path(), &GitRef::new("no-such-branch").expect("ref"))
        .await;
    assert!(
        matches!(missing, Err(GitError::Failed { .. })),
        "{missing:?}"
    );

    let range = RefPair::new(revision(&base), revision(&head));
    assert_eq!(
        reader
            .merge_base(&repo.path(), range.clone())
            .await
            .expect("merge base")
            .map(|id| id.as_str().to_owned()),
        Some(base.clone())
    );
    assert!(reader
        .is_ancestor(&repo.path(), range.clone())
        .await
        .expect("ancestor"));
    assert!(!reader
        .is_ancestor(&repo.path(), RefPair::new(revision(&head), revision(&base)))
        .await
        .expect("not ancestor"));

    let history = reader
        .history(
            &repo.path(),
            HistoryQuery::range(revision(&base), revision(&head)),
        )
        .await
        .expect("history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id.as_str(), head);
    assert_eq!(history[0].subject, "two");
    assert_eq!(history[0].author_name, "Plangent Test");
    assert_eq!(history[0].author_email, "test@example.com");
    assert_eq!(
        reader
            .history_count(&repo.path(), range)
            .await
            .expect("count"),
        1
    );

    repo.git(&["checkout", "--orphan", "unrelated", "-q"]);
    repo.git(&["rm", "-rf", "."]);
    repo.write("u.txt", b"u\n");
    repo.commit("unrelated");
    let unrelated = repo.rev("HEAD");
    assert!(reader
        .merge_base(
            &repo.path(),
            RefPair::new(revision(&base), revision(&unrelated))
        )
        .await
        .expect("unrelated merge base")
        .is_none());
}

#[tokio::test]
async fn diff_reads_worktree_index_ranges_and_unborn_head() {
    let repo = TestRepo::init();
    repo.write("text.txt", b"one\ntwo\n");
    repo.write("crlf.txt", b"one\ntwo\n");
    repo.write("partial.txt", b"base\n");
    repo.commit("initial");
    let reader = handle();

    repo.write("text.txt", b"one\nchanged\n");
    let diff = reader
        .diff(
            &repo.path(),
            DiffQuery::worktree(vec![PathBuf::from("text.txt")]),
        )
        .await
        .expect("worktree diff");
    let text = diff.text.expect("diff text");
    assert!(text.contains("diff --git"), "{text}");
    assert!(text.contains("+changed"), "{text}");
    assert!(diff.files.is_empty());

    repo.write("crlf.txt", b"one\r\ntwo\r\n");
    let mut crlf = DiffQuery::worktree(vec![PathBuf::from("crlf.txt")]);
    assert!(!reader
        .diff(&repo.path(), crlf.clone())
        .await
        .expect("crlf diff")
        .text
        .expect("text")
        .is_empty());
    crlf.ignore_whitespace = true;
    assert_eq!(
        reader
            .diff(&repo.path(), crlf)
            .await
            .expect("ignored whitespace")
            .text
            .expect("text"),
        ""
    );

    repo.write("partial.txt", b"staged\n");
    repo.git(&["add", "partial.txt"]);
    repo.write("partial.txt", b"working\n");
    let mut staged = DiffQuery::staged();
    staged.paths = vec![PathBuf::from("partial.txt")];
    let staged_text = reader
        .diff(&repo.path(), staged)
        .await
        .expect("staged diff")
        .text
        .expect("staged text");
    assert!(staged_text.contains("+staged"), "{staged_text}");
    assert!(!staged_text.contains("+working"), "{staged_text}");
    let worktree_text = reader
        .diff(
            &repo.path(),
            DiffQuery::worktree(vec![PathBuf::from("partial.txt")]),
        )
        .await
        .expect("worktree diff")
        .text
        .expect("worktree text");
    assert!(worktree_text.contains("+working"), "{worktree_text}");
    assert!(!worktree_text.contains("+staged"), "{worktree_text}");

    let base = repo.rev("HEAD");
    repo.write("feature.txt", b"feature\n");
    repo.commit("feature");
    let end = repo.rev("HEAD");
    let mut range = DiffQuery::between(revision(&base), revision(&end));
    range.include_text = true;
    range.include_objects = true;
    let diff = reader.diff(&repo.path(), range).await.expect("range diff");
    assert!(diff.text.expect("text").contains("+feature"));
    let file = diff
        .files
        .iter()
        .find(|file| file.path.as_path() == Path::new("feature.txt"))
        .expect("feature file");
    assert_eq!(file.status, ChangeKind::Added);
    assert_eq!((file.added, file.deleted), (1, 0));
    assert!(file.old_object.is_some());
    assert!(file.new_object.is_some());

    repo.git(&["mv", "text.txt", "renamed.txt"]);
    let mut rename = DiffQuery::worktree(Vec::new());
    rename.include_text = false;
    rename.include_stats = true;
    let diff = reader
        .diff(&repo.path(), rename)
        .await
        .expect("rename diff");
    let file = diff
        .files
        .iter()
        .find(|file| file.path.as_path() == Path::new("renamed.txt"))
        .expect("renamed file");
    assert_eq!(file.status, ChangeKind::Renamed);
    assert_eq!(file.original_path, Some(PathBuf::from("text.txt")));

    repo.write("binary.dat", &[0, 1, 2, 3, 0]);
    repo.git(&["add", "binary.dat"]);
    let mut binary = DiffQuery::staged();
    binary.include_text = false;
    binary.include_stats = true;
    let diff = reader
        .diff(&repo.path(), binary)
        .await
        .expect("binary diff");
    let file = diff
        .files
        .iter()
        .find(|file| file.path.as_path() == Path::new("binary.dat"))
        .expect("binary file");
    assert!(file.binary);
    assert_eq!((file.added, file.deleted), (0, 0));

    let fresh = TestRepo::init();
    fresh.write("first.txt", b"first");
    let diff = reader
        .diff(
            &fresh.path(),
            DiffQuery::worktree(vec![PathBuf::from("first.txt")]),
        )
        .await
        .expect("unborn diff");
    let text = diff.text.expect("unborn text");
    assert!(text.contains("+first"), "{text}");
}

#[tokio::test]
async fn read_file_returns_bytes_and_rejects_unsafe_paths() {
    let repo = TestRepo::init();
    let content = b"one\r\ntwo\r\n";
    repo.write("текст файл.txt", content);
    repo.write("with space #1.txt", b"space\n");
    repo.commit("initial");
    let head = repo.rev("HEAD");
    let reader = handle();
    let repo_path = repo.path();

    for (name, expected) in [
        ("текст файл.txt", content.as_slice()),
        ("with space #1.txt", b"space\n".as_slice()),
    ] {
        let bytes = reader
            .read_file(
                &repo_path,
                RevisionFile {
                    revision: revision(&head),
                    path: PathBuf::from(name),
                },
            )
            .await
            .expect("read file");
        assert_eq!(bytes, expected);
    }

    for unsafe_path in [".git/config", "../outside.txt"] {
        let error = reader
            .read_file(
                &repo_path,
                RevisionFile {
                    revision: revision(&head),
                    path: PathBuf::from(unsafe_path),
                },
            )
            .await
            .expect_err("unsafe path");
        assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
    }
    let absolute = repo.root().join("tracked.txt");
    let error = reader
        .read_file(
            &repo_path,
            RevisionFile {
                revision: revision(&head),
                path: absolute,
            },
        )
        .await
        .expect_err("absolute path");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
}

#[tokio::test]
async fn snapshot_keeps_the_real_index_and_sees_tracked_and_new_files() {
    let repo = TestRepo::init();
    repo.write(".gitignore", b"ignored/\n");
    repo.write("tracked.txt", b"original\n");
    repo.commit("initial");
    let head = repo.rev("HEAD");

    repo.write(".gitignore", b"ignored/\ntracked.txt\n");
    repo.write("tracked.txt", b"tracked but ignored\n");
    repo.write("новый файл.txt", b"added\r\n");
    repo.write("ignored/secret.txt", b"secret\n");
    let reader = handle();
    let repo_path = repo.path();

    let index_before = std::fs::read(repo.root().join(".git").join("index")).expect("index");
    let status_before = repo.git(&["status", "--porcelain=v2", "-z"]);
    let tree = reader.snapshot(&repo_path).await.expect("snapshot");
    assert_eq!(
        std::fs::read(repo.root().join(".git").join("index")).expect("index"),
        index_before
    );
    assert_eq!(repo.git(&["status", "--porcelain=v2", "-z"]), status_before);
    assert_eq!(repo.rev("HEAD"), head);

    let tracked = reader
        .read_file(
            &repo_path,
            RevisionFile {
                revision: revision(tree.as_str()),
                path: PathBuf::from("tracked.txt"),
            },
        )
        .await
        .expect("snapshot tracked");
    assert_eq!(tracked, b"tracked but ignored\n");
    let added = reader
        .read_file(
            &repo_path,
            RevisionFile {
                revision: revision(tree.as_str()),
                path: PathBuf::from("новый файл.txt"),
            },
        )
        .await
        .expect("snapshot new");
    assert_eq!(added, b"added\r\n");

    let mut unchanged = DiffQuery::worktree(vec![PathBuf::from("tracked.txt")]);
    unchanged.range = DiffRange::Worktree {
        base: Some(revision(tree.as_str())),
    };
    assert_eq!(
        reader
            .diff(&repo_path, unchanged.clone())
            .await
            .expect("snapshot diff")
            .text
            .expect("text"),
        ""
    );
    repo.write("tracked.txt", b"after snapshot\n");
    assert!(reader
        .diff(&repo_path, unchanged)
        .await
        .expect("changed diff")
        .text
        .expect("text")
        .contains("+after snapshot"));
}

#[tokio::test]
async fn list_files_includes_untracked_ignored_and_skips_git() {
    let repo = TestRepo::init();
    repo.write(".gitignore", b"ignored/\n");
    repo.write("tracked.txt", b"tracked\n");
    repo.commit("initial");
    repo.write("untracked.txt", b"untracked\n");
    repo.write("dir/nested.txt", b"nested\n");
    repo.write("ignored/secret.txt", b"secret\n");
    let reader = handle();

    let visible = reader
        .list_files(&repo.path(), FileQuery::default())
        .await
        .expect("list files");
    assert!(visible.contains(&PathBuf::from("tracked.txt")));
    assert!(visible.contains(&PathBuf::from("untracked.txt")));
    assert!(visible.contains(&PathBuf::from("dir/nested.txt")));
    assert!(!visible.contains(&PathBuf::from("ignored/secret.txt")));
    assert!(!visible.iter().any(|path| path.starts_with(".git")));

    let all = reader
        .list_files(
            &repo.path(),
            FileQuery {
                include_ignored: true,
            },
        )
        .await
        .expect("all files");
    assert!(all.contains(&PathBuf::from("ignored/secret.txt")));
    assert!(!all.iter().any(|path| path.starts_with(".git")));

    let plain = TempDir::new().expect("plain");
    std::fs::write(plain.path().join("plain.txt"), b"plain").expect("plain file");
    std::fs::create_dir_all(plain.path().join("node_modules")).expect("ignored dir");
    std::fs::write(plain.path().join("node_modules").join("x.js"), b"x").expect("x");
    let files = reader
        .list_files(&RepoPath::from_verified(plain.path()), FileQuery::default())
        .await
        .expect("folder without Git");
    assert_eq!(files, vec![PathBuf::from("plain.txt")]);
}

#[tokio::test]
async fn hook_support_files_reads_ignored_files_of_a_relative_hooks_folder() {
    let repo = TestRepo::init();
    repo.write(".hooks/pre-commit", b"#!/bin/sh\n");
    repo.write(".hooks/_/.gitignore", b"*\n");
    repo.write(".hooks/_/helper.sh", b"generated by the hook tool\n");
    repo.write("code.txt", b"code\n");
    repo.git(&["config", "core.hooksPath", ".hooks"]);
    repo.git(&[
        "add",
        "-f",
        ".hooks/pre-commit",
        ".hooks/_/.gitignore",
        "code.txt",
    ]);
    repo.git(&["commit", "-q", "-m", "fixture"]);
    let reader = handle();

    let files = reader
        .hook_support_files(&repo.path())
        .await
        .expect("hook support");
    assert!(
        files.contains(&PathBuf::from(".hooks/_/helper.sh")),
        "{files:?}"
    );
    assert!(!files.contains(&PathBuf::from(".hooks/pre-commit")));

    repo.git(&["config", "--unset", "core.hooksPath"]);
    assert!(reader
        .hook_support_files(&repo.path())
        .await
        .expect("unset")
        .is_empty());

    repo.git(&[
        "config",
        "core.hooksPath",
        repo.root().join(".hooks").to_str().expect("UTF-8 path"),
    ]);
    assert!(reader
        .hook_support_files(&repo.path())
        .await
        .expect("absolute")
        .is_empty());

    repo.git(&["config", "core.hooksPath", "../outside"]);
    assert!(reader
        .hook_support_files(&repo.path())
        .await
        .expect("outside")
        .is_empty());
}

#[tokio::test]
async fn recent_coauthors_uses_mailmap_trailers_and_deduplicates_email() {
    let repo = TestRepo::init();
    let reader = handle();
    assert!(reader
        .recent_coauthors(&repo.path())
        .await
        .expect("empty history")
        .is_empty());

    repo.write("a.txt", b"a\n");
    repo.git(&["add", "-A"]);
    repo.git(&[
        "-c",
        "user.name=Old Name",
        "-c",
        "user.email=old@example.com",
        "commit",
        "-q",
        "-m",
        "first",
    ]);
    repo.write(
        ".mailmap",
        b"New Name <new@example.com> <old@example.com>\n",
    );
    repo.write("b.txt", b"b\n");
    repo.git(&["add", "-A"]);
    repo.git(&[
        "-c",
        "user.name=Plangent Test",
        "-c",
        "user.email=test@example.com",
        "commit",
        "-q",
        "-m",
        "second\n\nCo-authored-by: Jane Doe <jane@example.com>\nCo-authored-by: Broken Person\nCo-authored-by: Jane Again <jane@example.com>",
    ]);

    let coauthors = reader
        .recent_coauthors(&repo.path())
        .await
        .expect("coauthors");
    assert!(coauthors.contains(&plangent_git::Coauthor {
        name: "New Name".into(),
        email: "new@example.com".into(),
    }));
    assert!(coauthors.contains(&plangent_git::Coauthor {
        name: "Plangent Test".into(),
        email: "test@example.com".into(),
    }));
    let jane = coauthors
        .iter()
        .filter(|author| author.email == "jane@example.com")
        .count();
    assert_eq!(jane, 1, "{coauthors:?}");
    assert!(coauthors
        .iter()
        .all(|author| !author.name.contains("Broken")));
}

#[tokio::test]
async fn recent_coauthors_reads_only_the_last_hundred_commits() {
    let repo = TestRepo::init();
    repo.write("a.txt", b"a\n");
    repo.git(&["add", "-A"]);
    repo.git(&[
        "-c",
        "user.name=First Author",
        "-c",
        "user.email=first@example.com",
        "commit",
        "-q",
        "-m",
        "first",
    ]);
    for index in 0..100 {
        repo.git(&[
            "-c",
            "user.name=Second Author",
            "-c",
            "user.email=second@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            &format!("second {index}"),
        ]);
    }
    let coauthors = handle()
        .recent_coauthors(&repo.path())
        .await
        .expect("coauthors");
    assert!(coauthors.contains(&plangent_git::Coauthor {
        name: "Second Author".into(),
        email: "second@example.com".into(),
    }));
    assert!(
        !coauthors
            .iter()
            .any(|author| author.email == "first@example.com"),
        "commits older than the last 100 are outside the window: {coauthors:?}"
    );
}

#[tokio::test]
async fn search_streams_matches_bounds_paths_and_reports_cancellation() {
    let repo = TestRepo::init();
    repo.write("a.txt", b"first needle\nsecond NEEdle\n");
    repo.write("b.txt", b"Needle here\n");
    repo.write("dir/c.txt", b"nothing\n");
    repo.commit("initial");
    let reader = handle();

    let mut stream = reader
        .search(&repo.path(), SearchQuery::new("needle"))
        .await
        .expect("search");
    let mut matches = Vec::new();
    while let Some(item) = stream.next().await {
        matches.push(item.expect("match"));
    }
    let paths: Vec<&Path> = matches.iter().map(|item| item.path.as_path()).collect();
    assert_eq!(
        paths,
        vec![Path::new("a.txt"), Path::new("a.txt"), Path::new("b.txt")]
    );
    assert_eq!(
        (matches[0].line, matches[0].text.as_str()),
        (1, "first needle")
    );
    assert_eq!(matches[1].text, "second NEEdle");

    let mut scoped_query = SearchQuery::new("needle");
    scoped_query.paths = vec![PathBuf::from("dir")];
    let mut scoped = reader
        .search(&repo.path(), scoped_query)
        .await
        .expect("scoped");
    assert!(scoped.next().await.is_none(), "no matches in the folder");

    let mut empty = reader
        .search(&repo.path(), SearchQuery::new("definitely-not-present"))
        .await
        .expect("empty search");
    assert!(empty.next().await.is_none());

    let mut regex_query = SearchQuery::new("needl.");
    regex_query.regex = true;
    regex_query.case_sensitive = true;
    let mut regex = reader
        .search(&repo.path(), regex_query)
        .await
        .expect("regex");
    assert_eq!(
        regex.next().await.expect("match").expect("ok").path,
        PathBuf::from("a.txt")
    );

    let cancelled_context = GitContext::new().with_timeout(Duration::from_secs(60));
    let cancelled = Git::default().repository(cancelled_context.clone());
    cancelled_context.cancel();
    let error = cancelled
        .search(&repo.path(), SearchQuery::new("needle"))
        .await
        .expect_err("cancelled before start");
    assert!(matches!(error, GitError::Cancelled { .. }), "{error:?}");

    let mut many = String::new();
    for index in 0..50_000 {
        many.push_str(&format!("line {index} needle\n"));
    }
    repo.write("many.txt", many.as_bytes());
    repo.commit("many");
    let running_context = GitContext::new().with_timeout(Duration::from_secs(60));
    let running = Git::default().repository(running_context.clone());
    let mut stream = running
        .search(&repo.path(), SearchQuery::new("needle"))
        .await
        .expect("streaming search");
    assert!(stream.next().await.expect("first").is_ok());
    running_context.cancel();
    let mut cancelled = false;
    for _ in 0..100_000 {
        match stream.next().await {
            Some(Err(GitError::Cancelled { .. })) => {
                cancelled = true;
                break;
            }
            Some(_) => continue,
            None => break,
        }
    }
    assert!(cancelled, "cancellation reaches the running search");
}

#[tokio::test]
async fn update_excludes_preserves_user_lines_from_linked_worktrees_and_parallel_blocks() {
    let repo = TestRepo::init();
    repo.write("file.txt", b"content\n");
    repo.commit("initial");
    let reader = handle();
    let exclude_path = repo.root().join(".git").join("info").join("exclude");
    std::fs::create_dir_all(exclude_path.parent().expect("info")).expect("info");
    std::fs::write(&exclude_path, "user-ignore\n").expect("user exclude");

    reader
        .update_excludes(&repo.path(), ExcludeUpdate::add(".plangent/"))
        .await
        .expect("add");
    let content = std::fs::read_to_string(&exclude_path).expect("exclude");
    assert!(content.contains("user-ignore"), "{content:?}");
    assert_eq!(content.matches(".plangent/").count(), 1, "{content:?}");
    reader
        .update_excludes(&repo.path(), ExcludeUpdate::add(".plangent/"))
        .await
        .expect("repeat");
    let content = std::fs::read_to_string(&exclude_path).expect("exclude");
    assert_eq!(content.matches(".plangent/").count(), 1, "{content:?}");

    let linked_parent = TempDir::new().expect("linked parent");
    let linked = linked_parent.path().join("work");
    repo.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "linked",
        linked.to_str().expect("UTF-8 path"),
    ]);
    reader
        .update_excludes(
            &RepoPath::from_verified(&linked),
            ExcludeUpdate::add("linked-only/"),
        )
        .await
        .expect("linked exclude");
    let content = std::fs::read_to_string(&exclude_path).expect("exclude");
    assert!(content.contains("linked-only/"), "{content:?}");
    assert!(
        linked.join(".git").is_file(),
        "a linked worktree has a .git file, and the exclude belongs to the common directory"
    );

    let first = reader.clone();
    let second = reader.clone();
    let first_root = repo.path();
    let second_root = repo.path();
    let (first_result, second_result) = tokio::join!(
        first.update_excludes(
            &first_root,
            ExcludeUpdate::replace_block("# >>> a", "# <<< a", vec!["a-ignore/".into()]),
        ),
        second.update_excludes(
            &second_root,
            ExcludeUpdate::replace_block("# >>> b", "# <<< b", vec!["b-ignore/".into()]),
        ),
    );
    first_result.expect("first block");
    second_result.expect("second block");
    let content = std::fs::read_to_string(&exclude_path).expect("exclude");
    assert!(content.contains("user-ignore"), "{content:?}");
    assert!(
        content.contains("# >>> a\na-ignore/\n# <<< a"),
        "{content:?}"
    );
    assert!(
        content.contains("# >>> b\nb-ignore/\n# <<< b"),
        "{content:?}"
    );

    reader
        .update_excludes(
            &repo.path(),
            ExcludeUpdate::remove_block("# >>> a", "# <<< a"),
        )
        .await
        .expect("remove block");
    let content = std::fs::read_to_string(&exclude_path).expect("exclude");
    assert!(!content.contains("a-ignore/"), "{content:?}");
    assert!(content.contains("b-ignore/"), "{content:?}");
    assert!(content.contains("user-ignore"), "{content:?}");

    let invalid = reader
        .update_excludes(&repo.path(), ExcludeUpdate::add("two\nlines"))
        .await;
    assert!(
        matches!(invalid, Err(GitError::InvalidInput { .. })),
        "{invalid:?}"
    );
}
