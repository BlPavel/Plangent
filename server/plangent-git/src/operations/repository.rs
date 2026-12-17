//! Repository reads and the local exclude file.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::contract::{
    ChangeKind, Coauthor, CommitId, CommitInfo, Diff, DiffFile, DiffQuery, DiffRange,
    ExcludeUpdate, FileQuery, GitContext, GitError, GitOutput, GitRef, GitResult, HistoryQuery,
    RefInfo, RefKind, RefPair, RefQuery, RepositoryInfo, RepositoryStatus, RepositorySummary,
    Revision, RevisionFile, SearchMatch, SearchQuery, SearchStream, StatusEntry, TreeSnapshot,
    UpstreamStatus,
};
use crate::operations::locks::LockManager;
use crate::operations::process::{
    classify_failure, run_git_read, run_git_read_output, run_git_read_with_env,
    terminate_process_tree,
};

/// Git knows the empty tree in every repository, even when it is not stored.
const EMPTY_TREE_SHA1: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const EMPTY_TREE_SHA256: &str = "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321";

/// Bounded queue between the Git search process and its consumer.
const SEARCH_QUEUE: usize = 128;
/// Longest single search record held before Git is asked to stop.
const SEARCH_RECORD_LIMIT: usize = 2 * 1024 * 1024;
/// Diagnostic part of the search error stream kept for a failure.
const SEARCH_STDERR_LIMIT: usize = 8 * 1024;

const CACHED_DIRECTORIES: &[&str] = &["node_modules", "dist", "build", "coverage", ".venv"];

