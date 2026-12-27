//! Index, branch, stash, tag, commit and integration operations on temporary
//! repositories.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use plangent_git::contract::{
    AmendRequest, BranchAction, BranchOutcome, CherryPickRequest, CommitId, CommitMessageInput,
    CommitMessageRequest, CommitMessageSettings, CommitOutcome, CommitPlan, CommitPlanStopKind,
    CommitRequest, DiscardRequest, FetchRequest, GitContext, GitError, InternalRefAction,
    MergeRequest, PlannedCommit, RebaseRequest, RepoPath, ResetMode, ResetRequest, RevertRequest,
    RollbackCommits, SquashRequest, StashAction, StashKind, TagAction, TreeSnapshot,
};
use plangent_git::{Changes, Git, Remotes, Repository as RepositoryApi};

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

fn configure(root: &Path) {
    git_at(root, &["config", "core.autocrlf", "false"]);
    git_at(root, &["config", "user.name", "Plangent Test"]);
    git_at(root, &["config", "user.email", "test@example.com"]);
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
        git_at(&root, &["init", "-q", "-b", "main"]);
        configure(&root);
        std::fs::write(root.join("file.txt"), "initial\n").expect("tracked file");
        git_at(&root, &["add", "-A"]);
        git_at(&root, &["commit", "-q", "-m", "initial"]);
        Self { directory, root }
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

    fn head(&self) -> String {
        git_at(&self.root, &["rev-parse", "HEAD"])
    }

    fn git(&self, args: &[&str]) -> String {
        git_at(&self.root, args)
    }

    fn git_fails(&self, args: &[&str]) -> bool {
        git_fails(&self.root, args)
    }

    fn repo(&self) -> RepoPath {
        RepoPath::from_verified(&self.root)
    }

    fn sibling(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }
}

fn context() -> GitContext {
    GitContext::new().with_timeout(Duration::from_secs(120))
}

fn settings(forbidden: Vec<&str>, commit_pattern: &str) -> CommitMessageSettings {
    CommitMessageSettings {
        forbidden_patterns: forbidden.into_iter().map(str::to_owned).collect(),
        commit_pattern: commit_pattern.to_owned(),
        include_description: false,
    }
}

fn input(title: &str, body: Option<&str>, include_description: bool) -> CommitMessageInput {
    CommitMessageInput {
        title: title.to_owned(),
        body: body.map(str::to_owned),
        include_description: Some(include_description),
        include_coauthors: None,
        coauthors: Vec::new(),
    }
}

fn commit_request(
    input: CommitMessageInput,
    settings: CommitMessageSettings,
    paths: Vec<&str>,
) -> CommitRequest {
    CommitRequest {
        input,
        settings,
        paths: paths.into_iter().map(PathBuf::from).collect(),
        skip_hooks: false,
        allow_forbidden: false,
    }
}

#[tokio::test]
async fn unstage_before_the_first_commit_removes_index_entries() {
    let directory = tempfile::TempDir::new().expect("temp directory");
    let root = directory.path().join("empty");
    std::fs::create_dir_all(&root).expect("folder");
    git_at(&root, &["init", "-q", "-b", "main"]);
    configure(&root);
    std::fs::write(root.join("new.txt"), "content\n").expect("file");

    let git = Git::default();
    let changes = git.changes(context());
    let repo = RepoPath::from_verified(&root);
    changes
        .stage(&repo, &[PathBuf::from("new.txt")])
        .await
        .expect("stage");
    assert_eq!(git_at(&root, &["status", "--porcelain"]), "A  new.txt");

    changes
        .unstage(&repo, &[PathBuf::from("new.txt")])
        .await
        .expect("unstage");
    assert_eq!(git_at(&root, &["status", "--porcelain"]), "?? new.txt");
    assert!(git_fails(&root, &["rev-parse", "--verify", "HEAD"]));
}

#[tokio::test]
async fn discard_restores_tracked_files_and_removes_new_ones() {
    let repository = Repository::init();
    repository.write("file.txt", "changed\n");
    repository.write("new.txt", "new\n");
    std::fs::create_dir_all(repository.path("folder")).expect("folder");
    repository.write("folder/nested.txt", "nested\n");

    let git = Git::default();
    let changes = git.changes(context());
    changes
        .discard(
            &repository.repo(),
            DiscardRequest::new(vec![
                PathBuf::from("file.txt"),
                PathBuf::from("new.txt"),
                PathBuf::from("folder"),
            ]),
        )
        .await
        .expect("discard");

    assert_eq!(repository.read("file.txt"), "initial\n");
    assert!(!repository.path("new.txt").exists());
    assert!(!repository.path("folder").exists());
    assert_eq!(repository.git(&["status", "--porcelain"]), "");
}

#[tokio::test]
async fn partial_commit_keeps_other_staged_changes() {
    let repository = Repository::init();
    repository.write("a.txt", "a\n");
    repository.write("b.txt", "b\n");
    let git = Git::default();
    let changes = git.changes(context());
    changes
        .stage(
            &repository.repo(),
            &[PathBuf::from("a.txt"), PathBuf::from("b.txt")],
        )
        .await
        .expect("stage both");

    let outcome: CommitOutcome = changes
        .commit(
            &repository.repo(),
            commit_request(
                input("TASK-1: partial", None, false),
                settings(vec![], ""),
                vec!["a.txt"],
            ),
        )
        .await
        .expect("partial commit");

    assert_eq!(outcome.commit.as_str(), repository.head());
    assert_eq!(
        repository.git(&["show", "--name-only", "--format=", "HEAD"]),
        "a.txt"
    );
    assert_eq!(
        repository.git(&["diff", "--cached", "--name-only"]),
        "b.txt",
        "a different staged file must stay staged"
    );
}

#[tokio::test]
async fn switches_and_creates_a_branch_from_a_single_branch_clone() {
    let directory = tempfile::TempDir::new().expect("temp directory");
    let remote = directory.path().join("origin.git");
    git_at(
        directory.path(),
        &[
            "init",
            "--bare",
            "-q",
            remote.to_str().expect("remote path"),
        ],
    );
    git_at(&remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);

    let source = directory.path().join("source");
    std::fs::create_dir_all(&source).expect("source");
    git_at(&source, &["init", "-q", "-b", "main"]);
    configure(&source);
    std::fs::write(source.join("main.txt"), "main\n").expect("main file");
    git_at(&source, &["add", "-A"]);
    git_at(&source, &["commit", "-q", "-m", "initial"]);
    git_at(
        &source,
        &[
            "remote",
            "add",
            "origin",
            remote.to_str().expect("remote path"),
        ],
    );
    git_at(&source, &["push", "origin", "main"]);
    git_at(&source, &["switch", "-q", "-c", "feature"]);
    std::fs::write(source.join("feature.txt"), "feature\n").expect("feature file");
    git_at(&source, &["add", "-A"]);
    git_at(&source, &["commit", "-q", "-m", "feature"]);
    git_at(&source, &["push", "origin", "feature"]);

    let destination = directory.path().join("clone");
    git_at(
        directory.path(),
        &[
            "clone",
            "--single-branch",
            "--branch",
            "main",
            "-q",
            remote.to_str().expect("remote path"),
            destination.to_str().expect("destination path"),
        ],
    );
    configure(&destination);
    assert!(
        !git_at(
            &destination,
            &["config", "--get-all", "remote.origin.fetch"]
        )
        .contains("feature"),
        "the clone starts with a single branch mapping"
    );

    let git = Git::default();
    let remotes = git.remotes(context());
    let changes = git.changes(context());
    let repo = RepoPath::from_verified(&destination);
    remotes
        .fetch(&repo, FetchRequest::default())
        .await
        .expect("fetch creates the remote feature ref");

    let outcome = changes
        .branch(&repo, BranchAction::switch_remote("origin/feature"))
        .await
        .expect("switch to the remote feature branch");
    assert!(matches!(
        outcome,
        BranchOutcome::Switched { ref branch, .. } if branch == "feature"
    ));
    assert_eq!(
        git_at(&destination, &["symbolic-ref", "--short", "HEAD"]),
        "feature"
    );
    assert_eq!(
        git_at(
            &destination,
            &[
                "rev-parse",
                "--abbrev-ref",
                "--symbolic-full-name",
                "@{upstream}"
            ]
        ),
        "origin/feature"
    );
    assert!(destination.join("feature.txt").exists());
    assert!(
        git_at(
            &destination,
            &["config", "--get-all", "remote.origin.fetch"]
        )
        .contains("refs/heads/feature:refs/remotes/origin/feature"),
        "the new mapping must persist for later fetches"
    );

    let created = changes
        .branch(&repo, BranchAction::create("topic", "origin/feature"))
        .await
        .expect("create from the remote branch");
    assert!(matches!(
        created,
        BranchOutcome::Created { ref branch, .. } if branch == "topic"
    ));
    assert_eq!(
        git_at(
            &destination,
            &[
                "rev-parse",
                "--abbrev-ref",
                "--symbolic-full-name",
                "@{upstream}"
            ]
        ),
        "origin/feature"
    );
    assert_eq!(
        std::fs::read_to_string(destination.join("feature.txt")).expect("feature file"),
        "feature\n"
    );
}

