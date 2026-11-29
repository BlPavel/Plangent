//! Conflict state and resolution of merges, rebases, cherry-picks and reverts
//! on temporary repositories.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use plangent_git::contract::{
    ConflictFile, ConflictKind, ConflictSide, GitContext, GitError, IndexStage, Resolution,
};
use plangent_git::{Conflicts, Git};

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

fn git_fails(root: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map(|output| !output.status.success())
        .unwrap_or(true)
}

struct Repository {
    /// Kept alive for the test's lifetime.
    _directory: tempfile::TempDir,
    root: PathBuf,
}

impl Repository {
    /// A repository whose first commit holds `file.txt` with `base`.
    fn init() -> Self {
        let directory = tempfile::TempDir::new().expect("temp directory");
        let root = directory.path().join("repo");
        std::fs::create_dir_all(&root).expect("repository folder");
        git_at(&root, &["init", "-q", "-b", "main"]);
        git_at(&root, &["config", "core.autocrlf", "false"]);
        git_at(&root, &["config", "user.name", "Plangent Test"]);
        git_at(&root, &["config", "user.email", "test@example.com"]);
        let repository = Self {
            _directory: directory,
            root,
        };
        repository.commit_file("file.txt", "base\n", "base");
        repository
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn write(&self, name: &str, content: &str) {
        std::fs::write(self.path(name), content).expect("write file");
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).expect("read file")
    }

    fn git(&self, args: &[&str]) -> String {
        git_at(&self.root, args)
    }

    fn git_fails(&self, args: &[&str]) -> bool {
        git_fails(&self.root, args)
    }