fn trim(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

fn io_error(error: std::io::Error) -> GitError {
    GitError::Io {
        message: error.to_string(),
    }
}

/// Reads the process output of a failed command as a repository error when Git
/// reports that the folder is not a repository.
pub(crate) fn repository_error(error: GitError) -> GitError {
    if let GitError::Failed { output, .. } = &error {
        if output.to_lowercase().contains("not a git repository") {
            return GitError::NotRepository;
        }
    }
    error
}

async fn git_read(root: &Path, args: &[&str], context: &GitContext) -> GitResult<GitOutput> {
    run_git_read(root, args, None, context)
        .await
        .map_err(repository_error)
}

/// Command output, `None` when Git exits because the value is absent.
async fn optional_git_read(
    root: &Path,
    args: &[&str],
    context: &GitContext,
) -> GitResult<Option<GitOutput>> {
    match git_read(root, args, context).await {
        Ok(output) => Ok(Some(output)),
        Err(GitError::Failed { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

fn first_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned()
}

async fn canonical_or_absolute(path: &Path) -> GitResult<PathBuf> {
    match tokio::fs::canonicalize(path).await {
        Ok(path) => Ok(path),
        Err(_) => std::path::absolute(path).map_err(io_error),
    }
}

pub(crate) async fn discover(
    path: &Path,
    context: &GitContext,
) -> GitResult<Option<RepositoryInfo>> {
    // One Git invocation reports the root and both directories; reads happen on
    // every repository-backed screen, so the extra process is noticeable on Windows.
    let output = match run_git_read(
        path,
        &[
            "rev-parse",
            "--show-toplevel",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ],
        None,
        context,
    )
    .await
    {
        Ok(output) => output,
        // Git reports a folder outside any repository as a normal failure.
        Err(GitError::Failed { .. }) => return Ok(None),
        Err(error) => return Err(error),
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines();
    let top = lines.next().unwrap_or_default().trim();
    if top.is_empty() {
        return Ok(None);
    }
    let git_dir = lines.next().unwrap_or_default().trim();
    let common_dir = lines.next().unwrap_or_default().trim();
    if git_dir.is_empty() || common_dir.is_empty() {
        return Err(GitError::Io {
            message: "Git did not report its directories".into(),
        });
    }
    let canonical_root = canonical_or_absolute(Path::new(top)).await?;
    let canonical_path = canonical_or_absolute(path).await?;
    if canonical_root != canonical_path {
        return Ok(None);
    }
    Ok(Some(RepositoryInfo {
        root: canonical_root,
        git_dir: canonical_or_absolute(Path::new(git_dir)).await?,
        common_dir: canonical_or_absolute(Path::new(common_dir)).await?,
    }))
}

pub(crate) async fn status(root: &Path, context: &GitContext) -> GitResult<RepositoryStatus> {
    let branch = optional_git_read(
        root,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
        context,
    )
    .await?
    .map(|output| trim(&output.stdout))
    .filter(|branch| !branch.is_empty());
    let head = optional_git_read(root, &["rev-parse", "--verify", "--quiet", "HEAD"], context)
        .await?
        .and_then(|output| CommitId::new(first_line(&output.stdout)).ok());

    let upstream = match (&branch, &head) {
        (Some(_), Some(_)) => match optional_git_read(
            root,
            &[
                "rev-parse",
                "--abbrev-ref",
                "--symbolic-full-name",
                "@{upstream}",
            ],
            context,
        )
        .await?
        {
            Some(output) => {
                let reference = trim(&output.stdout);
                if reference.is_empty() {
                    None
                } else {
                    let counts = optional_git_read(
                        root,
                        &[
                            "rev-list",
                            "--left-right",
                            "--count",
                            "HEAD...@{upstream}",
                            "--",
                        ],
                        context,
                    )
                    .await?
                    .map(|output| trim(&output.stdout))
                    .unwrap_or_default();
                    let mut values = counts.split_whitespace();
                    Some(UpstreamStatus {
                        reference,
                        ahead: values
                            .next()
                            .and_then(|value| value.parse().ok())
                            .unwrap_or(0),
                        behind: values
                            .next()
                            .and_then(|value| value.parse().ok())
                            .unwrap_or(0),
                    })
                }
            }
            None => None,
        },
        _ => None,
    };

    let detached_branches = match &head {
        Some(head) => match git_read(
            root,
            &[
                "for-each-ref",
                "--contains",
                head.as_str(),
                "--format=%(refname:short)",
                "refs/heads/",
            ],
            context,
        )
        .await
        {
            Ok(output) => String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect(),
            Err(GitError::Failed { .. }) => Vec::new(),
            Err(error) => return Err(error),
        },
        None => Vec::new(),
    };

    let changes = changes(root, context).await?;

    Ok(RepositoryStatus {
        head: head.clone(),
        unborn: head.is_none(),
        detached: branch.is_none() && head.is_some(),
        branch,
        upstream,
        detached_branches,
        changes,
    })
}

fn parse_track(track: &str) -> (u32, u32) {
    let mut ahead = 0;
    let mut behind = 0;
    for part in track.split(',') {
        let mut words = part.split_whitespace();
        let label = words.next();
        let value = words.next().and_then(|value| value.parse::<u32>().ok());
        match (label, value) {
            (Some("ahead"), Some(value)) => ahead = value,
            (Some("behind"), Some(value)) => behind = value,
            _ => {}
        }
    }
    (ahead, behind)
}

/// Reads HEAD, tracking and HEAD's message without scanning the working tree.
///
/// The common attached-branch path asks `for-each-ref` for local branch
/// metadata and reads the message in parallel. Detached and unborn checkouts
/// fall back to the full status read so their special states stay exact.
pub(crate) async fn summary(root: &Path, context: &GitContext) -> GitResult<RepositorySummary> {
    let branches = git_read(
        root,
        &[
            "for-each-ref",
            "--format=%(HEAD)%00%(refname:short)%00%(objectname)%00%(upstream:short)%00%(upstream:track,nobracket)",
            "refs/heads",
        ],
        context,
    );
    let contains = git_read(
        root,
        &[
            "for-each-ref",
            "--contains",
            "HEAD",
            "--format=%(refname:short)",
            "refs/heads/",
        ],
        context,
    );
    let message = git_read(root, &["log", "-1", "--format=%B", "HEAD", "--"], context);
    let (branches, contains, message) = tokio::join!(branches, contains, message);
    let branches = branches?;

    let mut attached = None;
    for line in String::from_utf8_lossy(&branches.stdout).lines() {
        let fields: Vec<&str> = line.split('\0').collect();
        if fields.len() < 5 || fields[0].trim() != "*" {
            continue;
        }
        let branch = fields[1].trim();
        if branch.is_empty() {
            continue;
        }
        let head = CommitId::new(fields[2].trim().to_owned())?;
        let upstream_ref = fields[3].trim();
        let track = fields[4].trim();
        let upstream = if upstream_ref.is_empty() || track == "gone" {
            None
        } else {
            let (ahead, behind) = parse_track(track);
            Some(UpstreamStatus {
                reference: upstream_ref.to_owned(),
                ahead,
                behind,
            })
        };
        attached = Some((branch.to_owned(), head, upstream));
        break;
    }
    if let Some((branch, head, upstream)) = attached {
        let detached_branches = match contains {
            Ok(output) => String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect(),
            Err(GitError::Failed { .. }) => Vec::new(),
            Err(error) => return Err(error),
        };
        let message = match message {
            Ok(output) => Some(
                String::from_utf8_lossy(&output.stdout)
                    .trim_end()
                    .to_owned(),
            ),
            Err(GitError::Failed { .. }) => None,
            Err(error) => return Err(error),
        };
        return Ok(RepositorySummary {
            head: Some(head),
            branch: Some(branch),
            detached: false,
            unborn: false,
            upstream,
            detached_branches,
            message,
        });
    }

    let status = status(root, context).await?;
    let message = match &status.head {
        Some(head) => Some(commit_message(root, head, context).await?),
        None => None,
    };
    Ok(RepositorySummary {
        head: status.head,
        branch: status.branch,
        detached: status.detached,
        unborn: status.unborn,
        upstream: status.upstream,
        detached_branches: status.detached_branches,
        message,
    })
}

/// Reads the index and working tree entries only. Code browsing calls this
/// while the agent is changing files, so it avoids the separate branch,
/// upstream and detached-ref commands of [`status`].
pub(crate) async fn changes(root: &Path, context: &GitContext) -> GitResult<Vec<StatusEntry>> {
    let output = git_read(
        root,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--",
        ],
        context,
    )
    .await?;
    parse_status(&output.stdout)
}

/// Parses `git status --porcelain=v2 -z` records.
pub(crate) fn parse_status(output: &[u8]) -> GitResult<Vec<StatusEntry>> {
    let mut entries = Vec::new();
    let mut records = output.split(|byte| *byte == 0);
    while let Some(record) = records.next() {
        if record.is_empty() {
            continue;
        }
        match record[0] {
            b'?' => {
                entries.push(StatusEntry {
                    path: path_from_bytes(&record[2..]),
                    original_path: None,
                    status: ChangeKind::Untracked,
                    index_status: '?',
                    worktree_status: '?',
                });
            }
            b'!' | b'#' => {}
            b'1' | b'2' | b'u' => {
                let fields = match record[0] {
                    b'1' => 8,
                    b'2' => 9,
                    _ => 10,
                };
                let mut offset = 0;
                let mut complete = true;
                for _ in 0..fields {
                    match record[offset..].iter().position(|byte| *byte == b' ') {
                        Some(position) => offset += position + 1,
                        None => {
                            complete = false;
                            break;
                        }
                    }
                }
                if !complete {
                    return Err(GitError::invalid_input("Invalid git status record"));
                }
                let xy_start = record
                    .iter()
                    .position(|byte| *byte == b' ')
                    .ok_or_else(|| GitError::invalid_input("Invalid git status record"))?
                    + 1;
                if record.len() < xy_start + 2 {
                    return Err(GitError::invalid_input("Invalid git status record"));
                }
                let index_status = record[xy_start] as char;
                let worktree_status = record[xy_start + 1] as char;
                let status = if record[0] == b'u' {
                    ChangeKind::Unmerged
                } else {
                    let pair = [index_status, worktree_status];
                    if pair.contains(&'R') {
                        ChangeKind::Renamed
                    } else if pair.contains(&'C') {
                        ChangeKind::Copied
                    } else if pair.contains(&'D') {
                        ChangeKind::Deleted
                    } else if pair.contains(&'A') {
                        ChangeKind::Added
                    } else {
                        ChangeKind::Modified
                    }
                };
                let path = path_from_bytes(&record[offset..]);
                let original_path = if record[0] == b'2' {
                    records.next().map(path_from_bytes)
                } else {
                    None
                };
                entries.push(StatusEntry {
                    path,
                    original_path,
                    status,
                    index_status,
                    worktree_status,
                });
            }
            _ => return Err(GitError::invalid_input("Invalid git status record")),
        }
    }
    Ok(entries)
}

fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

pub(crate) async fn refs(
    root: &Path,
    query: RefQuery,
    context: &GitContext,
) -> GitResult<Vec<RefInfo>> {
    let (pattern, expected) = match &query {
        RefQuery::LocalBranches => ("refs/heads/".to_owned(), Some(RefKind::LocalBranch)),
        RefQuery::RemoteBranches { remote } => match remote {
            Some(remote) => {
                if remote.is_empty()
                    || remote.contains("..")
                    || remote.starts_with('-')
                    || remote.chars().any(|character| {
                        character.is_whitespace() || character == '/' || character == '\0'
                    })
                {
                    return Err(GitError::invalid_input(format!("Invalid remote: {remote}")));
                }
                (
                    format!("refs/remotes/{remote}/"),
                    Some(RefKind::RemoteBranch),
                )
            }
            None => ("refs/remotes/".to_owned(), Some(RefKind::RemoteBranch)),
        },
        RefQuery::Tags => ("refs/tags/".to_owned(), Some(RefKind::Tag)),
        RefQuery::All => ("refs/heads/".to_owned(), None),
    };
    let mut args = vec!["for-each-ref", "--format=%(refname)%09%(objectname)"];
    match &query {
        RefQuery::All => {
            args.push("refs/heads/");
            args.push("refs/remotes/");
            args.push("refs/tags/");
        }
        _ => args.push(&pattern),
    }
    let output = git_read(root, &args, context).await?;

    let mut result = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        let Some((reference, object)) = line.split_once('\t') else {
            continue;
        };
        if reference.ends_with("/HEAD") {
            continue;
        }
        let kind = match (expected, ref_kind(reference)) {
            (Some(expected), Some(kind)) if expected == kind => kind,
            (Some(_), _) => continue,
            (None, Some(kind)) => kind,
            (None, None) => continue,
        };
        let Ok(commit) = CommitId::new(object) else {
            continue;
        };
        let name = match kind {
            RefKind::LocalBranch => reference.strip_prefix("refs/heads/"),
            RefKind::RemoteBranch => reference.strip_prefix("refs/remotes/"),
            RefKind::Tag => reference.strip_prefix("refs/tags/"),
        }
        .unwrap_or(reference)
        .to_owned();
        result.push(RefInfo {
            reference: reference.to_owned(),
            name,
            kind,
            commit,
        });
    }
    Ok(result)
}

fn ref_kind(reference: &str) -> Option<RefKind> {
    if reference.starts_with("refs/heads/") {
        Some(RefKind::LocalBranch)
    } else if reference.starts_with("refs/remotes/") {
        Some(RefKind::RemoteBranch)
    } else if reference.starts_with("refs/tags/") {
        Some(RefKind::Tag)
    } else {
        None
    }
}

pub(crate) async fn resolve_ref(
    root: &Path,
    reference: &GitRef,
    context: &GitContext,
) -> GitResult<CommitId> {
    let spec = format!("{}^{{commit}}", reference.as_str());
    let output = git_read(
        root,
        &["rev-parse", "--verify", "--end-of-options", &spec],
        context,
    )
    .await?;
    CommitId::new(first_line(&output.stdout)).map_err(|_| GitError::Failed {
        code: Some(0),
        output: format!("Git returned an invalid commit for {}", reference.as_str()),
    })
}

pub(crate) async fn merge_base(
    root: &Path,
    range: RefPair,
    context: &GitContext,
) -> GitResult<Option<CommitId>> {
    let output = match git_read(
        root,
        &["merge-base", range.base.as_str(), range.head.as_str()],
        context,
    )
    .await
    {
        Ok(output) => output,
        Err(GitError::Failed { code: Some(1), .. }) => return Ok(None),
        Err(error) => return Err(error),
    };
    let value = first_line(&output.stdout);
    if value.is_empty() {
        return Ok(None);
    }
    CommitId::new(value)
        .map(Some)
        .map_err(|_| GitError::Failed {
            code: Some(0),
            output: "Git returned an invalid merge base".into(),
        })
}

pub(crate) async fn is_ancestor(
    root: &Path,
    range: RefPair,
    context: &GitContext,
) -> GitResult<bool> {
    match git_read(
        root,
        &[
            "merge-base",
            "--is-ancestor",
            range.base.as_str(),
            range.head.as_str(),
        ],
        context,
    )
    .await
    {
        Ok(_) => Ok(true),
        Err(GitError::Failed { code: Some(1), .. }) => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) async fn history(
    root: &Path,
    query: HistoryQuery,
    context: &GitContext,
) -> GitResult<Vec<CommitInfo>> {
    let mut args: Vec<String> = vec![
        "log".into(),
        "-z".into(),
        "--format=%H%x1f%an%x1f%ae%x1f%aI%x1f%s".into(),
    ];
    if let Some(limit) = query.limit {
        args.push(format!("--max-count={limit}"));
    }
    if let Some(range) = &query.range {
        args.push(format!("{}..{}", range.base, range.head));
    }
    args.push("--".into());
    let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = git_read(root, &borrowed, context).await?;

    let mut commits = Vec::new();
    for record in output.stdout.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(record);
        let fields: Vec<&str> = text.split('\u{1f}').collect();
        if fields.len() != 5 {
            continue;
        }
        let Ok(id) = CommitId::new(fields[0]) else {
            continue;
        };
        commits.push(CommitInfo {
            id,
            author_name: fields[1].to_owned(),
            author_email: fields[2].to_owned(),
            authored_at: fields[3].to_owned(),
            subject: fields[4].to_owned(),
        });
    }
    Ok(commits)
}

pub(crate) async fn history_count(
    root: &Path,
    range: RefPair,
    context: &GitContext,
) -> GitResult<u64> {
    let spec = format!("{}..{}", range.base, range.head);
    let output = git_read(root, &["rev-list", "--count", &spec, "--"], context).await?;
    trim(&output.stdout)
        .parse()
        .map_err(|_| GitError::invalid_input("Git returned an invalid commit count"))
}

/// Full message of one commit. `%B` keeps the body and trailers; the trailing
/// line breaks Git terminates the message with are dropped.
pub(crate) async fn commit_message(
    root: &Path,
    commit: &CommitId,
    context: &GitContext,
) -> GitResult<String> {
    let output = git_read(
        root,
        &["log", "-1", "--format=%B", commit.as_str(), "--"],
        context,
    )
    .await?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_owned())
}

fn is_empty_tree(value: &str) -> bool {
    value == EMPTY_TREE_SHA1 || value == EMPTY_TREE_SHA256
}

async fn head_exists(root: &Path, context: &GitContext) -> GitResult<bool> {
    match optional_git_read(root, &["rev-parse", "--verify", "--quiet", "HEAD"], context).await {
        Ok(Some(_)) => Ok(true),
        Ok(None) => Ok(false),
        Err(error) => Err(error),
    }
}

async fn empty_tree(root: &Path, context: &GitContext) -> GitResult<String> {
    let format = optional_git_read(root, &["rev-parse", "--show-object-format"], context)
        .await?
        .map(|output| trim(&output.stdout))
        .unwrap_or_default();
    Ok(if format == "sha256" {
        EMPTY_TREE_SHA256.to_owned()
    } else {
        EMPTY_TREE_SHA1.to_owned()
    })
}

async fn resolve_tree(root: &Path, revision: &Revision, context: &GitContext) -> GitResult<String> {
    let value = revision.as_str();
    if is_empty_tree(value) {
        return Ok(value.to_owned());
    }
    let spec = format!("{value}^{{tree}}");
    let output = git_read(
        root,
        &["rev-parse", "--verify", "--end-of-options", &spec],
        context,
    )
    .await?;
    let tree = first_line(&output.stdout);
    if tree.is_empty() {
        return Err(GitError::Io {
            message: "Git did not resolve the tree".into(),
        });
    }
    Ok(tree)
}

/// Resolves the base of a working tree or index diff. An unborn HEAD is the
/// empty tree, so every working file is an addition.
async fn resolve_base_tree(
    root: &Path,
    base: Option<&Revision>,
    context: &GitContext,
) -> GitResult<String> {
    let explicit = base.map(|revision| revision.as_str()).unwrap_or("HEAD");
    if is_empty_tree(explicit) {
        return Ok(explicit.to_owned());
    }
    match resolve_tree(root, &Revision::new(explicit)?, context).await {
        Ok(tree) => Ok(tree),
        Err(error) => {
            if explicit == "HEAD" && !head_exists(root, context).await? {
                empty_tree(root, context).await
            } else {
                Err(error)
            }
        }
    }
}

pub(crate) async fn diff(root: &Path, query: DiffQuery, context: &GitContext) -> GitResult<Diff> {
    let paths: Vec<String> = query
        .paths
        .iter()
        .map(|path| normalize_relative_path(path))
        .collect::<GitResult<_>>()?;
    let original = query
        .original_path
        .as_ref()
        .map(|path| normalize_relative_path(path))
        .transpose()?;

    let (base_tree, end_tree, cached) = match &query.range {
        DiffRange::Worktree { base } => (
            resolve_base_tree(root, base.as_ref(), context).await?,
            None,
            false,
        ),
        DiffRange::Index { base } => (
            resolve_base_tree(root, base.as_ref(), context).await?,
            None,
            true,
        ),
        DiffRange::Commits { from, to } => (
            resolve_tree(root, from, context).await?,
            Some(resolve_tree(root, to, context).await?),
            false,
        ),
    };

    // The old path of a rename is part of the pathspec so Git sees both sides.
    let mut effective_paths = paths.clone();
    if let Some(original) = &original {
        effective_paths.insert(0, original.clone());
        effective_paths.dedup();
    }

    let mut diff = Diff {
        text: None,
        files: Vec::new(),
    };

    if query.include_text {
        let text = if !cached
            && end_tree.is_none()
            && original.is_none()
            && paths.len() == 1
            && !file_in_tree(root, &base_tree, &paths[0], context).await?
            && is_file(root, &paths[0]).await
        {
            no_index_diff(root, &query, &paths[0], context).await?
        } else {
            let mut args = diff_command(
                cached,
                &base_tree,
                end_tree.as_deref(),
                query.detect_renames,
                query.ignore_whitespace,
                &effective_paths,
            );
            args.insert(0, "diff".into());
            let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
            let output = git_read(root, &borrowed, context).await?;
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        diff.text = Some(text);
    }

    if query.include_stats || query.include_objects {
        diff.files = collect_files(
            root,
            &query,
            &base_tree,
            end_tree.as_deref(),
            cached,
            &effective_paths,
            context,
        )
        .await?;
    }

    Ok(diff)
}

fn diff_command(
    cached: bool,
    base: &str,
    end: Option<&str>,
    detect_renames: bool,
    ignore_whitespace: bool,
    paths: &[String],
) -> Vec<String> {
    let mut args = Vec::new();
    if cached {
        args.push("--cached".into());
    }
    args.push("--no-ext-diff".into());
    args.push("--no-textconv".into());
    if detect_renames {
        args.push("-M".into());
    }
    if ignore_whitespace {
        args.push("-w".into());
        args.push("--ignore-cr-at-eol".into());
    }
    args.push(base.to_owned());
    if let Some(end) = end {
        args.push(end.to_owned());
    }
    args.push("--".into());
    args.extend(paths.iter().cloned());
    args
}

async fn file_in_tree(
    root: &Path,
    tree: &str,
    path: &str,
    context: &GitContext,
) -> GitResult<bool> {
    let output = git_read(root, &["ls-tree", "-z", tree, "--", path], context).await?;
    Ok(!output.stdout.is_empty())
}

async fn is_file(root: &Path, relative: &str) -> bool {
    tokio::fs::metadata(root.join(relative))
        .await
        .map(|metadata| metadata.is_file())
        .unwrap_or(false)
}

/// Diff of an untracked file against nothing. `git diff --no-index` exits with 1
/// when it found differences, which is its normal result.
async fn no_index_diff(
    root: &Path,
    query: &DiffQuery,
    path: &str,
    context: &GitContext,
) -> GitResult<String> {
    let mut args: Vec<String> = vec![
        "diff".into(),
        "--no-index".into(),
        "--no-ext-diff".into(),
        "--no-textconv".into(),
    ];
    if query.detect_renames {
        args.push("-M".into());
    }
    if query.ignore_whitespace {
        args.push("-w".into());
        args.push("--ignore-cr-at-eol".into());
    }
    args.push("--".into());
    args.push("/dev/null".into());
    args.push(path.to_owned());
    let output = run_git_read_output(root, &args, None, context)
        .await
        .map_err(repository_error)?;
    match output.code {
        Some(0) | Some(1) => Ok(String::from_utf8_lossy(&output.stdout).into_owned()),
        _ => Err(classify_failure("diff", &output.output, output.code)),
    }
}

async fn collect_files(
    root: &Path,
    query: &DiffQuery,
    base: &str,
    end: Option<&str>,
    cached: bool,
    paths: &[String],
    context: &GitContext,
) -> GitResult<Vec<DiffFile>> {
    let mut files: BTreeMap<String, DiffFile> = BTreeMap::new();

    if query.include_stats {
        let mut names = diff_command(cached, base, end, query.detect_renames, false, paths);
        names.insert(0, "diff".into());
        names.insert(1, "--name-status".into());
        names.insert(2, "-z".into());
        let borrowed: Vec<&str> = names.iter().map(String::as_str).collect();
        let output = git_read(root, &borrowed, context).await?;
        for (status, original, path) in parse_name_status(&output.stdout) {
            files.entry(path.clone()).or_insert_with(|| DiffFile {
                path: PathBuf::from(&path),
                original_path: original,
                status,
                added: 0,
                deleted: 0,
                binary: false,
                old_object: None,
                new_object: None,
            });
        }

        let mut numbers = diff_command(cached, base, end, query.detect_renames, false, paths);
        numbers.insert(0, "diff".into());
        numbers.insert(1, "--numstat".into());
        numbers.insert(2, "-z".into());
        let borrowed: Vec<&str> = numbers.iter().map(String::as_str).collect();
        let output = git_read(root, &borrowed, context).await?;
        for (path, original, added, deleted, binary) in parse_numstat(&output.stdout) {
            let entry = files.entry(path.clone()).or_insert_with(|| DiffFile {
                path: PathBuf::from(&path),
                original_path: original.clone(),
                status: ChangeKind::Modified,
                added: 0,
                deleted: 0,
                binary: false,
                old_object: None,
                new_object: None,
            });
            entry.added = added;
            entry.deleted = deleted;
            entry.binary = binary;
            if entry.original_path.is_none() {
                entry.original_path = original;
            }
        }
    }

    if query.include_objects {
        let mut raw = diff_command(cached, base, end, query.detect_renames, false, paths);
        raw.insert(0, "diff".into());
        raw.insert(1, "--raw".into());
        raw.insert(2, "--no-abbrev".into());
        raw.insert(3, "-z".into());
        let borrowed: Vec<&str> = raw.iter().map(String::as_str).collect();
        let output = git_read(root, &borrowed, context).await?;
        for (path, original, status, old_object, new_object) in parse_raw(&output.stdout) {
            let entry = files.entry(path.clone()).or_insert_with(|| DiffFile {
                path: PathBuf::from(&path),
                original_path: original.clone(),
                status,
                added: 0,
                deleted: 0,
                binary: false,
                old_object: None,
                new_object: None,
            });
            entry.status = status;
            if entry.original_path.is_none() {
                entry.original_path = original;
            }
            entry.old_object = Some(old_object);
            entry.new_object = Some(new_object);
        }
    }

    Ok(files.into_values().collect())
}

/// Parses `git diff --name-status -z` records.
pub(crate) fn parse_name_status(output: &[u8]) -> Vec<(ChangeKind, Option<PathBuf>, String)> {
    let fields: Vec<String> = output
        .split(|byte| *byte == 0)
        .map(|field| String::from_utf8_lossy(field).into_owned())
        .collect();
    let mut result = Vec::new();
    let mut index = 0;
    while index < fields.len() {
        let code = &fields[index];
        if code.is_empty() {
            index += 1;
            continue;
        }
        let status = change_kind(code.as_bytes()[0]);
        if matches!(status, ChangeKind::Renamed | ChangeKind::Copied) {
            if index + 2 >= fields.len() {
                break;
            }
            result.push((
                status,
                Some(PathBuf::from(&fields[index + 1])),
                fields[index + 2].clone(),
            ));
            index += 3;
        } else {
            if index + 1 >= fields.len() {
                break;
            }
            result.push((status, None, fields[index + 1].clone()));
            index += 2;
        }
    }
    result
}

/// Parses `git diff --numstat -z` records.
pub(crate) fn parse_numstat(output: &[u8]) -> Vec<(String, Option<PathBuf>, u32, u32, bool)> {
    let fields: Vec<String> = output
        .split(|byte| *byte == 0)
        .map(|field| String::from_utf8_lossy(field).into_owned())
        .collect();
    let mut result = Vec::new();
    let mut index = 0;
    while index < fields.len() {
        let record = &fields[index];
        if record.is_empty() {
            index += 1;
            continue;
        }
        let mut parts = record.splitn(3, '\t');
        let added = parts.next().unwrap_or_default();
        let deleted = parts.next().unwrap_or_default();
        let path = parts.next().unwrap_or_default();
        let (binary, added, deleted) = if added == "-" || deleted == "-" {
            (true, 0, 0)
        } else {
            (
                false,
                added.parse::<u32>().unwrap_or(0),
                deleted.parse::<u32>().unwrap_or(0),
            )
        };
        if path.is_empty() {
            // A rename: the old and the new path follow as separate records.
            if index + 2 >= fields.len() {
                break;
            }
            result.push((
                fields[index + 2].clone(),
                Some(PathBuf::from(&fields[index + 1])),
                added,
                deleted,
                binary,
            ));
            index += 3;
        } else {
            result.push((path.to_owned(), None, added, deleted, binary));
            index += 1;
        }
    }
    result
}

/// Parses `git diff --raw -z --no-abbrev` records into path, old path, status and
/// old and new blob ids.
#[allow(clippy::type_complexity)]
pub(crate) fn parse_raw(
    output: &[u8],
) -> Vec<(String, Option<PathBuf>, ChangeKind, String, String)> {
    let fields: Vec<String> = output
        .split(|byte| *byte == 0)
        .map(|field| String::from_utf8_lossy(field).into_owned())
        .collect();
    let mut result = Vec::new();
    let mut index = 0;
    while index < fields.len() {
        let header = &fields[index];
        if !header.starts_with(':') {
            index += 1;
            continue;
        }
        let parts: Vec<&str> = header.split(' ').collect();
        if parts.len() < 5 {
            index += 1;
            continue;
        }
        let status = change_kind(parts[4].as_bytes()[0]);
        if matches!(status, ChangeKind::Renamed | ChangeKind::Copied) {
            if index + 2 >= fields.len() {
                break;
            }
            result.push((
                fields[index + 2].clone(),
                Some(PathBuf::from(&fields[index + 1])),
                status,
                parts[2].to_owned(),
                parts[3].to_owned(),
            ));
            index += 3;
        } else {
            if index + 1 >= fields.len() {
                break;
            }
            result.push((
                fields[index + 1].clone(),
                None,
                status,
                parts[2].to_owned(),
                parts[3].to_owned(),
            ));
            index += 2;
        }
    }
    result
}

fn change_kind(code: u8) -> ChangeKind {
    match code {
        b'A' => ChangeKind::Added,
        b'D' => ChangeKind::Deleted,
        b'R' => ChangeKind::Renamed,
        b'C' => ChangeKind::Copied,
        b'U' => ChangeKind::Unmerged,
        _ => ChangeKind::Modified,
    }
}

pub(crate) async fn read_file(
    root: &Path,
    query: RevisionFile,
    context: &GitContext,
) -> GitResult<Vec<u8>> {
    let path = normalize_relative_path(&query.path)?;
    let spec = format!("{}:{}", query.revision.as_str(), path);
    let output = git_read(root, &["show", &spec, "--"], context).await?;
    Ok(output.stdout)
}

pub(crate) async fn snapshot(root: &Path, context: &GitContext) -> GitResult<TreeSnapshot> {
    let info = discover(root, context)
        .await?
        .ok_or(GitError::NotRepository)?;
    let temporary = tempfile::Builder::new()
        .prefix("plangent-git-index-")
        .tempdir()
        .map_err(io_error)?;
    let index_file = temporary.path().join("index");

    // Seed from the actual index so tracked files stay tracked even if a change
    // to .gitignore now hides them.
    let actual = git_read(
        &info.root,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        context,
    )
    .await?;
    let actual = trim(&actual.stdout);
    if !actual.is_empty() {
        match tokio::fs::copy(&actual, &index_file).await {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(error)),
        }
    }

    let env = vec![(
        OsString::from("GIT_INDEX_FILE"),
        index_file.into_os_string(),
    )];
    run_git_read_with_env(&info.root, &["add", "-A", "--", "."], None, context, &env)
        .await
        .map_err(repository_error)?;
    let output = run_git_read_with_env(&info.root, &["write-tree"], None, context, &env)
        .await
        .map_err(repository_error)?;
    TreeSnapshot::new(trim(&output.stdout))
}

pub(crate) async fn search(
    root: &Path,
    query: SearchQuery,
    context: &GitContext,
) -> GitResult<SearchStream> {
    context.check_cancelled()?;
    if query.query.contains('\0') {
        return Err(GitError::invalid_input("Invalid search query"));
    }
    let paths: Vec<String> = query
        .paths
        .iter()
        .map(|path| normalize_relative_path(path))
        .collect::<GitResult<_>>()?;

    let mut args: Vec<OsString> = [
        "--no-optional-locks",
        "-c",
        "core.quotepath=off",
        "--literal-pathspecs",
        "grep",
        "--untracked",
        "--exclude-standard",
        "-I",
        "-n",
        "-z",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    args.push(OsString::from(if query.regex { "-P" } else { "-F" }));
    if !query.case_sensitive {
        args.push(OsString::from("-i"));
    }
    if query.whole_word {
        args.push(OsString::from("-w"));
    }
    args.push(OsString::from("-e"));
    args.push(OsString::from(query.query));
    args.push(OsString::from("--"));
    args.extend(paths.into_iter().map(OsString::from));

    let (sender, receiver) = mpsc::channel(SEARCH_QUEUE);
    let job_context = context.clone();
    let directory = root.to_path_buf();
    tokio::spawn(async move {
        pump_search(directory, args, job_context, sender).await;
    });
    Ok(SearchStream::new(receiver))
}

async fn pump_search(
    root: PathBuf,
    args: Vec<OsString>,
    context: GitContext,
    sender: mpsc::Sender<GitResult<SearchMatch>>,
) {
    let mut command = Command::new("git");
    command
        .args(&args)
        .current_dir(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat");
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let error = if error.kind() == std::io::ErrorKind::NotFound {
                GitError::GitUnavailable {
                    message: format!("git: {error}"),
                }
            } else {
                io_error(error)
            };
            deliver_search_error(&sender, error).await;
            return;
        }
    };
    let pid = child.id();
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill().await;
        deliver_search_error(
            &sender,
            GitError::Io {
                message: "Git search output is unavailable".into(),
            },
        )
        .await;
        return;
    };
    let stderr = child.stderr.take();
    let stderr_task = tokio::spawn(async move {
        let mut buffer: Vec<u8> = Vec::new();
        if let Some(mut stderr) = stderr {
            let mut chunk = [0u8; 4096];
            loop {
                match stderr.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        if buffer.len() < SEARCH_STDERR_LIMIT {
                            let room = SEARCH_STDERR_LIMIT - buffer.len();
                            buffer.extend_from_slice(&chunk[..count.min(room)]);
                        }
                    }
                }
            }
        }
        String::from_utf8_lossy(&buffer).into_owned()
    });

    let timeout = context.timeout();
    let cancelled = context.cancelled();
    tokio::pin!(cancelled);
    let timer = async {
        match timeout {
            Some(duration) => tokio::time::sleep(duration).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(timer);
    let closed = sender.closed();
    tokio::pin!(closed);

    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let mut termination: Option<GitError> = None;
    let mut consumer_gone = false;

    'search: loop {
        let read = tokio::select! {
            result = stdout.read(&mut chunk) => Some(result),
            _ = &mut cancelled => {
                termination = Some(GitError::cancelled());
                None
            }
            _ = &mut timer => {
                termination = Some(GitError::Timeout { output: String::new() });
                None
            }
            _ = &mut closed => {
                consumer_gone = true;
                None
            }
        };
        let Some(read) = read else {
            break;
        };
        let count = match read {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) => {
                termination = Some(io_error(error));
                break;
            }
        };
        pending.extend_from_slice(&chunk[..count]);

        while let Some(found) = take_search_match(&mut pending) {
            let sent = tokio::select! {
                result = sender.send(Ok(found)) => result.is_ok(),
                _ = &mut cancelled => {
                    termination = Some(GitError::cancelled());
                    false
                }
                _ = &mut timer => {
                    termination = Some(GitError::Timeout { output: String::new() });
                    false
                }
            };
            if !sent {
                consumer_gone = termination.is_none();
                break 'search;
            }
        }
        if pending.len() > SEARCH_RECORD_LIMIT {
            termination = Some(GitError::invalid_input("Search output line is too large"));
            break;
        }
    }

    let status = if termination.is_none() && !consumer_gone {
        tokio::select! {
            result = child.wait() => Some(result),
            _ = &mut cancelled => {
                termination = Some(GitError::cancelled());
                None
            }
            _ = &mut timer => {
                termination = Some(GitError::Timeout { output: String::new() });
                None
            }
        }
    } else {
        None
    };

    // A stopped reader leaves Git blocked on its full standard output, so the
    // process tree has to go before its standard error can reach end of file.
    if termination.is_some() || consumer_gone {
        if let Some(pid) = pid {
            terminate_process_tree(pid).await;
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
        let _ = tokio::time::timeout(Duration::from_secs(5), stderr_task).await;
        if let Some(error) = termination {
            deliver_search_error(&sender, error).await;
        }
        return;
    }

    let stderr = tokio::time::timeout(Duration::from_secs(10), stderr_task)
        .await
        .unwrap_or_else(|_| Ok(String::new()))
        .unwrap_or_default();
    match status {
        Some(Ok(status)) => match status.code() {
            Some(0) | Some(1) => {}
            code => {
                let output = stderr.trim();
                deliver_search_error(
                    &sender,
                    GitError::Failed {
                        code,
                        output: if output.is_empty() {
                            "Git search failed".into()
                        } else {
                            output.to_owned()
                        },
                    },
                )
                .await;
            }
        },
        Some(Err(error)) => deliver_search_error(&sender, io_error(error)).await,
        None => {}
    }
}