#[tokio::test]
async fn invalid_branch_names_change_nothing_and_a_busy_branch_is_refused() {
    let repository = Repository::init();
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    let head = repository.head();
    let refs = repository.git(&["for-each-ref", "--format=%(refname)"]);

    let error = changes
        .branch(&repo, BranchAction::create("bad name", "main"))
        .await
        .expect_err("invalid branch name");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
    assert_eq!(repository.head(), head);
    assert_eq!(
        repository.git(&["for-each-ref", "--format=%(refname)"]),
        refs
    );

    // `@{-1}` is a contextual name Git expands to the previous branch.
    git_at(&repository.root, &["switch", "-q", "-c", "feature"]);
    git_at(&repository.root, &["switch", "-q", "main"]);
    let head = repository.head();
    let refs = repository.git(&["for-each-ref", "--format=%(refname)"]);
    let error = changes
        .branch(&repo, BranchAction::switch_local("@{-1}"))
        .await
        .expect_err("contextual branch name");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
    assert_eq!(repository.head(), head);
    assert_eq!(
        repository.git(&["for-each-ref", "--format=%(refname)"]),
        refs
    );

    // A branch checked out in another worktree belongs to that worktree.
    let linked = repository.sibling("linked");
    git_at(
        &repository.root,
        &[
            "worktree",
            "add",
            "-q",
            linked.to_str().expect("linked path"),
            "-b",
            "busy",
        ],
    );
    let error = changes
        .branch(&repo, BranchAction::switch_local("busy"))
        .await
        .expect_err("busy branch");
    assert!(matches!(error, GitError::BranchInUse { .. }), "{error:?}");
    assert_eq!(repository.git(&["symbolic-ref", "--short", "HEAD"]), "main");
    let error = changes
        .branch(&repo, BranchAction::delete("busy"))
        .await
        .expect_err("deleting a busy branch");
    assert!(matches!(error, GitError::BranchInUse { .. }), "{error:?}");

    // A branch merged into HEAD can be deleted.
    git_at(&repository.root, &["branch", "topic", "main"]);
    let deleted = changes
        .branch(&repo, BranchAction::delete("topic"))
        .await
        .expect("delete a merged branch");
    assert!(matches!(
        deleted,
        BranchOutcome::Deleted { ref branch } if branch == "topic"
    ));
    assert!(repository.git_fails(&["rev-parse", "--verify", "refs/heads/topic"]));

    // A branch with a commit of its own needs an explicit forced deletion.
    git_at(&repository.root, &["switch", "-q", "-c", "unmerged"]);
    repository.write("own.txt", "own\n");
    git_at(&repository.root, &["add", "own.txt"]);
    git_at(&repository.root, &["commit", "-q", "-m", "own commit"]);
    git_at(&repository.root, &["switch", "-q", "main"]);
    let error = changes
        .branch(&repo, BranchAction::delete("unmerged"))
        .await
        .expect_err("an unmerged branch is kept");
    assert!(matches!(error, GitError::Failed { .. }), "{error:?}");
    let deleted = changes
        .branch(&repo, BranchAction::delete_force("unmerged"))
        .await
        .expect("force delete an unmerged branch");
    assert!(matches!(
        deleted,
        BranchOutcome::Deleted { ref branch } if branch == "unmerged"
    ));
    assert!(repository.git_fails(&["rev-parse", "--verify", "refs/heads/unmerged"]));

    let error = changes
        .branch(&repo, BranchAction::delete("main"))
        .await
        .expect_err("current branch is busy");
    assert!(matches!(error, GitError::BranchInUse { .. }), "{error:?}");
}

#[tokio::test]
async fn a_clean_switch_refuses_uncommitted_changes() {
    let repository = Repository::init();
    git_at(&repository.root, &["switch", "-q", "-c", "feature"]);
    git_at(&repository.root, &["switch", "-q", "main"]);
    repository.write("file.txt", "changed\n");

    let git = Git::default();
    let changes = git.changes(context());
    let error = changes
        .branch(
            &repository.repo(),
            BranchAction::switch_local("feature").require_clean(),
        )
        .await
        .expect_err("dirty working tree");
    assert!(matches!(error, GitError::DirtyWorktree { .. }), "{error:?}");
    assert_eq!(repository.git(&["symbolic-ref", "--short", "HEAD"]), "main");
    assert_eq!(repository.read("file.txt"), "changed\n");
}

#[tokio::test]
async fn stash_push_and_pop() {
    let repository = Repository::init();
    repository.write("file.txt", "changed\n");
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();

    let pushed = changes
        .stash(&repo, StashAction::push())
        .await
        .expect("stash push");
    assert!(!pushed.output.is_empty(), "stash reports its result");
    assert_eq!(repository.read("file.txt"), "initial\n");
    assert_eq!(repository.git(&["status", "--porcelain"]), "");
    assert!(!repository.git(&["stash", "list"]).is_empty());

    changes
        .stash(&repo, StashAction::pop(None))
        .await
        .expect("stash pop");
    assert_eq!(repository.read("file.txt"), "changed\n");
    assert!(repository.git(&["stash", "list"]).is_empty());

    let error = changes
        .stash(
            &repo,
            StashAction {
                kind: StashKind::Drop,
                reference: Some("stash@bad".into()),
            },
        )
        .await
        .expect_err("invalid stash reference");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
}

