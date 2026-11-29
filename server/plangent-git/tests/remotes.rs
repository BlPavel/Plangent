//! Git transport and remote-address normalization on temporary repositories.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use plangent_git::contract::{
    CloneRequest, FetchRequest, GitContext, GitError, PullRequest, PushRequest, RefPair, RefQuery,
    RemoteRefsQuery, RepoPath, Revision,
};
use plangent_git::{Git, Remotes, Repository};

const MAIN: &str = "main";

struct Fixture {
    directory: tempfile::TempDir,
    remote: PathBuf,
    source: PathBuf,
}

impl Fixture {
    /// A bare remote and a source checkout that already has one pushed commit.
    fn new() -> Self {
        let directory = tempfile::TempDir::new().expect("temp directory");
        let remote = directory.path().join("origin.git");
        let bare = remote.to_str().expect("UTF-8 remote path");
        git_at(directory.path(), &["init", "--bare", "-q", bare]);
        git_at(&remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);

        let source = directory.path().join("source");
        std::fs::create_dir_all(&source).expect("source folder");
        git_at(&source, &["init", "-q", "-b", MAIN]);
        configure(&source);
        std::fs::write(source.join("file.txt"), "initial\n").expect("file");
        git_at(&source, &["add", "-A"]);
        git_at(&source, &["commit", "-q", "-m", "initial"]);
        git_at(&source, &["remote", "add", "origin", bare]);
        Self {
            directory,
            remote,
            source,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn remote_str(&self) -> &str {
        self.remote.to_str().expect("UTF-8 remote path")
    }
}

fn configure(root: &Path) {
    git_at(root, &["config", "core.autocrlf", "false"]);
    git_at(root, &["config", "user.name", "Plangent Test"]);
    git_at(root, &["config", "user.email", "test@example.com"]);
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

fn context() -> GitContext {
    GitContext::new().with_timeout(Duration::from_secs(120))
}

fn repo(path: &Path) -> RepoPath {
    RepoPath::from_verified(path)
}

fn revision(value: &str) -> Revision {
    Revision::new(value).expect("valid revision")
}

fn commit(root: &Path, file: &str, content: &str, message: &str) {
    std::fs::write(root.join(file), content).expect("write file");
    git_at(root, &["add", "-A"]);
    git_at(root, &["commit", "-q", "-m", message]);
}

#[test]
fn normalizes_supported_remote_addresses_and_hides_credentials() {
    let git = Git::default();
    let remotes = git.remotes(context());

    let scp = remotes
        .parse_url("git@git.example:group/sub/repo.git")
        .expect("scp address");
    assert_eq!(scp.host, "git.example");
    assert_eq!(scp.port, None);
    assert_eq!(scp.project_path, "group/sub/repo");
    assert_eq!(scp.normalized, "git.example/group/sub/repo");
    assert_eq!(scp.public, "git@git.example:group/sub/repo.git");

    let ssh = remotes
        .parse_url("ssh://git@git.example:2222/group/repo.git")
        .expect("ssh address");
    assert_eq!(ssh.host, "git.example");
    assert_eq!(ssh.port, Some(2222));
    assert_eq!(ssh.project_path, "group/repo");
    assert_eq!(ssh.normalized, "git.example:2222/group/repo");
    assert_eq!(ssh.public, "ssh://git@git.example:2222/group/repo.git");

    let https = remotes
        .parse_url("https://user:secret@git.example/group/repo.git")
        .expect("https address");
    assert_eq!(https.normalized, "git.example/group/repo");
    assert_eq!(https.public, "https://git.example/group/repo.git");
    assert!(!https.public.contains("secret"), "{:?}", https.public);

    let ipv6 = remotes
        .parse_url("ssh://git@[::1]:2222/group/repo.git")
        .expect("IPv6 address");
    assert_eq!(ipv6.host, "[::1]");
    assert_eq!(ipv6.normalized, "[::1]:2222/group/repo");

    let encoded = remotes
        .parse_url("https://git.example/group/repo%20name.git")
        .expect("percent-encoded address");
    assert_eq!(encoded.project_path, "group/repo name");

    for invalid in [
        "ext::command",
        "C:\\repo",
        "git://git.example/group/repo.git",
        "https://git.example",
        "git@git.example:group/../repo",
        "https://user:secret@git.example/group//repo",
        "",
        "line\nbreak",
    ] {
        assert!(
            remotes.parse_url(invalid).is_err(),
            "{invalid:?} must be rejected"
        );
    }

    assert!(remotes.same_url(
        "git@git.example:group/repo.git",
        "https://git.example/group/repo"
    ));
    assert!(!remotes.same_url(
        "git@git.example:group/repo.git",
        "https://other.example/group/repo"
    ));
    assert!(remotes.same_url("local/repo/", "local/repo"));
}

#[tokio::test]
async fn clone_fetch_prune_and_pull_follow_the_remote() {
    let fixture = Fixture::new();
    let git = Git::default();
    let remotes = git.remotes(context());
    let source = repo(&fixture.source);

    let initial = git_at(&fixture.source, &["rev-parse", "HEAD"]);
    let pushed = remotes
        .push(&source, PushRequest::current_branch())
        .await
        .expect("publish the initial branch");
    assert_eq!(pushed.upstream.as_deref(), Some("origin/main"));

    let destination = fixture.path("clone");
    let info = remotes
        .clone(CloneRequest::new(fixture.remote_str(), &destination))
        .await
        .expect("clone");
    assert_eq!(
        std::fs::canonicalize(&info.root).expect("canonical root"),
        std::fs::canonicalize(&destination).expect("canonical destination")
    );
    let origin = remotes.origin(&repo(&destination)).await.expect("origin");
    assert!(origin.is_some(), "a clone has an origin");

    git_at(&fixture.source, &["switch", "-q", "-c", "release"]);
    commit(&fixture.source, "release.txt", "release\n", "release");
    remotes
        .push(&source, PushRequest::branch("release"))
        .await
        .expect("publish the release branch");

    let clone = repo(&destination);
    remotes
        .fetch(&clone, FetchRequest::default())
        .await
        .expect("fetch");
    let reader = git.repository(context());
    let branches = reader
        .refs(&clone, RefQuery::remote_branches())
        .await
        .expect("remote branches");
    assert!(
        branches
            .iter()
            .any(|branch| branch.name == "origin/release"),
        "{branches:?}"
    );

    git_at(&fixture.source, &["push", "origin", "--delete", "release"]);
    remotes
        .fetch(&clone, FetchRequest::default())
        .await
        .expect("fetch after deletion");
    let branches = reader
        .refs(&clone, RefQuery::remote_branches())
        .await
        .expect("remote branches");
    assert!(
        !branches
            .iter()
            .any(|branch| branch.name == "origin/release"),
        "prune must drop the deleted branch: {branches:?}"
    );

    git_at(&fixture.source, &["switch", "-q", MAIN]);
    commit(&fixture.source, "next.txt", "next\n", "next");
    git_at(&fixture.source, &["push", "origin", MAIN]);
    let pulled = remotes
        .pull(&clone, PullRequest::fast_forward())
        .await
        .expect("fast-forward pull");
    assert!(!pulled.conflict);
    assert_eq!(
        git_at(&destination, &["rev-parse", "HEAD"]),
        git_at(&fixture.source, &["rev-parse", "HEAD"])
    );

    // The remote advanced; a local commit makes the branches diverge.
    configure(&destination);
    commit(&destination, "local.txt", "local\n", "local");
    commit(&fixture.source, "remote.txt", "remote\n", "remote");
    git_at(&fixture.source, &["push", "origin", MAIN]);
    let error = remotes
        .pull(&clone, PullRequest::fast_forward())
        .await
        .expect_err("diverged fast-forward");
    assert!(matches!(error, GitError::Diverged { .. }), "{error:?}");

    let rebased = remotes
        .pull(&clone, PullRequest::rebase())
        .await
        .expect("rebase pull");
    assert!(!rebased.conflict);
    git_at(
        &destination,
        &["merge-base", "--is-ancestor", "origin/main", "HEAD"],
    );
    assert_eq!(
        git_at(&destination, &["rev-list", "--count", "origin/main..HEAD"]),
        "1"
    );

    // An unstaged change stops a rebase pull; the aborted pull leaves the folder
    // as it was.
    std::fs::write(destination.join("local.txt"), "changed\n").expect("changed file");
    let error = remotes
        .pull(&clone, PullRequest::rebase())
        .await
        .expect_err("pull with unstaged changes");
    assert!(matches!(error, GitError::RebaseFailed { .. }), "{error:?}");
    assert_eq!(
        std::fs::read_to_string(destination.join("local.txt")).expect("local file"),
        "changed\n"
    );
    assert!(!destination.join(".git/rebase-merge").exists());
    git_at(&destination, &["checkout", "--", "local.txt"]);

    assert_ne!(initial, git_at(&destination, &["rev-parse", "HEAD"]));
}

#[tokio::test]
async fn pull_refuses_an_unfinished_operation_under_the_checkout_lock() {
    let fixture = Fixture::new();
    let git = Git::default();
    let remotes = git.remotes(context());
    let source = repo(&fixture.source);
    remotes
        .push(&source, PushRequest::current_branch())
        .await
        .expect("publish the initial branch");

    let destination = fixture.path("clone");
    remotes
        .clone(CloneRequest::new(fixture.remote_str(), &destination))
        .await
        .expect("clone");
    configure(&destination);
    let clone = repo(&destination);

    // The developer's merge stopped on a conflict; a pull must not write over it.
    git_at(&destination, &["switch", "-q", "-c", "feature"]);
    commit(&destination, "file.txt", "feature\n", "feature");
    git_at(&destination, &["switch", "-q", MAIN]);
    commit(&destination, "file.txt", "main\n", "main");
    assert!(git_fails(&destination, &["merge", "feature"]));

    let error = remotes
        .pull(&clone, PullRequest::fast_forward())
        .await
        .expect_err("pull during a merge");
    assert!(
        matches!(error, GitError::OperationInProgress { .. }),
        "{error:?}"
    );
    git_at(&destination, &["merge", "--abort"]);
}

#[tokio::test]
async fn push_sets_upstream_publishes_under_the_branch_name_and_rejects_a_stale_lease() {
    let fixture = Fixture::new();
    let git = Git::default();
    let remotes = git.remotes(context());
    let source = repo(&fixture.source);
    remotes
        .push(&source, PushRequest::current_branch())
        .await
        .expect("publish main");

    let destination = fixture.path("clone");
    remotes
        .clone(CloneRequest::new(fixture.remote_str(), &destination))
        .await
        .expect("clone");
    configure(&destination);
    let clone = repo(&destination);

    // A new branch without upstream is published under its own name.
    git_at(&destination, &["switch", "-q", "-c", "feature"]);
    let pushed = remotes
        .push(&clone, PushRequest::current_branch())
        .await
        .expect("publish feature");
    assert_eq!(pushed.upstream.as_deref(), Some("origin/feature"));
    assert_eq!(
        git_at(&fixture.remote, &["rev-parse", "refs/heads/feature"]),
        git_at(&destination, &["rev-parse", "HEAD"])
    );

    // A branch tracked under another name is published under its own name and
    // receives its own upstream.
    git_at(&destination, &["switch", "-q", MAIN]);
    git_at(&destination, &["switch", "-q", "-c", "topic"]);
    git_at(
        &destination,
        &["branch", "--set-upstream-to=origin/main", "topic"],
    );
    let pushed = remotes
        .push(&clone, PushRequest::current_branch())
        .await
        .expect("publish topic");
    assert_eq!(pushed.upstream.as_deref(), Some("origin/topic"));
    assert_eq!(
        git_at(&fixture.remote, &["rev-parse", "refs/heads/topic"]),
        git_at(&destination, &["rev-parse", "HEAD"])
    );

    // A tag is published explicitly and never moved by a plain push.
    git_at(&destination, &["tag", "v1"]);
    remotes
        .push(&clone, PushRequest::tag("v1"))
        .await
        .expect("publish tag");
    assert_eq!(
        git_at(&fixture.remote, &["rev-parse", "refs/tags/v1"]),
        git_at(&destination, &["rev-parse", "HEAD"])
    );

    // A second clone moves the remote after this one fetched, so its lease is stale.
    let other = fixture.path("other");
    remotes
        .clone(CloneRequest::new(fixture.remote_str(), &other))
        .await
        .expect("second clone");
    configure(&other);
    git_at(&other, &["switch", "-q", MAIN]);
    commit(&other, "other.txt", "other\n", "other");
    let pushed = remotes
        .push(&repo(&other), PushRequest::current_branch())
        .await
        .expect("publish from the other clone");
    assert_eq!(pushed.upstream.as_deref(), Some("origin/main"));

    git_at(&destination, &["switch", "-q", MAIN]);
    commit(&destination, "local.txt", "local\n", "local");
    let remote_head = git_at(&fixture.remote, &["rev-parse", "refs/heads/main"]);
    let error = remotes
        .push(&clone, PushRequest::current_branch().force_with_lease())
        .await
        .expect_err("stale lease");
    assert!(matches!(error, GitError::Failed { .. }), "{error:?}");
    assert_eq!(
        git_at(&fixture.remote, &["rev-parse", "refs/heads/main"]),
        remote_head,
        "a refused lease must not move the remote branch"
    );
    assert!(git_fails(
        &destination,
        &["merge-base", "--is-ancestor", "HEAD", "origin/main"]
    ));
}

#[tokio::test]
async fn ls_remote_lists_refs_and_published_commits_use_explicit_bounds() {
    let fixture = Fixture::new();
    let git = Git::default();
    let remotes = git.remotes(context());
    let source = repo(&fixture.source);
    let base = git_at(&fixture.source, &["rev-parse", "HEAD"]);
    remotes
        .push(&source, PushRequest::current_branch())
        .await
        .expect("publish main");

    let listed = remotes
        .ls_remote(
            RemoteRefsQuery::repository(source.clone(), None)
                .with_refs(vec!["refs/heads/main".into()]),
        )
        .await
        .expect("ls-remote");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "main");
    assert_eq!(listed[0].reference, "refs/heads/main");
    assert_eq!(listed[0].commit.as_str(), base.as_str());

    let missing = remotes
        .ls_remote(
            RemoteRefsQuery::repository(source.clone(), None)
                .with_refs(vec!["refs/heads/missing".into()]),
        )
        .await
        .expect("missing ref");
    assert!(missing.is_empty(), "{missing:?}");

    let by_url = remotes
        .ls_remote(
            RemoteRefsQuery::url(fixture.remote_str()).with_refs(vec!["refs/heads/main".into()]),
        )
        .await
        .expect("ls-remote by URL");
    assert_eq!(by_url.len(), 1);

    git_at(&fixture.source, &["tag", "release-tag"]);
    remotes
        .push(&source, PushRequest::tag("release-tag"))
        .await
        .expect("publish tag");
    let tags = remotes
        .ls_remote(RemoteRefsQuery::repository(source.clone(), None).tags())
        .await
        .expect("ls-remote tags");
    assert!(
        tags.iter()
            .any(|tag| tag.reference == "refs/tags/release-tag"),
        "{tags:?}"
    );

    commit(&fixture.source, "published.txt", "published\n", "published");
    let published = git_at(&fixture.source, &["rev-parse", "HEAD"]);
    git_at(&fixture.source, &["push", "origin", MAIN]);
    assert!(remotes
        .is_published(&source, RefPair::new(revision(&base), revision(&published)))
        .await
        .expect("published range"));

    commit(&fixture.source, "local.txt", "local\n", "local");
    let local = git_at(&fixture.source, &["rev-parse", "HEAD"]);
    assert!(!remotes
        .is_published(
            &source,
            RefPair::new(revision(&published), revision(&local))
        )
        .await
        .expect("unpublished range"));
}