/// Takes one complete `path\0line\0text\n` record.
fn take_search_match(pending: &mut Vec<u8>) -> Option<SearchMatch> {
    let path_end = pending.iter().position(|byte| *byte == 0)?;
    let line_end = pending[path_end + 1..].iter().position(|byte| *byte == 0)? + path_end + 1;
    let text_end = pending[line_end + 1..]
        .iter()
        .position(|byte| *byte == b'\n')?
        + line_end
        + 1;
    let path = String::from_utf8_lossy(&pending[..path_end]).into_owned();
    let line = String::from_utf8_lossy(&pending[path_end + 1..line_end])
        .trim()
        .parse()
        .unwrap_or(0);
    let text = String::from_utf8_lossy(&pending[line_end + 1..text_end])
        .trim_end_matches('\r')
        .to_owned();
    pending.drain(..=text_end);
    Some(SearchMatch {
        path: PathBuf::from(path),
        line,
        text,
    })
}

async fn deliver_search_error(sender: &mpsc::Sender<GitResult<SearchMatch>>, error: GitError) {
    let _ = tokio::time::timeout(Duration::from_secs(1), sender.send(Err(error))).await;
}

pub(crate) async fn list_files(
    root: &Path,
    query: FileQuery,
    context: &GitContext,
) -> GitResult<Vec<PathBuf>> {
    let mut files: Vec<String> = Vec::new();
    match discover(root, context).await? {
        Some(info) => {
            let output = git_read(
                &info.root,
                &["ls-files", "-co", "--exclude-standard", "-z", "--"],
                context,
            )
            .await?;
            files.extend(
                output
                    .stdout
                    .split(|byte| *byte == 0)
                    .filter(|field| !field.is_empty())
                    .map(|field| String::from_utf8_lossy(field).into_owned()),
            );
            if query.include_ignored {
                walk_files(&info.root, false, &mut files).await?;
            }
        }
        None => {
            walk_files(root, true, &mut files).await?;
        }
    }
    files.sort();
    files.dedup();
    Ok(files.into_iter().map(PathBuf::from).collect())
}