#[tokio::test]
async fn creates_annotated_and_lightweight_tags_and_deletes_them() {
    let repository = Repository::init();
    let head = repository.head();
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();

    let light = changes
        .tag(&repo, TagAction::create("v1", None, None))
        .await
        .expect("lightweight tag");
    assert_eq!(light.commit.as_str(), head);
    assert_eq!(repository.git(&["rev-parse", "v1"]), head);

    let annotated = changes
        .tag(
            &repo,
            TagAction::create("v2", Some("HEAD".into()), Some("release".into())),
        )
        .await
        .expect("annotated tag");
    assert_eq!(annotated.commit.as_str(), head);
    assert_ne!(
        repository.git(&["rev-parse", "v2"]),
        head,
        "an annotated tag has its own object"
    );

    let deleted = changes
        .tag(&repo, TagAction::delete("v1"))
        .await
        .expect("delete tag");
    assert_eq!(deleted.commit.as_str(), head);
    assert!(repository.git_fails(&["rev-parse", "--verify", "refs/tags/v1"]));

    let error = changes
        .tag(&repo, TagAction::create("bad name", None, None))
        .await
        .expect_err("invalid tag name");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
}

#[tokio::test]
async fn commit_message_rules_crlf_trailers_and_explicit_overrides() {
    let repository = Repository::init();
    repository.write("file.txt", "changed\n");
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();

    let policy = settings(vec!["^Co-Authored-By:.*(Claude|anthropic)"], "^TASK-\\d+:");
    let mut message = input(
        "TASK-1: fix",
        Some("Details\r\n\r\nCo-Authored-By: Claude <robot@anthropic.com>"),
        true,
    );
    message.include_coauthors = Some(true);
    message.coauthors = vec![
        plangent_git::Coauthor {
            name: "Ivan".into(),
            email: "ivan@example.com".into(),
        },
        plangent_git::Coauthor {
            name: "Ivan".into(),
            email: "ivan@example.com".into(),
        },
    ];
    let prepared = changes
        .prepare_commit_message(CommitMessageRequest {
            input: message.clone(),
            settings: policy.clone(),
        })
        .expect("prepare");
    assert_eq!(
        prepared.message, "TASK-1: fix\n\nDetails\n\nCo-authored-by: Ivan <ivan@example.com>",
        "CRLF is normalized and duplicate trailers are dropped"
    );
    assert!(prepared
        .violations
        .iter()
        .any(|violation| violation.kind == plangent_git::ViolationKind::Forbidden));
    assert_eq!(
        prepared.cleaned_coauthors.len(),
        2,
        "the cleaned list mirrors the selected coauthors, while the trailer is deduplicated"
    );
    assert_eq!(
        prepared
            .message
            .matches("Co-authored-by: Ivan <ivan@example.com>")
            .count(),
        1
    );

    // A format rule only warns; a forbidden pattern blocks until it is allowed.
    let format_only = changes
        .prepare_commit_message(CommitMessageRequest {
            input: input("Fix", None, false),
            settings: settings(vec![], "^TASK-\\d+:"),
        })
        .expect("format warning");
    assert!(format_only.violations.iter().any(|violation| violation.kind
        == plangent_git::ViolationKind::Format
        && violation.severity == plangent_git::ViolationSeverity::Warning));

    let head = repository.head();
    let error = changes
        .commit(
            &repo,
            commit_request(message.clone(), policy.clone(), Vec::new()),
        )
        .await
        .expect_err("forbidden text needs an explicit override");
    assert!(
        matches!(error, GitError::ForbiddenMessage { .. }),
        "{error:?}"
    );
    assert_eq!(repository.head(), head, "a refused commit changes nothing");
    assert_eq!(
        repository.git(&["status", "--porcelain"]),
        "M file.txt",
        "the working file stays unstaged"
    );

    let mut allowed = commit_request(message, policy, vec!["file.txt"]);
    allowed.allow_forbidden = true;
    let committed = changes.commit(&repo, allowed).await.expect("override");
    assert_eq!(committed.commit.as_str(), repository.head());
    assert_eq!(
        repository.git(&["log", "-1", "--format=%B"]),
        "TASK-1: fix\n\nDetails\n\nCo-authored-by: Ivan <ivan@example.com>"
    );
}

#[tokio::test]
async fn commit_runs_hooks_and_skips_them_only_on_request() {
    let repository = Repository::init();
    repository.write("file.txt", "changed\n");
    git_at(&repository.root, &["add", "file.txt"]);
    let hook = repository.path(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().expect("hooks folder")).expect("hooks folder");
    std::fs::write(
        &hook,
        "#!/bin/sh\necho \"pre-commit hook failed\" >&2\nexit 1\n",
    )
    .expect("hook");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&hook)
            .expect("hook metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&hook, permissions).expect("hook permissions");
    }

    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    let policy = settings(vec![], "");

    let error = changes
        .commit(
            &repo,
            commit_request(input("task", None, false), policy.clone(), Vec::new()),
        )
        .await
        .expect_err("hook rejection");
    assert!(matches!(error, GitError::HookRejected { .. }), "{error:?}");
    assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "1");

    let mut request = commit_request(input("task", None, false), policy, Vec::new());
    request.skip_hooks = true;
    changes
        .commit(&repo, request)
        .await
        .expect("an explicit skip bypasses the hook");
    assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "2");
}

#[tokio::test]
async fn merge_and_rebase_return_a_stopped_conflict() {
    let repository = Repository::init();
    git_at(&repository.root, &["switch", "-q", "-c", "feature"]);
    repository.write("file.txt", "feature\n");
    git_at(&repository.root, &["commit", "-q", "-am", "feature"]);
    git_at(&repository.root, &["switch", "-q", "main"]);
    repository.write("file.txt", "main\n");
    git_at(&repository.root, &["commit", "-q", "-am", "main"]);

    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();

    let merged = changes
        .merge(&repo, MergeRequest::new("feature"))
        .await
        .expect("merge");
    assert!(merged.conflict, "{:?}", merged.output);
    assert!(repository.path(".git/MERGE_HEAD").exists());
    // An unfinished operation blocks other writes.
    let error = changes
        .branch(&repo, BranchAction::switch_local("feature"))
        .await
        .expect_err("operation in progress");
    assert!(
        matches!(error, GitError::OperationInProgress { .. }),
        "{error:?}"
    );
    git_at(&repository.root, &["merge", "--abort"]);

    git_at(&repository.root, &["switch", "-q", "feature"]);
    let rebased = changes
        .rebase(&repo, RebaseRequest::new("main"))
        .await
        .expect("rebase");
    assert!(rebased.conflict, "{:?}", rebased.output);
    assert!(repository.path(".git/rebase-merge").exists());
    git_at(&repository.root, &["rebase", "--abort"]);
    assert_eq!(repository.git(&["status", "--porcelain"]), "");
}

#[tokio::test]
async fn discard_and_commit_refuse_an_unfinished_operation() {
    let repository = Repository::init();
    git_at(&repository.root, &["switch", "-q", "-c", "feature"]);
    repository.write("file.txt", "feature\n");
    git_at(&repository.root, &["commit", "-q", "-am", "feature"]);
    git_at(&repository.root, &["switch", "-q", "main"]);
    repository.write("file.txt", "main\n");
    git_at(&repository.root, &["commit", "-q", "-am", "main"]);
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    changes
        .merge(&repo, MergeRequest::new("feature"))
        .await
        .expect("conflicted merge");

    let error = changes
        .discard(&repo, DiscardRequest::new(vec![PathBuf::from("file.txt")]))
        .await
        .expect_err("discard during merge");
    assert!(
        matches!(error, GitError::OperationInProgress { .. }),
        "{error:?}"
    );
    let error = changes
        .commit(
            &repo,
            commit_request(input("task", None, false), settings(vec![], ""), Vec::new()),
        )
        .await
        .expect_err("commit during merge");
    assert!(
        matches!(error, GitError::OperationInProgress { .. }),
        "{error:?}"
    );
    git_at(&repository.root, &["merge", "--abort"]);
}