    fn commit_file(&self, name: &str, content: &str, message: &str) {
        self.write(name, content);
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn switch(&self, branch: &str) {
        self.git(&["switch", "-q", branch]);
    }

    fn create_branch(&self, branch: &str) {
        self.git(&["switch", "-q", "-c", branch]);
    }

    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    fn status(&self) -> String {
        self.git(&["status", "--porcelain"])
    }
}

fn context() -> GitContext {
    GitContext::new().with_timeout(Duration::from_secs(120))
}

fn conflicted_file(path: &str, code: &str) -> ConflictFile {
    ConflictFile {
        path: PathBuf::from(path),
        code: code.to_owned(),
    }
}

#[tokio::test]
async fn merge_state_exposes_the_source_commit_paths_and_stages() {
    let repository = Repository::init();
    repository.create_branch("feature");
    repository.commit_file("file.txt", "feature\n", "feature work\n\nFeature body");
    let feature = repository.head();
    repository.switch("main");
    repository.commit_file("file.txt", "main\n", "main work");
    assert!(repository.git_fails(&["merge", "feature"]));

    let git = Git::default();
    let conflicts = git.conflicts(context());
    let repo = plangent_git::RepoPath::from_verified(&repository.root);

    let state = conflicts
        .state(&repo)
        .await
        .expect("state")
        .expect("unfinished merge");
    assert_eq!(state.kind, ConflictKind::Merge);
    assert_eq!(state.branch.as_deref(), Some("main"));
    assert_eq!(state.onto, None);
    assert_eq!(state.step, None);
    assert_eq!(state.files, vec![conflicted_file("file.txt", "UU")]);
    let commit = state.commit.expect("merged commit");
    assert_eq!(commit.id.as_str(), feature);
    assert_eq!(commit.subject, "feature work");
    assert_eq!(commit.name.as_deref(), Some("feature"));
    assert_eq!(
        state.message.as_deref(),
        Some("feature work\n\nFeature body")
    );

    let stages = conflicts
        .read_index_stages(&repo, Path::new("file.txt"))
        .await
        .expect("stages");
    assert_eq!(
        stages.ancestor,
        Some(IndexStage {
            content: b"base\n".to_vec(),
            mode: 0o100644,
        })
    );
    assert_eq!(
        stages.ours,
        Some(IndexStage {
            content: b"main\n".to_vec(),
            mode: 0o100644,
        })
    );
    assert_eq!(
        stages.theirs,
        Some(IndexStage {
            content: b"feature\n".to_vec(),
            mode: 0o100644,
        })
    );

    // A path outside the conflict cannot be resolved.
    let error = conflicts
        .update_resolution(
            &repo,
            Resolution::Worktree {
                path: PathBuf::from("other.txt"),
            },
        )
        .await
        .expect_err("not conflicted");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");

    // The developer's merged file is staged as the resolution.
    repository.write("file.txt", "main\nfeature\n");
    conflicts
        .update_resolution(
            &repo,
            Resolution::Worktree {
                path: PathBuf::from("file.txt"),
            },
        )
        .await
        .expect("resolution");
    let resolved = conflicts
        .state(&repo)
        .await
        .expect("state")
        .expect("merge is still unfinished");
    assert!(resolved.files.is_empty());
    assert!(!repository.status().contains("UU"));

    let outcome = conflicts.continue_operation(&repo).await.expect("continue");
    assert!(!outcome.conflict, "{:?}", outcome.output);
    assert_eq!(
        conflicts.state(&repo).await.expect("state after the merge"),
        None
    );
    assert_eq!(repository.read("file.txt"), "main\nfeature\n");
    // The merge commit has the merged branch as its second parent.
    let parents = repository.git(&["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert_eq!(parents.split_whitespace().count(), 3, "{parents}");
    assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "4");
}

#[tokio::test]
async fn a_stage_resolution_takes_a_missing_side_as_a_deletion() {
    let repository = Repository::init();
    repository.create_branch("remove");
    repository.git(&["rm", "-q", "file.txt"]);
    repository.git(&["commit", "-q", "-m", "remove file"]);
    repository.switch("main");
    repository.commit_file("file.txt", "main\n", "modify file");
    assert!(repository.git_fails(&["merge", "remove"]));

    let git = Git::default();
    let conflicts = git.conflicts(context());
    let repo = plangent_git::RepoPath::from_verified(&repository.root);

    let state = conflicts
        .state(&repo)
        .await
        .expect("state")
        .expect("unfinished merge");
    assert_eq!(state.files, vec![conflicted_file("file.txt", "UD")]);
    let stages = conflicts
        .read_index_stages(&repo, Path::new("file.txt"))
        .await
        .expect("stages");
    assert_eq!(
        stages.ancestor,
        Some(IndexStage {
            content: b"base\n".to_vec(),
            mode: 0o100644,
        })
    );
    assert_eq!(
        stages.ours,
        Some(IndexStage {
            content: b"main\n".to_vec(),
            mode: 0o100644,
        })
    );
    assert_eq!(stages.theirs, None);

    // Deleted by theirs: taking that side removes the file and its index entry.
    conflicts
        .update_resolution(
            &repo,
            Resolution::Stage {
                path: PathBuf::from("file.txt"),
                stage: ConflictSide::Theirs,
            },
        )
        .await
        .expect("resolution");
    assert!(!repository.path("file.txt").exists());
    assert_eq!(repository.git(&["ls-files", "--", "file.txt"]), "");
    assert!(
        repository.status().starts_with("D  file.txt"),
        "{:?}",
        repository.status()
    );
    assert!(conflicts
        .state(&repo)
        .await
        .expect("state")
        .expect("merge is still unfinished")
        .files
        .is_empty());
    conflicts.abort_operation(&repo).await.expect("abort");
}

#[tokio::test]
async fn a_stage_resolution_writes_the_recorded_side_to_the_working_tree() {
    let repository = Repository::init();
    repository.commit_file("other.txt", "base\n", "second base");
    repository.create_branch("feature");
    repository.commit_file("file.txt", "feature\n", "feature file");
    repository.commit_file("other.txt", "feature\n", "feature other");
    repository.switch("main");
    repository.commit_file("file.txt", "main\n", "main file");
    repository.commit_file("other.txt", "main\n", "main other");
    assert!(repository.git_fails(&["merge", "feature"]));

    let git = Git::default();
    let conflicts = git.conflicts(context());
    let repo = plangent_git::RepoPath::from_verified(&repository.root);
    assert_eq!(
        conflicts
            .state(&repo)
            .await
            .expect("state")
            .expect("unfinished merge")
            .files,
        vec![
            conflicted_file("file.txt", "UU"),
            conflicted_file("other.txt", "UU"),
        ]
    );

    // Ours keeps the current branch version; the ancestor is a recorded stage
    // too and can be written back as the merged file.
    for (path, stage, expected) in [
        ("file.txt", ConflictSide::Ours, "main\n"),
        ("other.txt", ConflictSide::Ancestor, "base\n"),
    ] {
        conflicts
            .update_resolution(
                &repo,
                Resolution::Stage {
                    path: PathBuf::from(path),
                    stage,
                },
            )
            .await
            .expect("stage resolution");
        assert_eq!(repository.read(path), expected);
    }
    assert!(conflicts
        .state(&repo)
        .await
        .expect("state")
        .expect("merge is still unfinished")
        .files
        .is_empty());
    assert!(!repository.status().contains("UU"));

    // Aborting drops the recorded resolutions and restores the checkout.
    conflicts.abort_operation(&repo).await.expect("abort");
    assert_eq!(repository.read("file.txt"), "main\n");
    assert_eq!(repository.read("other.txt"), "main\n");
    assert_eq!(repository.status(), "");
}

#[tokio::test]
async fn rebase_reports_onto_and_step_and_stops_again_after_continue() {
    let repository = Repository::init();
    repository.create_branch("feature");
    repository.commit_file("file.txt", "one\n", "first");
    let first = repository.head();
    repository.commit_file("file.txt", "two\n", "second");
    repository.switch("main");
    repository.commit_file("file.txt", "main\n", "main work");
    let main = repository.head();
    repository.switch("feature");
    assert!(repository.git_fails(&["rebase", "main"]));

    let git = Git::default();
    let conflicts = git.conflicts(context());
    let repo = plangent_git::RepoPath::from_verified(&repository.root);

    let state = conflicts
        .state(&repo)
        .await
        .expect("state")
        .expect("unfinished rebase");
    assert_eq!(state.kind, ConflictKind::Rebase);
    assert_eq!(state.branch.as_deref(), Some("feature"));
    let onto = state.onto.expect("rebase base");
    assert_eq!(onto.id.as_str(), main);
    assert_eq!(onto.name.as_deref(), Some("main"));
    let step = state.step.expect("rebase step");
    assert_eq!((step.done, step.total), (1, 2));
    let commit = state.commit.expect("replayed commit");
    assert_eq!(commit.id.as_str(), first);
    assert_eq!(commit.subject, "first");
    assert_eq!(commit.name, None);
    assert_eq!(state.message.as_deref(), Some("first"));
    assert_eq!(state.files, vec![conflicted_file("file.txt", "UU")]);

    let stages = conflicts
        .read_index_stages(&repo, Path::new("file.txt"))
        .await
        .expect("stages");
    assert_eq!(stages.ancestor.expect("ancestor").content, b"base\n");
    assert_eq!(stages.ours.expect("ours").content, b"main\n");
    assert_eq!(stages.theirs.expect("theirs").content, b"one\n");

    // The resolved file is written and staged; the rebase stops again on the
    // next commit.
    conflicts
        .update_resolution(
            &repo,
            Resolution::Content {
                path: PathBuf::from("file.txt"),
                content: b"one\nmain\n".to_vec(),
                mode: Some(0o100644),
            },
        )
        .await
        .expect("first resolution");
    let stopped = conflicts
        .continue_operation(&repo)
        .await
        .expect("continue to the next commit");
    assert!(stopped.conflict, "{:?}", stopped.output);
    let state = conflicts
        .state(&repo)
        .await
        .expect("state")
        .expect("second stop");
    assert_eq!(state.kind, ConflictKind::Rebase);
    let step = state.step.expect("second step");
    assert_eq!((step.done, step.total), (2, 2));
    assert_eq!(state.commit.expect("next commit").subject, "second");
    assert_eq!(state.files, vec![conflicted_file("file.txt", "UU")]);
    let stages = conflicts
        .read_index_stages(&repo, Path::new("file.txt"))
        .await
        .expect("second stages");
    assert_eq!(stages.ancestor.expect("ancestor").content, b"one\n");
    assert_eq!(stages.ours.expect("ours").content, b"one\nmain\n");
    assert_eq!(stages.theirs.expect("theirs").content, b"two\n");

    conflicts
        .update_resolution(
            &repo,
            Resolution::Content {
                path: PathBuf::from("file.txt"),
                content: b"two\nmain\n".to_vec(),
                mode: Some(0o100644),
            },
        )
        .await
        .expect("second resolution");
    let done = conflicts
        .continue_operation(&repo)
        .await
        .expect("finish the rebase");
    assert!(!done.conflict, "{:?}", done.output);
    assert_eq!(
        conflicts
            .state(&repo)
            .await
            .expect("state after the rebase"),
        None
    );
    assert_eq!(repository.read("file.txt"), "two\nmain\n");
    assert_eq!(
        repository.git(&["symbolic-ref", "--short", "HEAD"]),
        "feature"
    );
    assert_eq!(
        repository.git(&["log", "--format=%s", "-2", "HEAD"]),
        "second\nfirst"
    );
    assert_eq!(repository.git(&["rev-list", "--count", "main..HEAD"]), "2");
}

#[tokio::test]
async fn cherry_pick_aborts_and_requests_after_completion_are_typed() {
    let repository = Repository::init();
    repository.create_branch("side");
    repository.commit_file("file.txt", "side\n", "side change");
    let side = repository.head();
    repository.switch("main");
    repository.commit_file("file.txt", "main\n", "main work");
    let main = repository.head();
    assert!(repository.git_fails(&["cherry-pick", &side]));

    let git = Git::default();
    let conflicts = git.conflicts(context());
    let repo = plangent_git::RepoPath::from_verified(&repository.root);

    let state = conflicts
        .state(&repo)
        .await
        .expect("state")
        .expect("unfinished cherry-pick");
    assert_eq!(state.kind, ConflictKind::CherryPick);
    assert_eq!(state.branch.as_deref(), Some("main"));
    assert_eq!(state.onto, None);
    assert_eq!(state.step, None);
    assert_eq!(state.files, vec![conflicted_file("file.txt", "UU")]);
    let commit = state.commit.expect("picked commit");
    assert_eq!(commit.id.as_str(), side);
    assert_eq!(commit.subject, "side change");
    assert_eq!(commit.name.as_deref(), Some("side"));
    assert_eq!(state.message.as_deref(), Some("side change"));

    conflicts.abort_operation(&repo).await.expect("abort");
    assert_eq!(repository.head(), main);
    assert_eq!(repository.read("file.txt"), "main\n");
    assert_eq!(repository.status(), "");
    assert_eq!(conflicts.state(&repo).await.expect("state"), None);

    let resolution = Resolution::Worktree {
        path: PathBuf::from("file.txt"),
    };
    let error = conflicts
        .update_resolution(&repo, resolution.clone())
        .await
        .expect_err("no operation");
    assert!(
        matches!(error, GitError::NoOperationInProgress),
        "{error:?}"
    );
    let error = conflicts
        .continue_operation(&repo)
        .await
        .expect_err("no operation");
    assert!(
        matches!(error, GitError::NoOperationInProgress),
        "{error:?}"
    );
    let error = conflicts
        .abort_operation(&repo)
        .await
        .expect_err("no operation");
    assert!(
        matches!(error, GitError::NoOperationInProgress),
        "{error:?}"
    );
}

#[tokio::test]
async fn revert_state_reports_the_reverted_commit_and_abort_restores_it() {
    let repository = Repository::init();
    repository.commit_file("file.txt", "changed\n", "change file");
    let changed = repository.head();
    repository.commit_file("file.txt", "other\n", "later change");
    let later = repository.head();
    assert!(repository.git_fails(&["revert", &changed]));

    let git = Git::default();
    let conflicts = git.conflicts(context());
    let repo = plangent_git::RepoPath::from_verified(&repository.root);

    let state = conflicts
        .state(&repo)
        .await
        .expect("state")
        .expect("unfinished revert");
    assert_eq!(state.kind, ConflictKind::Revert);
    assert_eq!(state.branch.as_deref(), Some("main"));
    assert_eq!(state.files, vec![conflicted_file("file.txt", "UU")]);
    let commit = state.commit.expect("reverted commit");
    assert_eq!(commit.id.as_str(), changed);
    assert_eq!(commit.subject, "change file");
    assert_eq!(state.message.as_deref(), Some("change file"));

    conflicts.abort_operation(&repo).await.expect("abort");
    assert_eq!(repository.head(), later);
    assert_eq!(repository.read("file.txt"), "other\n");
    assert_eq!(repository.status(), "");
    assert_eq!(conflicts.state(&repo).await.expect("state"), None);
}