async fn walk_files(root: &Path, skip_caches: bool, files: &mut Vec<String>) -> GitResult<()> {
    let mut stack = vec![String::new()];
    while let Some(relative) = stack.pop() {
        let directory = if relative.is_empty() {
            root.to_path_buf()
        } else {
            root.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR))
        };
        let mut entries = tokio::fs::read_dir(&directory).await.map_err(io_error)?;
        while let Some(entry) = entries.next_entry().await.map_err(io_error)? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case(".git") {
                continue;
            }
            let path = if relative.is_empty() {
                name.clone()
            } else {
                format!("{relative}/{name}")
            };
            let file_type = entry.file_type().await.map_err(io_error)?;
            if file_type.is_dir() {
                if skip_caches && is_cached_directory(&name) {
                    continue;
                }
                stack.push(path);
            } else if file_type.is_file() {
                files.push(path);
            }
        }
    }
    Ok(())
}

fn is_cached_directory(name: &str) -> bool {
    let lower = name.to_lowercase();
    CACHED_DIRECTORIES.contains(&lower.as_str())
}

pub(crate) async fn hook_support_files(
    root: &Path,
    context: &GitContext,
) -> GitResult<Vec<PathBuf>> {
    let info = discover(root, context)
        .await?
        .ok_or(GitError::NotRepository)?;
    let configured =
        match optional_git_read(&info.root, &["config", "--get", "core.hooksPath"], context).await?
        {
            Some(output) => trim(&output.stdout),
            None => return Ok(Vec::new()),
        };
    let Some(directory) = relative_directory(&configured) else {
        return Ok(Vec::new());
    };
    let output = git_read(
        &info.root,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
            "--",
            &directory,
        ],
        context,
    )
    .await?;
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
        .map(path_from_bytes)
        .collect())
}