fn planned(paths: &[&str], title: &str) -> PlannedCommit {
    PlannedCommit::new(
        paths.iter().map(PathBuf::from).collect(),
        input(title, None, false),
    )
}

fn plan(
    base: &str,
    expected: &str,
    branch: &str,
    snapshot: TreeSnapshot,
    commits: Vec<PlannedCommit>,
) -> CommitPlan {
    CommitPlan {
        branch: branch.to_owned(),
        expected_head: CommitId::new(expected).expect("expected head"),
        snapshot,
        base: CommitId::new(base).expect("base"),
        commits,
    }
}

async fn snapshot(git: &Git, repository: &Repository) -> TreeSnapshot {
    git.repository(context())
        .snapshot(&repository.repo())
        .await
        .expect("snapshot")
}

fn write_hook(repository: &Repository, name: &str, script: &str) {
    let hook = repository.path(&format!(".git/hooks/{name}"));
    std::fs::create_dir_all(hook.parent().expect("hooks folder")).expect("hooks folder");
    std::fs::write(&hook, script).expect("hook");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&hook)
            .expect("hook metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&hook, permissions).expect("hook permissions");
    }
}

#[tokio::test]
async fn commit_plan_creates_ordered_commits_under_the_reviewed_state() {
    let repository = Repository::init();
    repository.write("a.txt", "a\n");
    repository.write("b.txt", "b\n");
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    let base = repository.head();
    let tree = snapshot(&git, &repository).await;
    let plan = plan(
        &base,
        &base,
        "main",
        tree.clone(),
        vec![planned(&["a.txt"], "first"), planned(&["b.txt"], "second")],
    );

    let outcome = changes
        .apply_commit_plan(&repo, plan)
        .await
        .expect("apply the plan");
    assert!(outcome.completed(), "{outcome:?}");
    assert_eq!(outcome.commits.len(), 2);
    assert!(!outcome.needs_inspection);
    assert_eq!(
        outcome.commits[1].commit.as_str(),
        repository.head(),
        "the last created commit is HEAD"
    );
    assert_eq!(
        repository.git(&["rev-list", "--count", &format!("{base}..HEAD")]),
        "2"
    );
    assert_eq!(
        repository.git(&["show", "--name-only", "--format=", "HEAD~1"]),
        "a.txt"
    );
    assert_eq!(
        repository.git(&["show", "--name-only", "--format=", "HEAD"]),
        "b.txt"
    );
    assert_eq!(
        repository.git(&["log", "-1", "--format=%s", "HEAD~1"]),
        "first"
    );
    assert_eq!(repository.git(&["status", "--porcelain"]), "");
    assert_eq!(
        snapshot(&git, &repository).await,
        tree,
        "the committed tree is the reviewed snapshot"
    );
}

#[tokio::test]
async fn commit_plan_refuses_a_stale_head() {
    let repository = Repository::init();
    repository.write("a.txt", "a\n");
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    let base = repository.head();
    let tree = snapshot(&git, &repository).await;
    let plan = plan(
        &base,
        &base,
        "main",
        tree,
        vec![planned(&["a.txt"], "first")],
    );

    // HEAD moves after the review, before the reassembly.
    repository.git(&["commit", "--allow-empty", "-q", "-m", "moved"]);
    let moved = repository.head();

    let error = changes
        .apply_commit_plan(&repo, plan)
        .await
        .expect_err("stale HEAD is refused");
    assert!(matches!(error, GitError::StaleHead { .. }), "{error:?}");
    assert_eq!(repository.head(), moved, "nothing is reassembled");
    assert_eq!(
        repository.git(&["rev-list", "--count", &format!("{base}..HEAD")]),
        "1"
    );
}

#[tokio::test]
async fn commit_plan_refuses_a_changed_snapshot() {
    let repository = Repository::init();
    repository.write("a.txt", "a\n");
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    let base = repository.head();
    let tree = snapshot(&git, &repository).await;
    let plan = plan(
        &base,
        &base,
        "main",
        tree,
        vec![planned(&["a.txt"], "first")],
    );

    // A file changes outside the workflow after the review.
    repository.write("b.txt", "b\n");

    let error = changes
        .apply_commit_plan(&repo, plan)
        .await
        .expect_err("changed snapshot is refused");
    assert!(matches!(error, GitError::StaleSnapshot { .. }), "{error:?}");
    assert_eq!(repository.head(), base, "nothing is reassembled");
    assert_eq!(
        repository.git(&["status", "--porcelain"]),
        "?? a.txt\n?? b.txt"
    );
}

#[tokio::test]
async fn commit_plan_checks_the_branch_and_messages_before_writing() {
    let repository = Repository::init();
    repository.write("a.txt", "a\n");
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    let base = repository.head();
    let tree = snapshot(&git, &repository).await;

    let on_another_branch = plan(
        &base,
        &base,
        "other",
        tree.clone(),
        vec![planned(&["a.txt"], "first")],
    );
    let error = changes
        .apply_commit_plan(&repo, on_another_branch)
        .await
        .expect_err("the reviewed branch must match");
    assert!(matches!(error, GitError::StaleBranch { .. }), "{error:?}");

    let mut group = planned(&["a.txt"], "TASK-1: forbidden");
    group.settings = settings(vec!["TASK-\\d+"], "");
    let forbidden = plan(&base, &base, "main", tree, vec![group]);
    let error = changes
        .apply_commit_plan(&repo, forbidden)
        .await
        .expect_err("a forbidden message is refused before the reset");
    assert!(
        matches!(error, GitError::ForbiddenMessage { .. }),
        "{error:?}"
    );

    assert_eq!(repository.head(), base, "nothing was reassembled");
    assert_eq!(repository.git(&["status", "--porcelain"]), "?? a.txt");
}

#[tokio::test]
async fn commit_plan_refuses_published_commits() {
    let repository = Repository::init();
    let base = repository.head();
    repository.write("a.txt", "a\n");
    repository.git(&["add", "-A"]);
    repository.git(&["commit", "-q", "-m", "workflow one"]);
    repository.write("b.txt", "b\n");
    repository.git(&["add", "-A"]);
    repository.git(&["commit", "-q", "-m", "workflow two"]);
    let expected = repository.head();

    let remote = repository.sibling("origin.git");
    git_at(
        repository.directory.path(),
        &[
            "init",
            "--bare",
            "-q",
            remote.to_str().expect("remote path"),
        ],
    );
    git_at(
        &repository.root,
        &[
            "remote",
            "add",
            "origin",
            remote.to_str().expect("remote path"),
        ],
    );
    git_at(&repository.root, &["push", "-q", "origin", "main"]);

    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    let tree = snapshot(&git, &repository).await;
    let plan = plan(
        &base,
        &expected,
        "main",
        tree,
        vec![planned(&["a.txt"], "first")],
    );

    let error = changes
        .apply_commit_plan(&repo, plan)
        .await
        .expect_err("published commits are refused");
    assert!(matches!(error, GitError::CommitsPublished), "{error:?}");
    assert_eq!(repository.head(), expected);
}

#[tokio::test]
async fn commit_plan_serializes_a_second_write() {
    let repository = Repository::init();
    repository.write("a.txt", "a\n");
    repository.write("b.txt", "b\n");
    let git = Git::default();
    let changes = git.changes(context());
    let second = changes.clone();
    let repo = repository.repo();
    let base = repository.head();
    let tree = snapshot(&git, &repository).await;
    let plan = plan(
        &base,
        &base,
        "main",
        tree,
        vec![planned(&["a.txt"], "first"), planned(&["b.txt"], "second")],
    );

    let (first, raced) = tokio::join!(
        changes.apply_commit_plan(&repo, plan.clone()),
        second.apply_commit_plan(&repo, plan.clone()),
    );
    assert_eq!(
        usize::from(first.is_ok()) + usize::from(raced.is_ok()),
        1,
        "exactly one write may run: {first:?} / {raced:?}"
    );
    let failure = if first.is_err() {
        first.expect_err("first failed")
    } else {
        raced.expect_err("second failed")
    };
    assert!(matches!(failure, GitError::StaleHead { .. }), "{failure:?}");
    assert_eq!(
        repository.git(&["rev-list", "--count", &format!("{base}..HEAD")]),
        "2"
    );
}

#[tokio::test]
async fn commit_plan_returns_the_prefix_when_a_hook_rejects_the_second_commit() {
    let repository = Repository::init();
    repository.write("a.txt", "a\n");
    repository.write("b.txt", "b\n");
    write_hook(
        &repository,
        "pre-commit",
        "#!/bin/sh\nmarker=.git/plangent-plan-hook\nif [ -f \"$marker\" ]; then\n  echo 'pre-commit hook failed' >&2\n  exit 1\nfi\n: > \"$marker\"\nexit 0\n",
    );
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    let base = repository.head();
    let tree = snapshot(&git, &repository).await;
    let plan = plan(
        &base,
        &base,
        "main",
        tree,
        vec![planned(&["a.txt"], "first"), planned(&["b.txt"], "second")],
    );

    let outcome = changes
        .apply_commit_plan(&repo, plan)
        .await
        .expect("a rejected hook is an outcome");
    let stop = outcome.stop.clone().expect("a stop reason");
    assert_eq!(stop.kind, CommitPlanStopKind::HookRejected, "{stop:?}");
    assert!(!outcome.needs_inspection);
    assert_eq!(outcome.commits.len(), 1, "{outcome:?}");
    assert!(stop.output.to_lowercase().contains("hook"), "{stop:?}");
    assert_eq!(
        repository.head(),
        outcome.commits[0].commit.as_str(),
        "the first commit stays"
    );
    assert_eq!(
        repository.git(&["rev-list", "--count", &format!("{base}..HEAD")]),
        "1"
    );
}

#[tokio::test]
async fn commit_plan_stops_when_a_hook_rewrites_files() {
    let repository = Repository::init();
    repository.write("file.txt", "changed\n");
    write_hook(
        &repository,
        "pre-commit",
        "#!/bin/sh\nprintf 'hook\\n' >> file.txt\nexit 0\n",
    );
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    let base = repository.head();
    let tree = snapshot(&git, &repository).await;
    let plan = plan(
        &base,
        &base,
        "main",
        tree,
        vec![planned(&["file.txt"], "first")],
    );

    let outcome = changes
        .apply_commit_plan(&repo, plan)
        .await
        .expect("hook changes are an outcome");
    let stop = outcome.stop.clone().expect("a stop reason");
    assert_eq!(stop.kind, CommitPlanStopKind::FilesChanged, "{stop:?}");
    assert_eq!(outcome.commits.len(), 1, "{outcome:?}");
    assert!(stop.files.contains(&PathBuf::from("file.txt")), "{stop:?}");
    assert_eq!(repository.head(), outcome.commits[0].commit.as_str());
    assert_eq!(repository.read("file.txt"), "changed\nhook\n");
}

#[tokio::test]
async fn rollback_keeps_working_files_changed_after_the_commits() {
    let repository = Repository::init();
    repository.write("a.txt", "a\n");
    repository.write("b.txt", "b\n");
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    let base = repository.head();
    let tree = snapshot(&git, &repository).await;
    let plan = plan(
        &base,
        &base,
        "main",
        tree,
        vec![planned(&["a.txt"], "first"), planned(&["b.txt"], "second")],
    );
    let outcome = changes
        .apply_commit_plan(&repo, plan)
        .await
        .expect("apply the plan");
    let last = outcome.commits[1].commit.clone();

    // The files change after the commits: the rollback must keep them.
    repository.write("file.txt", "modified after commits\n");
    repository.write("untracked.txt", "untracked\n");

    let request = RollbackCommits {
        branch: "main".into(),
        expected_head: last.clone(),
        base: CommitId::new(&base).expect("base"),
    };
    changes
        .rollback_commits(&repo, request)
        .await
        .expect("rollback");

    assert_eq!(repository.head(), base, "HEAD returns to the base commit");
    assert_eq!(repository.read("file.txt"), "modified after commits\n");
    assert_eq!(repository.read("untracked.txt"), "untracked\n");
    assert_eq!(repository.read("a.txt"), "a\n");
    let status = repository.git(&["status", "--porcelain"]);
    assert!(status.contains("M file.txt"), "{status}");
    assert!(status.contains("?? a.txt"), "{status}");
    assert!(status.contains("?? b.txt"), "{status}");
    assert!(status.contains("?? untracked.txt"), "{status}");

    // The workflow commits are gone, so the rollback is no longer owned.
    let again = changes
        .rollback_commits(
            &repo,
            RollbackCommits {
                branch: "main".into(),
                expected_head: last,
                base: CommitId::new(&base).expect("base"),
            },
        )
        .await
        .expect_err("a stale rollback is refused");
    assert!(matches!(again, GitError::StaleHead { .. }), "{again:?}");
}

#[tokio::test]
async fn cancelled_commit_plan_reports_the_created_prefix() {
    let repository = Repository::init();
    repository.write("a.txt", "a\n");
    repository.write("b.txt", "b\n");
    write_hook(
        &repository,
        "pre-commit",
        "#!/bin/sh\nmarker=.git/plangent-cancel-hook\nif [ -f \"$marker\" ]; then\n  echo PLANGENT_SECOND_COMMIT\n  sleep 5\n  exit 0\nfi\n: > \"$marker\"\nexit 0\n",
    );
    let git = Git::default();
    let repo = repository.repo();
    let tree = {
        // Snapshot with an independent context, before the cancelling one exists.
        let reader = git.repository(context());
        reader.snapshot(&repo).await.expect("snapshot")
    };
    let base = repository.head();

    let base_context = GitContext::new().with_timeout(Duration::from_secs(120));
    let cancelling = base_context.clone();
    let changes = git.changes(base_context.with_progress(move |chunk| {
        if chunk.contains("PLANGENT_SECOND_COMMIT") {
            cancelling.cancel();
        }
    }));
    let plan = plan(
        &base,
        &base,
        "main",
        tree,
        vec![planned(&["a.txt"], "first"), planned(&["b.txt"], "second")],
    );

    let outcome = changes
        .apply_commit_plan(&repo, plan)
        .await
        .expect("a cancellation is an outcome");
    let stop = outcome.stop.clone().expect("a stop reason");
    assert_eq!(stop.kind, CommitPlanStopKind::Cancelled, "{stop:?}");
    assert!(outcome.needs_inspection, "{outcome:?}");
    assert_eq!(outcome.commits.len(), 1, "{outcome:?}");
    assert_eq!(
        repository.head(),
        outcome.commits[0].commit.as_str(),
        "the prefix lets the caller verify the real SHA before a retry"
    );
}