/// Folder of `core.hooksPath` when it stays inside the checkout.
fn relative_directory(configured: &str) -> Option<String> {
    if configured.is_empty() {
        return None;
    }
    let path = Path::new(configured);
    if path.is_absolute() {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(value) => parts.push(value.to_str()?),
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

pub(crate) async fn update_excludes(
    root: &Path,
    update: ExcludeUpdate,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<()> {
    validate_exclude_update(&update)?;
    let info = discover(root, context)
        .await?
        .ok_or(GitError::NotRepository)?;
    // The exclude file belongs to the common Git directory shared by every
    // linked worktree, so its lock is the shared one.
    let _guard = locks.acquire_network(root, context).await?;

    let directory = info.common_dir.join("info");
    tokio::fs::create_dir_all(&directory)
        .await
        .map_err(io_error)?;
    let exclude = directory.join("exclude");
    let content = match tokio::fs::read(&exclude).await {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(io_error(error)),
    };
    let updated = apply_exclude_update(&content, &update);
    tokio::fs::write(&exclude, updated.as_bytes())
        .await
        .map_err(io_error)
}

fn validate_exclude_update(update: &ExcludeUpdate) -> GitResult<()> {
    match update {
        ExcludeUpdate::Add { pattern } => validate_exclude_line(pattern, "pattern"),
        ExcludeUpdate::ReplaceBlock { start, end, lines } => {
            validate_exclude_marker(start)?;
            validate_exclude_marker(end)?;
            if start == end {
                return Err(GitError::invalid_input("Exclude block markers must differ"));
            }
            for line in lines {
                validate_exclude_line(line, "line")?;
            }
            Ok(())
        }
        ExcludeUpdate::RemoveBlock { start, end } => {
            validate_exclude_marker(start)?;
            validate_exclude_marker(end)?;
            if start == end {
                return Err(GitError::invalid_input("Exclude block markers must differ"));
            }
            Ok(())
        }
    }
}

fn validate_exclude_line(value: &str, what: &str) -> GitResult<()> {
    if value.is_empty() || value.chars().any(|c| c == '\n' || c == '\r' || c == '\0') {
        return Err(GitError::invalid_input(format!(
            "Invalid exclude {what}: {value:?}"
        )));
    }
    Ok(())
}

fn validate_exclude_marker(value: &str) -> GitResult<()> {
    validate_exclude_line(value, "marker")
}

fn block_text(start: &str, end: &str, lines: &[String]) -> String {
    format!("{start}\n{}\n{end}", lines.join("\n"))
}

/// Applies an update while keeping every line the developer wrote outside the
/// managed block.
pub(crate) fn apply_exclude_update(content: &str, update: &ExcludeUpdate) -> String {
    match update {
        ExcludeUpdate::Add { pattern } => {
            if content.contains(pattern.as_str()) {
                content.to_owned()
            } else {
                format!("{content}\n{pattern}\n")
            }
        }
        ExcludeUpdate::ReplaceBlock { start, end, lines } => {
            let block = block_text(start, end, lines);
            if let Some((begin, finish)) = marked_block(content, start, end) {
                return format!("{}{}{}", &content[..begin], block, &content[finish..]);
            }
            format!("{}\n\n{block}\n", content.trim_end())
        }
        ExcludeUpdate::RemoveBlock { start, end } => match marked_block(content, start, end) {
            Some((begin, finish)) => {
                collapse_newlines(&format!("{}{}", &content[..begin], &content[finish..]))
            }
            None => content.to_owned(),
        },
    }
}

fn marked_block(content: &str, start: &str, end: &str) -> Option<(usize, usize)> {
    let begin = content.find(start)?;
    let relative = content[begin + start.len()..].find(end)?;
    Some((begin, begin + start.len() + relative + end.len()))
}

fn collapse_newlines(value: &str) -> String {
    static RUNS: OnceLock<regex::Regex> = OnceLock::new();
    RUNS.get_or_init(|| regex::Regex::new(r"\n{3,}").expect("valid newline regex"))
        .replace_all(value, "\n\n")
        .into_owned()
}

pub(crate) async fn recent_coauthors(
    root: &Path,
    context: &GitContext,
) -> GitResult<Vec<Coauthor>> {
    let output = match git_read(
        root,
        &[
            "log",
            "--max-count=100",
            "--format=%aN%x09%aE%n%(trailers:key=Co-authored-by,valueonly)",
            "--",
        ],
        context,
    )
    .await
    {
        Ok(output) => output,
        // A repository without commits has no authors; a missing history is not
        // an error for this read.
        Err(GitError::Failed { .. }) => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    Ok(parse_coauthors(&String::from_utf8_lossy(&output.stdout)))
}

pub(crate) fn parse_coauthors(output: &str) -> Vec<Coauthor> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut authors = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let candidate = match trailer_author(line) {
            Some(author) => author,
            None => {
                let mut parts = line.split('\t');
                match (parts.next(), parts.next(), parts.next()) {
                    (Some(name), Some(email), None) => Coauthor {
                        name: name.trim().to_owned(),
                        email: email.trim().to_owned(),
                    },
                    _ => continue,
                }
            }
        };
        if candidate.email.is_empty() {
            continue;
        }
        if seen.insert(candidate.email.clone()) {
            authors.push(candidate);
        }
    }
    authors
}

fn trailer_author(line: &str) -> Option<Coauthor> {
    let close = line.strip_suffix('>')?;
    let open = close.rfind('<')?;
    let email = &close[open + 1..];
    if email.is_empty()
        || email.chars().any(char::is_whitespace)
        || email.contains('<')
        || !email.contains('@')
    {
        return None;
    }
    Some(Coauthor {
        name: close[..open].trim().to_owned(),
        email: email.to_owned(),
    })
}

/// Validates a repository-relative path and returns it with forward slashes.
/// Absolute paths, paths that leave the repository and `.git` components are
/// rejected before they reach Git.
pub(crate) fn normalize_relative_path(path: &Path) -> GitResult<String> {
    let text = path.to_string_lossy();
    if text.is_empty()
        || text.contains('\0')
        || path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::RootDir | Component::Prefix(_)))
    {
        return Err(GitError::invalid_input(format!(
            "Invalid repository path: {text:?}"
        )));
    }
    let mut parts = Vec::new();
    for part in text.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(GitError::invalid_input(format!(
                "Path leaves the repository: {text:?}"
            )));
        }
        if part.eq_ignore_ascii_case(".git") {
            return Err(GitError::invalid_input(format!(
                "Invalid git file path: {text:?}"
            )));
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return Err(GitError::invalid_input(format!(
            "Invalid repository path: {text:?}"
        )));
    }
    Ok(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_v2_unusual_paths_and_unmerged_records() {
        let output = b"1 .M N... 100644 100644 100644 abc def tabs\tand\nnewline.txt\0\
2 R. N... 100644 100644 100644 abc def R100 new name\0old name\0\
u UU N... 100644 100644 100644 100644 a b c conflict.txt\0\
? new file.txt\0";
        let entries = parse_status(output).expect("status");
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].path, PathBuf::from("tabs\tand\nnewline.txt"));
        assert_eq!(entries[1].status, ChangeKind::Renamed);
        assert_eq!(entries[1].path, PathBuf::from("new name"));
        assert_eq!(entries[1].original_path, Some(PathBuf::from("old name")));
        assert_eq!(entries[2].status, ChangeKind::Unmerged);
        assert_eq!(
            (entries[2].index_status, entries[2].worktree_status),
            ('U', 'U')
        );
        assert_eq!(entries[3].status, ChangeKind::Untracked);
    }

    #[test]
    fn parses_name_status_numstat_and_raw_records() {
        let names = b"M\0modified.txt\0R100\0old name\0new name\0A\0added.txt\0";
        let parsed = parse_name_status(names);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[1].0, ChangeKind::Renamed);
        assert_eq!(parsed[1].1, Some(PathBuf::from("old name")));
        assert_eq!(parsed[1].2, "new name");

        let numbers = b"3\t1\tmodified.txt\0-\t-\tbinary.dat\0\
2\t0\t\0old name\0new name\0";
        let parsed = parse_numstat(numbers);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0], ("modified.txt".into(), None, 3, 1, false));
        assert!(parsed[1].4);
        assert_eq!(parsed[2].0, "new name");
        assert_eq!(parsed[2].1, Some(PathBuf::from("old name")));

        let raw = b":100644 100644 aaaa bbbb M\0modified.txt\0\
:100644 100644 cccc dddd R100\0old name\0new name\0";
        let parsed = parse_raw(raw);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, "modified.txt");
        assert_eq!(
            (parsed[0].3.as_str(), parsed[0].4.as_str()),
            ("aaaa", "bbbb")
        );
        assert_eq!(parsed[1].0, "new name");
        assert_eq!(parsed[1].1, Some(PathBuf::from("old name")));
        assert_eq!(parsed[1].2, ChangeKind::Renamed);
    }

    #[test]
    fn exclude_updates_keep_user_lines_and_are_repeatable() {
        let add = ExcludeUpdate::add(".plangent/");
        let content = apply_exclude_update("user\n", &add);
        assert_eq!(content, "user\n\n.plangent/\n");
        assert_eq!(apply_exclude_update(&content, &add), content);

        let replace = ExcludeUpdate::replace_block(
            "# >>> plangent",
            "# <<< plangent",
            vec![".plangent/".into(), ".claude/plangent-*".into()],
        );
        let content = apply_exclude_update("user\n", &replace);
        assert_eq!(
            content,
            "user\n\n# >>> plangent\n.plangent/\n.claude/plangent-*\n# <<< plangent\n"
        );
        assert_eq!(
            apply_exclude_update(&content, &replace),
            content,
            "replacing the same block is idempotent"
        );

        let update = ExcludeUpdate::replace_block(
            "# >>> plangent",
            "# <<< plangent",
            vec![".plangent/".into()],
        );
        assert_eq!(
            apply_exclude_update(&content, &update),
            "user\n\n# >>> plangent\n.plangent/\n# <<< plangent\n"
        );

        let remove = ExcludeUpdate::remove_block("# >>> plangent", "# <<< plangent");
        let removed = apply_exclude_update(&content, &remove);
        assert!(removed.contains("user"));
        assert!(!removed.contains("plangent"));
    }

    #[test]
    fn relative_paths_cannot_escape_or_touch_git() {
        assert_eq!(
            normalize_relative_path(Path::new("dir/file.txt")).expect("path"),
            "dir/file.txt"
        );
        assert_eq!(
            normalize_relative_path(Path::new("dir\\file.txt")).expect("path"),
            "dir/file.txt"
        );
        assert_eq!(
            normalize_relative_path(Path::new("./dir/./file.txt")).expect("path"),
            "dir/file.txt"
        );
        for invalid in ["../outside", "a/../../b", ".git/config", ".GIT/config", ""] {
            assert!(
                normalize_relative_path(Path::new(invalid)).is_err(),
                "{invalid:?} must be rejected"
            );
        }
        assert!(normalize_relative_path(Path::new("/absolute")).is_err());
    }

    #[test]
    fn parses_coauthors_from_authors_and_trailers() {
        let output = "Plangent Test\ttest@example.com\n\
Jane Doe <jane@example.com>\n\
Broken Person\n\
Jane Again <jane@example.com>\n\
Old Name\told@example.com\n";
        let authors = parse_coauthors(output);
        assert_eq!(authors.len(), 3, "{authors:?}");
        assert_eq!(authors[0].email, "test@example.com");
        assert_eq!(authors[1].name, "Jane Doe");
        assert_eq!(authors[2].email, "old@example.com");
    }

    #[test]
    fn hook_folders_must_stay_inside_the_checkout() {
        assert_eq!(relative_directory(".hooks"), Some(".hooks".into()));
        assert_eq!(
            relative_directory("./tools/../.hooks"),
            Some(".hooks".into())
        );
        assert_eq!(relative_directory("../hooks"), None);
        assert_eq!(relative_directory(""), None);
        assert_eq!(relative_directory("."), None);
    }
}