#[tokio::test]
async fn cancelled_plan_reports_a_commit_created_before_the_post_commit_hook_was_stopped() {
    let repository = Repository::init();
    repository.write("a.txt", "a\n");
    repository.write("b.txt", "b\n");
    // Git moves HEAD before the post-commit hook runs, so the hook can be
    // stopped after the first group already exists.
    write_hook(
        &repository,
        "post-commit",
        "#!/bin/sh\necho PLANGENT_POST_COMMIT\nsleep 5\nexit 0\n",
    );
    let git = Git::default();
    let repo = repository.repo();
    let tree = {
        // Snapshot with an independent context, before the cancelling one exists.
        let reader = git.repository(context());
        reader.snapshot(&repo).await.expect("snapshot")
    };
    let base = repository.head();

    let base_context = GitContext::new().with_timeout(Duration::from_secs(120));
    let cancelling = base_context.clone();
    let changes = git.changes(base_context.with_progress(move |chunk| {
        if chunk.contains("PLANGENT_POST_COMMIT") {
            cancelling.cancel();
        }
    }));
    let plan = plan(
        &base,
        &base,
        "main",
        tree,
        vec![planned(&["a.txt"], "first"), planned(&["b.txt"], "second")],
    );

    let outcome = changes
        .apply_commit_plan(&repo, plan)
        .await
        .expect("a cancellation is an outcome");
    let stop = outcome.stop.clone().expect("a stop reason");
    assert_eq!(stop.kind, CommitPlanStopKind::Cancelled, "{stop:?}");
    assert!(outcome.needs_inspection, "{outcome:?}");
    assert_eq!(outcome.commits.len(), 1, "{outcome:?}");
    let head = repository.head();
    assert_eq!(
        head,
        outcome.commits[0].commit.as_str(),
        "the commit Git made before the hook was stopped is reported"
    );
    assert_eq!(
        outcome.head.as_ref().map(|value| value.as_str()),
        Some(head.as_str()),
        "the reported HEAD is read after the process tree is gone"
    );
    assert_eq!(
        repository.git(&["rev-list", "--count", &format!("{base}..HEAD")]),
        "1",
        "the second group was not created"
    );
    // The reported prefix is exactly what a later rollback expects.
    git.changes(context())
        .rollback_commits(
            &repo,
            RollbackCommits {
                branch: "main".into(),
                expected_head: outcome.commits[0].commit.clone(),
                base: CommitId::new(&base).expect("base"),
            },
        )
        .await
        .expect("rollback the reported commit");
    assert_eq!(repository.head(), base);
}

#[tokio::test]
async fn amend_rewrites_the_last_commit_with_staged_or_selected_paths_and_policy() {
    let repository = Repository::init();
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();

    repository.write("file.txt", "amended\n");
    repository.write("extra.txt", "extra\n");
    git_at(&repository.root, &["add", "file.txt", "extra.txt"]);
    let amended = changes
        .amend(
            &repo,
            AmendRequest {
                input: Some(input("amended title", Some("amended body"), true)),
                settings: settings(vec!["badword"], ""),
                paths: Vec::new(),
                allow_forbidden: false,
            },
        )
        .await
        .expect("amend message and staged changes");
    assert_eq!(amended.commit.as_str(), repository.head());
    assert_eq!(
        repository.git(&["rev-list", "--count", "HEAD"]),
        "1",
        "amend replaces the last commit"
    );
    assert_eq!(
        repository.git(&["log", "-1", "--format=%B"]),
        "amended title\n\namended body"
    );
    assert_eq!(
        repository.git(&["show", "--name-only", "--format=", "HEAD"]),
        "extra.txt\nfile.txt"
    );
    assert_eq!(repository.read("file.txt"), "amended\n");
    assert_eq!(repository.read("extra.txt"), "extra\n");

    // Without a message the existing message stays; staged changes are amended in.
    repository.write("file.txt", "second\n");
    git_at(&repository.root, &["add", "file.txt"]);
    changes
        .amend(
            &repo,
            AmendRequest {
                input: None,
                settings: settings(vec![], ""),
                paths: Vec::new(),
                allow_forbidden: false,
            },
        )
        .await
        .expect("amend staged change without a new message");
    assert_eq!(
        repository.git(&["log", "-1", "--format=%B"]),
        "amended title\n\namended body"
    );
    assert_eq!(repository.read("file.txt"), "second\n");

    // An explicit path list amends only those paths and leaves other staged
    // changes where they are.
    repository.write("file.txt", "third\n");
    repository.write("other.txt", "other\n");
    git_at(&repository.root, &["add", "file.txt", "other.txt"]);
    changes
        .amend(
            &repo,
            AmendRequest {
                input: Some(input("selected amend", None, false)),
                settings: settings(vec![], ""),
                paths: vec![PathBuf::from("file.txt")],
                allow_forbidden: false,
            },
        )
        .await
        .expect("amend only the selected path");
    assert_eq!(
        repository.git(&["log", "-1", "--format=%s"]),
        "selected amend"
    );
    assert_eq!(
        repository.git(&["show", "--name-only", "--format=", "HEAD"]),
        "extra.txt\nfile.txt"
    );
    assert_eq!(
        repository.git(&["diff", "--cached", "--name-only"]),
        "other.txt"
    );

    // A forbidden message is refused before the index changes.
    let before = repository.head();
    repository.write("file.txt", "not committed\n");
    let error = changes
        .amend(
            &repo,
            AmendRequest {
                input: Some(input("badword title", None, false)),
                settings: settings(vec!["badword"], ""),
                paths: vec![PathBuf::from("file.txt")],
                allow_forbidden: false,
            },
        )
        .await
        .expect_err("forbidden amend message");
    assert!(
        matches!(error, GitError::ForbiddenMessage { .. }),
        "{error:?}"
    );
    assert_eq!(repository.head(), before);
    assert_eq!(repository.read("file.txt"), "not committed\n");
}

#[tokio::test]
async fn squash_combines_recent_commits_and_preserves_uncommitted_state() {
    let repository = Repository::init();
    repository.write("a.txt", "a\n");
    repository.git(&["add", "-A"]);
    repository.git(&["commit", "-q", "-m", "first work"]);
    let first = repository.head();
    repository.write("b.txt", "b\n");
    repository.git(&["add", "-A"]);
    repository.git(&["commit", "-q", "-m", "second work"]);
    repository.write("c.txt", "c\n");
    repository.git(&["add", "-A"]);
    repository.git(&["commit", "-q", "-m", "third work"]);
    let tree = repository.git(&["rev-parse", "HEAD^{tree}"]);

    // Uncommitted changes must survive the squash unchanged.
    repository.write("file.txt", "dirty worktree\n");
    repository.write("staged.txt", "staged file\n");
    repository.git(&["add", "staged.txt"]);

    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    let squashed = changes
        .squash(
            &repo,
            SquashRequest {
                count: 2,
                input: input("combined work", Some("combined body"), true),
                settings: settings(vec!["badword"], ""),
                allow_forbidden: false,
            },
        )
        .await
        .expect("squash the last two commits");
    assert_eq!(repository.head(), squashed.commit.as_str());
    assert_eq!(
        repository.git(&["rev-list", "--count", "HEAD"]),
        "3",
        "initial, first work and the squashed commit remain"
    );
    assert_eq!(
        repository.git(&["rev-parse", "HEAD^"]),
        first,
        "the squashed commit sits directly on the commit before the range"
    );
    assert_eq!(
        repository.git(&["log", "-1", "--format=%B"]),
        "combined work\n\ncombined body"
    );
    assert_eq!(
        repository.git(&["rev-parse", "HEAD^{tree}"]),
        tree,
        "the squashed tree is the old HEAD tree"
    );
    assert_eq!(repository.read("a.txt"), "a\n");
    assert_eq!(repository.read("b.txt"), "b\n");
    assert_eq!(repository.read("c.txt"), "c\n");
    assert_eq!(repository.read("file.txt"), "dirty worktree\n");
    assert_eq!(
        repository.git(&["status", "--porcelain"]),
        "M file.txt\nA  staged.txt"
    );

    // A message rejected by policy changes nothing, and one commit cannot be squashed.
    let before = repository.head();
    let error = changes
        .squash(
            &repo,
            SquashRequest {
                count: 2,
                input: input("badword squash", None, false),
                settings: settings(vec!["badword"], ""),
                allow_forbidden: false,
            },
        )
        .await
        .expect_err("forbidden squash message");
    assert!(
        matches!(error, GitError::ForbiddenMessage { .. }),
        "{error:?}"
    );
    assert_eq!(repository.head(), before);
    let error = changes
        .squash(
            &repo,
            SquashRequest {
                count: 1,
                input: input("no squash", None, false),
                settings: settings(vec![], ""),
                allow_forbidden: false,
            },
        )
        .await
        .expect_err("one commit cannot be squashed");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
    let error = changes
        .squash(
            &repo,
            SquashRequest {
                count: 100,
                input: input("too many", None, false),
                settings: settings(vec![], ""),
                allow_forbidden: false,
            },
        )
        .await
        .expect_err("more commits than the history");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
    assert_eq!(repository.head(), before);
}

#[tokio::test]
async fn squash_can_combine_the_whole_history_into_a_root_commit() {
    let repository = Repository::init();
    repository.write("second.txt", "second\n");
    repository.git(&["add", "-A"]);
    repository.git(&["commit", "-q", "-m", "second"]);
    let tree = repository.git(&["rev-parse", "HEAD^{tree}"]);
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    let squashed = changes
        .squash(
            &repo,
            SquashRequest {
                count: 2,
                input: input("root squash", None, false),
                settings: settings(vec![], ""),
                allow_forbidden: false,
            },
        )
        .await
        .expect("squash the whole history");
    assert_eq!(repository.head(), squashed.commit.as_str());
    assert_eq!(repository.git(&["rev-list", "--count", "HEAD"]), "1");
    assert!(repository.git_fails(&["rev-parse", "--verify", "HEAD^"]));
    assert_eq!(repository.git(&["rev-parse", "HEAD^{tree}"]), tree);
    assert_eq!(repository.read("file.txt"), "initial\n");
    assert_eq!(repository.read("second.txt"), "second\n");
}

#[tokio::test]
async fn cherry_pick_revert_and_reset_apply_resolved_revisions() {
    let repository = Repository::init();
    repository.git(&["switch", "-q", "-c", "side"]);
    repository.write("side.txt", "side\n");
    repository.git(&["add", "-A"]);
    repository.git(&["commit", "-q", "-m", "side change"]);
    let side = repository.head();
    repository.git(&["switch", "-q", "main"]);
    repository.write("main.txt", "main\n");
    repository.git(&["add", "-A"]);
    repository.git(&["commit", "-q", "-m", "main change"]);
    let main = repository.head();

    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();

    let picked = changes
        .cherry_pick(&repo, CherryPickRequest::new(&side))
        .await
        .expect("cherry-pick the side commit");
    assert!(!picked.conflict, "{:?}", picked.output);
    assert_eq!(repository.read("side.txt"), "side\n");
    assert_eq!(repository.git(&["log", "-1", "--format=%s"]), "side change");
    let picked_head = repository.head();

    let reverted = changes
        .revert(&repo, RevertRequest::new(picked_head.as_str()))
        .await
        .expect("revert the picked commit");
    assert!(!reverted.conflict, "{:?}", reverted.output);
    assert!(!repository.path("side.txt").exists());
    assert_eq!(repository.read("main.txt"), "main\n");
    assert!(repository
        .git(&["log", "-1", "--format=%s"])
        .starts_with("Revert"));
    let reverted_head = repository.head();
    assert_eq!(
        repository.git(&["rev-parse", "HEAD^{tree}"]),
        repository.git(&["rev-parse", &format!("{main}^{{tree}}")])
    );

    // A follow-up commit gives the reset modes something to move.
    repository.write("extra.txt", "extra\n");
    repository.git(&["add", "-A"]);
    repository.git(&["commit", "-q", "-m", "extra work"]);
    let extra_head = repository.head();

    // Reset accepts a resolved revision expression and each mode moves the
    // index and working tree as documented.
    let soft = changes
        .reset(&repo, ResetRequest::new("HEAD~1", ResetMode::Soft))
        .await
        .expect("soft reset");
    assert_eq!(soft.head.as_str(), reverted_head);
    assert_eq!(repository.head(), reverted_head);
    assert_eq!(repository.read("extra.txt"), "extra\n");
    assert_eq!(
        repository.git(&["status", "--porcelain"]),
        "A  extra.txt",
        "soft reset stages the difference and keeps the working file"
    );

    let hard = changes
        .reset(
            &repo,
            ResetRequest::new(extra_head.as_str(), ResetMode::Hard),
        )
        .await
        .expect("hard reset");
    assert_eq!(hard.head.as_str(), extra_head);
    assert_eq!(repository.git(&["status", "--porcelain"]), "");
    assert_eq!(repository.read("extra.txt"), "extra\n");

    let mixed = changes
        .reset(
            &repo,
            ResetRequest::new(reverted_head.as_str(), ResetMode::Mixed),
        )
        .await
        .expect("mixed reset");
    assert_eq!(mixed.head.as_str(), reverted_head);
    assert_eq!(
        repository.git(&["status", "--porcelain"]),
        "?? extra.txt",
        "mixed reset keeps the working file as an untracked addition"
    );

    let error = changes
        .cherry_pick(&repo, CherryPickRequest::new("--output=outside"))
        .await
        .expect_err("option-like revision");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
    let error = changes
        .revert(&repo, RevertRequest::new("missing-ref"))
        .await
        .expect_err("unknown revision");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
}

#[tokio::test]
async fn cherry_pick_and_revert_return_a_stopped_conflict() {
    let repository = Repository::init();
    repository.git(&["switch", "-q", "-c", "side"]);
    repository.write("file.txt", "side\n");
    repository.git(&["commit", "-q", "-am", "side"]);
    let side = repository.head();
    repository.git(&["switch", "-q", "main"]);
    repository.write("file.txt", "main\n");
    repository.git(&["commit", "-q", "-am", "main"]);

    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    let picked = changes
        .cherry_pick(&repo, CherryPickRequest::new(&side))
        .await
        .expect("conflicting cherry-pick is an outcome");
    assert!(picked.conflict, "{:?}", picked.output);
    assert!(repository.path(".git/CHERRY_PICK_HEAD").exists());
    git_at(&repository.root, &["cherry-pick", "--abort"]);

    repository.write("file.txt", "main again\n");
    repository.git(&["commit", "-q", "-am", "main again"]);
    let conflict_commit = repository.head();
    repository.git(&["switch", "-q", "side"]);
    repository.write("file.txt", "side again\n");
    repository.git(&["commit", "-q", "-am", "side again"]);
    repository.git(&["switch", "-q", "main"]);
    // Reverting the side commit onto the diverged main conflicts on file.txt.
    let reverted = changes
        .revert(&repo, RevertRequest::new(side.as_str()))
        .await
        .expect("conflicting revert is an outcome");
    assert!(reverted.conflict, "{:?}", reverted.output);
    assert!(repository.path(".git/REVERT_HEAD").exists());
    git_at(&repository.root, &["revert", "--abort"]);
    assert_eq!(repository.head(), conflict_commit);
}

#[tokio::test]
async fn branch_rename_moves_refs_and_refuses_busy_or_existing_targets() {
    let repository = Repository::init();
    repository.git(&["branch", "topic", "main"]);
    let head = repository.head();
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();

    let renamed = changes
        .branch(&repo, BranchAction::rename("topic", "renamed"))
        .await
        .expect("rename another branch");
    assert!(matches!(
        renamed,
        BranchOutcome::Renamed { ref from, ref to } if from == "topic" && to == "renamed"
    ));
    assert!(repository.git_fails(&["rev-parse", "--verify", "refs/heads/topic"]));
    assert_eq!(repository.git(&["rev-parse", "refs/heads/renamed"]), head);

    changes
        .branch(&repo, BranchAction::rename("main", "trunk"))
        .await
        .expect("rename the checked out branch");
    assert_eq!(
        repository.git(&["symbolic-ref", "--short", "HEAD"]),
        "trunk"
    );
    assert_eq!(repository.head(), head);

    let error = changes
        .branch(&repo, BranchAction::rename("renamed", "trunk"))
        .await
        .expect_err("target branch already exists");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
    let error = changes
        .branch(&repo, BranchAction::rename("missing", "other"))
        .await
        .expect_err("missing source branch");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
    let error = changes
        .branch(&repo, BranchAction::rename("renamed", "bad name"))
        .await
        .expect_err("invalid target branch name");
    assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");

    let linked = repository.sibling("linked-rename");
    git_at(
        &repository.root,
        &[
            "worktree",
            "add",
            "-q",
            linked.to_str().expect("linked path"),
            "-b",
            "busy",
        ],
    );
    let error = changes
        .branch(&repo, BranchAction::rename("busy", "moved"))
        .await
        .expect_err("branch checked out in another worktree");
    assert!(matches!(error, GitError::BranchInUse { .. }), "{error:?}");
    assert_eq!(
        repository.git(&["symbolic-ref", "--short", "HEAD"]),
        "trunk"
    );
}

#[tokio::test]
async fn internal_refs_update_delete_and_delete_prefix_under_refs_plangent() {
    let repository = Repository::init();
    let first = repository.head();
    repository.write("second.txt", "second\n");
    repository.git(&["add", "-A"]);
    repository.git(&["commit", "-q", "-m", "second"]);
    let second = repository.head();

    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();

    let alt_one = "refs/plangent/iterative/task-1/alt-1";
    let alt_two = "refs/plangent/iterative/task-1/alt-2";
    let nested = "refs/plangent/iterative/task-1/nested/alt-3";
    let other_task = "refs/plangent/iterative/task-10/alt-1";

    changes
        .update_internal_ref(
            &repo,
            InternalRefAction::update(alt_one, CommitId::new(&first).expect("commit id")),
        )
        .await
        .expect("create internal reference");
    assert_eq!(repository.git(&["rev-parse", alt_one]), first);

    changes
        .update_internal_ref(
            &repo,
            InternalRefAction::update(alt_one, CommitId::new(&second).expect("commit id")),
        )
        .await
        .expect("move internal reference");
    assert_eq!(repository.git(&["rev-parse", alt_one]), second);
    assert_eq!(
        repository.git(&[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads",
            "refs/tags"
        ]),
        "refs/heads/main",
        "internal refs never appear as branches or tags"
    );

    for (name, target) in [
        (alt_two, first.as_str()),
        (nested, second.as_str()),
        (other_task, first.as_str()),
    ] {
        changes
            .update_internal_ref(
                &repo,
                InternalRefAction::update(name, CommitId::new(target).expect("commit id")),
            )
            .await
            .expect("create another internal reference");
    }

    changes
        .update_internal_ref(&repo, InternalRefAction::delete(alt_one))
        .await
        .expect("delete one internal reference");
    assert!(repository.git_fails(&["rev-parse", "--verify", alt_one]));
    changes
        .update_internal_ref(&repo, InternalRefAction::delete(alt_one))
        .await
        .expect("deleting a missing internal reference is accepted");

    changes
        .update_internal_ref(
            &repo,
            InternalRefAction::delete_prefix("refs/plangent/iterative/task-1/"),
        )
        .await
        .expect("delete the task namespace");
    assert!(repository.git_fails(&["rev-parse", "--verify", alt_two]));
    assert!(repository.git_fails(&["rev-parse", "--verify", nested]));
    assert_eq!(repository.git(&["rev-parse", other_task]), first);
    assert_eq!(repository.git(&["rev-parse", "refs/heads/main"]), second);

    let alt_four = "refs/plangent/iterative/task-1/alt-4";
    changes
        .update_internal_ref(
            &repo,
            InternalRefAction::update(alt_four, CommitId::new(&first).expect("commit id")),
        )
        .await
        .expect("recreate a reference under the task");
    changes
        .update_internal_ref(
            &repo,
            InternalRefAction::delete_prefix("refs/plangent/iterative/task-1"),
        )
        .await
        .expect("prefix without a trailing slash names the same namespace");
    assert!(repository.git_fails(&["rev-parse", "--verify", alt_four]));
    assert_eq!(repository.git(&["rev-parse", other_task]), first);
}

#[tokio::test]
async fn internal_refs_refuse_names_outside_refs_plangent() {
    let repository = Repository::init();
    let head = repository.head();
    let git = Git::default();
    let changes = git.changes(context());
    let repo = repository.repo();
    let target = CommitId::new(&head).expect("commit id");

    let invalid_names = [
        "",
        "refs/heads/main",
        "refs/tags/v1",
        "refs/remotes/origin/main",
        "refs/plangent",
        "refs/plangent/",
        "refs/plangent/./alt",
        "refs/plangent/../heads/main",
        "refs/plangent/iterative/../../heads/main",
        "refs/plangent//alt",
        "refs/plangent/iterative//alt",
        "refs/plangent/iterative/task/alt/",
        "refs/plangent/iterative/task/alt\n",
        "refs/plangent/iterative/task/alt\0",
        "refs/plangent/iterative/task/alt*",
        "refs/plangent/iterative/task/alt.lock",
    ];
    for name in invalid_names {
        for action in [
            InternalRefAction::update(name.to_owned(), target.clone()),
            InternalRefAction::delete(name.to_owned()),
        ] {
            let error = changes
                .update_internal_ref(&repo, action)
                .await
                .expect_err("refuse an invalid internal reference");
            assert!(
                matches!(error, GitError::InvalidInput { .. }),
                "{name:?}: {error:?}"
            );
        }
    }

    let invalid_prefixes = [
        "",
        "refs/heads/",
        "refs/heads/main/",
        "refs/tags/v1/",
        "refs/plangent",
        "refs/plangent/",
        "refs/plangent//",
        "refs/plangent/iterative//",
        "refs/plangent/../heads/",
        "refs/plangent/iterative/../heads/",
        "refs/plangent/iterative/task\n/",
        "refs/plangent/iterative/task*",
    ];
    for prefix in invalid_prefixes {
        let error = changes
            .update_internal_ref(&repo, InternalRefAction::delete_prefix(prefix))
            .await
            .expect_err("refuse an invalid internal reference prefix");
        assert!(
            matches!(error, GitError::InvalidInput { .. }),
            "{prefix:?}: {error:?}"
        );
    }

    assert_eq!(repository.git(&["rev-parse", "refs/heads/main"]), head);
    assert!(repository.git_fails(&["rev-parse", "--verify", "refs/tags/v1"]));
    assert_eq!(
        repository.git(&["for-each-ref", "--format=%(refname)", "refs/plangent"]),
        ""
    );
}
