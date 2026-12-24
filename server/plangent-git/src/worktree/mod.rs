//! Worktree lifecycle: registration, creation, checks and removal.
//!
//! Worktree registration lives in the common Git directory, so every write
//! takes the common-directory lock: linked worktrees of one repository never add
//! or remove a worktree concurrently. Removal keeps the branch and every
//! commit; only the folder and its registration go away. A folder that is no
//! longer a usable checkout is never passed to Git, because Git would find an
//! enclosing repository instead; the application deletes such leftovers itself.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::fs;

use crate::contract::{
    CommitId, CreateWorktree, GitContext, GitError, GitResult, RefQuery, RemoveWorktree,
    WorktreeInfo, WorktreeRemovalCheck, WorktreeRemovalQuery, WorktreeSource,
};
use crate::operations::changes::validate_branch_name;
use crate::operations::locks::LockManager;
use crate::operations::process::{run_git, run_git_read};
use crate::operations::repository::{self, repository_error};

const MAIN_BRANCH_PREFIX: &str = "refs/heads/";
const REMOTE_PREFIX: &str = "refs/remotes/";
const ORIGIN: &str = "origin";

fn io_error(error: std::io::Error) -> GitError {
    GitError::Io {
        message: error.to_string(),
    }
}

/// Reads every registered worktree, including the main one and entries Git
/// already considers prunable.
pub(crate) async fn list(root: &Path, context: &GitContext) -> GitResult<Vec<WorktreeInfo>> {
    let output = run_git_read(
        root,
        &["worktree", "list", "--porcelain", "-z"],
        None,
        context,
    )
    .await
    .map_err(repository_error)?;
    let mut entries = Vec::new();
    for record in parse_records(&output.stdout) {
        let path = record.path.ok_or_else(|| GitError::Io {
            message: "Git reported a worktree without a path".into(),
        })?;
        let head = match record.head {
            Some(value) => Some(CommitId::new(value).map_err(|_| GitError::Io {
                message: "Git returned an invalid worktree commit".into(),
            })?),
            None => None,
        };
        let branch = record
            .reference
            .as_deref()
            .and_then(|reference| reference.strip_prefix(MAIN_BRANCH_PREFIX))
            .map(str::to_owned);
        let missing = !fs::metadata(&path)
            .await
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false);
        entries.push(WorktreeInfo {
            path,
            head,
            reference: record.reference,
            branch,
            detached: record.detached,
            bare: record.bare,
            locked: record.locked,
            lock_reason: record.lock_reason,
            prunable: record.prunable,
            prune_reason: record.prune_reason,
            missing,
        });
    }
    Ok(entries)
}

/// Fields of one `git worktree list --porcelain -z` entry.
#[derive(Default)]
struct Record {
    path: Option<PathBuf>,
    head: Option<String>,
    reference: Option<String>,
    detached: bool,
    bare: bool,
    locked: bool,
    lock_reason: Option<String>,
    prunable: bool,
    prune_reason: Option<String>,
}

/// Splits porcelain output into entries.
///
/// Git terminates each attribute with a NUL in `-z` mode and may or may not add
/// an extra separator between entries; an empty field and the next `worktree`
/// attribute both end the current entry, as they do without `-z`.
fn parse_records(output: &[u8]) -> Vec<Record> {
    let text = String::from_utf8_lossy(output);
    let mut records = Vec::new();
    let mut current = Record::default();
    for field in text.split('\0') {
        let field = field.strip_suffix('\n').unwrap_or(field);
        if field.is_empty() {
            if current.path.is_some() {
                records.push(std::mem::take(&mut current));
            }
            continue;
        }
        if let Some(value) = field.strip_prefix("worktree ") {
            if current.path.is_some() {
                records.push(std::mem::take(&mut current));
            }
            current.path = Some(PathBuf::from(value));
        } else if let Some(value) = field.strip_prefix("HEAD ") {
            current.head = Some(value.trim().to_owned());
        } else if let Some(value) = field.strip_prefix("branch ") {
            current.reference = Some(value.trim().to_owned());
        } else if field == "detached" {
            current.detached = true;
        } else if field == "bare" {
            current.bare = true;
        } else if field == "locked" {
            current.locked = true;
        } else if let Some(value) = field.strip_prefix("locked ") {
            current.locked = true;
            current.lock_reason = Some(value.to_owned());
        } else if field == "prunable" {
            current.prunable = true;
        } else if let Some(value) = field.strip_prefix("prunable ") {
            current.prunable = true;
            current.prune_reason = Some(value.to_owned());
        }
    }
    if current.path.is_some() {
        records.push(current);
    }
    records
}

/// Adds a worktree: an existing, new or tracking branch, or a detached ref.
pub(crate) async fn create(
    root: &Path,
    request: CreateWorktree,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<WorktreeInfo> {
    // The common-directory lock serializes ref updates and registration of
    // every linked worktree, so a branch cannot be claimed twice.
    let _guard = locks.acquire_network(root, context).await?;

    if request.destination.as_os_str().is_empty() {
        return Err(GitError::invalid_input("Choose a worktree folder"));
    }
    let registered = list(root, context).await?;
    if find_entry(&registered, &request.destination)
        .await
        .is_some()
    {
        return Err(GitError::invalid_input(
            "Worktree folder is already registered",
        ));
    }
    if fs::symlink_metadata(&request.destination).await.is_ok() {
        return Err(GitError::invalid_input("Worktree folder already exists"));
    }

    let destination = request.destination.to_string_lossy().into_owned();
    let mut args: Vec<String> = vec!["worktree".into(), "add".into()];
    match &request.source {
        WorktreeSource::Existing { branch } => {
            validate_branch_name(root, branch, context).await?;
            let reference = format!("{MAIN_BRANCH_PREFIX}{branch}");
            if !ref_exists(root, &reference, context).await? {
                return Err(GitError::invalid_input("Branch not found"));
            }
            if let Some(occupied) = registered
                .iter()
                .find(|info| info.reference.as_deref() == Some(reference.as_str()))
            {
                return Err(GitError::BranchInUse {
                    branch: branch.clone(),
                    path: occupied.path.display().to_string(),
                });
            }
            args.push("--".into());
            args.push(destination);
            args.push(branch.clone());
        }
        WorktreeSource::New { branch, base } => {
            validate_branch_name(root, branch, context).await?;
            let base_name = base
                .strip_prefix("refs/heads/")
                .or_else(|| base.strip_prefix("refs/remotes/origin/"))
                .or_else(|| base.strip_prefix("origin/"))
                .unwrap_or(base);
            validate_branch_name(root, base_name, context).await?;
            if ref_exists(root, &format!("{MAIN_BRANCH_PREFIX}{branch}"), context).await? {
                return Err(GitError::invalid_input(format!(
                    "Branch already exists: {branch}"
                )));
            }
            let base_reference = resolve_base(root, base, context).await?;
            args.extend([
                "-b".into(),
                branch.clone(),
                "--".into(),
                destination,
                base_reference,
            ]);
        }
        WorktreeSource::Tracking { reference } => {
            let record = resolve_tracking(root, reference, context).await?;
            validate_branch_name(root, &record.branch, context).await?;
            if ref_exists(
                root,
                &format!("{MAIN_BRANCH_PREFIX}{}", record.branch),
                context,
            )
            .await?
            {
                return Err(GitError::invalid_input(format!(
                    "Local branch already exists: {}",
                    record.branch
                )));
            }
            args.extend([
                "--track".into(),
                "-b".into(),
                record.branch,
                "--".into(),
                destination,
                record.reference,
            ]);
        }
        WorktreeSource::Detached { reference } => {
            args.extend([
                "--detach".into(),
                "--".into(),
                destination,
                reference.as_str().to_owned(),
            ]);
        }
    }

    if let Some(parent) = request.destination.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).await.map_err(io_error)?;
        }
    }
    run_git(root, &args, None, context)
        .await
        .map_err(repository_error)?;

    let entries = list(root, context).await?;
    find_entry(&entries, &request.destination)
        .await
        .ok_or_else(|| GitError::Io {
            message: "Git did not register the new worktree".into(),
        })
}

/// Resolves the base revision of a new branch. A plain name uses the local
/// branch when it exists, otherwise the fetched `origin/` branch. An explicit
/// `origin/` reference prefers the fetched remote branch, while `refs/heads/`
/// selects the local branch only.
async fn resolve_base(root: &Path, base: &str, context: &GitContext) -> GitResult<String> {
    let explicit_local = base.strip_prefix("refs/heads/");
    let explicit_remote = base
        .strip_prefix("refs/remotes/origin/")
        .or_else(|| base.strip_prefix("origin/"));
    let name = explicit_local.or(explicit_remote).unwrap_or(base);
    let local = format!("{MAIN_BRANCH_PREFIX}{name}");
    let remote = format!("{REMOTE_PREFIX}{ORIGIN}/{name}");
    let use_remote = base.starts_with("origin/") || base.starts_with("refs/remotes/origin/");
    if use_remote {
        if ref_exists(root, &remote, context).await? {
            return Ok(remote);
        }
        if ref_exists(root, &local, context).await? {
            return Ok(local);
        }
    } else if ref_exists(root, &local, context).await? {
        return Ok(local);
    } else if !base.starts_with("refs/heads/") && ref_exists(root, &remote, context).await? {
        return Ok(remote);
    }
    Err(GitError::invalid_input(format!(
        "Base branch not found: {base}"
    )))
}

struct TrackingRecord {
    /// Local branch Git creates in the worktree.
    branch: String,
    /// Full remote-tracking reference.
    reference: String,
}

async fn resolve_tracking(
    root: &Path,
    requested: &str,
    context: &GitContext,
) -> GitResult<TrackingRecord> {
    let found = repository::refs(root, RefQuery::remote_branches(), context)
        .await?
        .into_iter()
        .find(|info| info.reference == requested || info.name == requested)
        .ok_or_else(|| GitError::invalid_input("Branch not found"))?;
    let rest = found
        .reference
        .strip_prefix(REMOTE_PREFIX)
        .ok_or_else(|| GitError::invalid_input("Invalid remote reference"))?;
    let (remote, branch) = rest
        .split_once('/')
        .ok_or_else(|| GitError::invalid_input("Invalid remote reference"))?;
    if remote.is_empty() || branch.is_empty() {
        return Err(GitError::invalid_input("Invalid remote reference"));
    }
    Ok(TrackingRecord {
        branch: branch.to_owned(),
        reference: found.reference,
    })
}

/// Reads the state of a worktree before closing it. No Git command runs in a
/// folder that is not a usable checkout: Git would find an enclosing repository
/// instead of reporting that the worktree is gone. Such a folder is reported
/// with `usable = false` so the application deletes its leftovers itself.
pub(crate) async fn inspect_removal(
    root: &Path,
    query: WorktreeRemovalQuery,
    context: &GitContext,
) -> GitResult<WorktreeRemovalCheck> {
    let entries = list(root, context).await?;
    let Some(entry) = find_entry(&entries, &query.path).await else {
        return Ok(WorktreeRemovalCheck {
            registered: false,
            worktree: None,
            usable: false,
            files: Vec::new(),
            commits: Vec::new(),
        });
    };
    let usable = is_usable_checkout(&entry.path).await;
    let files = if usable {
        dirty_files(&entry.path, context).await?
    } else {
        Vec::new()
    };
    let commits = unpublished_commits(
        root,
        entry.branch.as_deref(),
        query.fallback_base.as_deref(),
        context,
    )
    .await?;
    Ok(WorktreeRemovalCheck {
        registered: true,
        worktree: Some(entry),
        usable,
        files,
        commits,
    })
}

/// Removes a registered worktree and keeps its branch. A partially deleted
/// checkout is only unregistered: its leftover folder belongs to the
/// application.
pub(crate) async fn remove(
    root: &Path,
    request: RemoveWorktree,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<()> {
    let _guard = locks.acquire_network(root, context).await?;
    let entries = list(root, context).await?;
    let Some(position) = find_position(&entries, &request.path).await else {
        return Err(GitError::invalid_input("Worktree is not registered"));
    };
    let entry = &entries[position];
    if position == 0 || same_path(&entry.path, root).await {
        return Err(GitError::invalid_input(
            "The main worktree cannot be removed",
        ));
    }
    if !request.discard_changes {
        let files = dirty_files(&entry.path, context).await?;
        if !files.is_empty() {
            return Err(GitError::DirtyWorktree { files });
        }
    }
    if !is_usable_checkout(&entry.path).await {
        // Git already dropped the working tree; only the registration and the
        // leftover folder are left. Git never addresses the folder itself.
        prune_locked(root, context).await?;
        let remaining = list(root, context).await?;
        if find_position(&remaining, &entry.path).await.is_some() {
            // For example a locked entry: the developer must unlock it first.
            return Err(GitError::Failed {
                code: None,
                output: "Git kept the worktree registration".into(),
            });
        }
        return Ok(());
    }
    let mut args: Vec<String> = vec!["worktree".into(), "remove".into()];
    if request.discard_changes {
        args.push("--force".into());
    }
    args.push("--".into());
    // The registered path is the one Git compares, not the caller's spelling.
    args.push(entry.path.to_string_lossy().into_owned());
    run_git(root, &args, None, context)
        .await
        .map_err(repository_error)?;
    Ok(())
}

/// Drops registrations of worktrees whose folders are gone.
pub(crate) async fn prune(
    root: &Path,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<()> {
    let _guard = locks.acquire_network(root, context).await?;
    prune_locked(root, context).await
}

async fn prune_locked(root: &Path, context: &GitContext) -> GitResult<()> {
    run_git(root, &["worktree", "prune"], None, context)
        .await
        .map_err(repository_error)?;
    Ok(())
}

async fn find_entry(entries: &[WorktreeInfo], path: &Path) -> Option<WorktreeInfo> {
    find_position(entries, path)
        .await
        .map(|position| entries[position].clone())
}

async fn find_position(entries: &[WorktreeInfo], path: &Path) -> Option<usize> {
    for (position, entry) in entries.iter().enumerate() {
        if same_path(&entry.path, path).await {
            return Some(position);
        }
    }
    None
}

/// Compares paths as Git and the file system see them: resolved absolute paths,
/// lowercased on Windows because its file system is case-insensitive.
async fn same_path(left: &Path, right: &Path) -> bool {
    normalized(left).await == normalized(right).await
}

async fn normalized(path: &Path) -> PathBuf {
    let resolved = match fs::canonicalize(path).await {
        Ok(resolved) => resolved,
        Err(_) => match canonicalize_existing_prefix(path).await {
            Some(resolved) => resolved,
            None => std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()),
        },
    };
    PathBuf::from(normalized_text(&resolved))
}

#[cfg(windows)]
fn normalized_text(resolved: &Path) -> String {
    let mut text = resolved.to_string_lossy().into_owned();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        text = format!(r"\\{rest}");
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        text = rest.to_owned();
    }
    // Git may report a path with forward slashes; compare one spelling.
    text.replace('/', "\\").to_lowercase()
}

#[cfg(not(windows))]
fn normalized_text(resolved: &Path) -> String {
    resolved.to_string_lossy().into_owned()
}

/// Canonicalizes the nearest existing ancestor and appends the missing tail.
/// A removed folder has no path of its own, and the raw spellings around it can
/// differ: symlinked temp roots (`/var` -> `/private/var`) on macOS and short
/// names on Windows resolve differently once the leaf is gone. Resolving only
/// the existing prefix keeps both spellings equal.
async fn canonicalize_existing_prefix(path: &Path) -> Option<PathBuf> {
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut current = path;
    loop {
        if let Ok(resolved) = fs::canonicalize(current).await {
            let mut result = resolved;
            for component in missing.iter().rev() {
                result.push(component);
            }
            return Some(result);
        }
        missing.push(current.file_name()?.to_os_string());
        current = current.parent()?;
    }
}

/// Whether the folder is a checkout Git can address safely: it exists and its
/// `.git` link points at a Git directory that exists.
async fn is_usable_checkout(path: &Path) -> bool {
    let directory = match fs::metadata(path).await {
        Ok(metadata) => metadata.is_dir(),
        Err(_) => false,
    };
    if !directory {
        return false;
    }
    let dot_git = path.join(".git");
    match fs::metadata(&dot_git).await {
        Ok(metadata) if metadata.is_dir() => true,
        Ok(_) => match fs::read_to_string(&dot_git).await {
            Ok(link) => match git_dir_target(path, &link) {
                Some(target) => fs::metadata(target).await.is_ok(),
                None => false,
            },
            Err(_) => false,
        },
        Err(_) => false,
    }
}

/// Target of a `.git` file such as `gitdir: ../.git/worktrees/task`.
fn git_dir_target(checkout: &Path, link: &str) -> Option<PathBuf> {
    let target = link
        .lines()
        .find_map(|line| line.trim().strip_prefix("gitdir:"))?
        .trim();
    if target.is_empty() {
        return None;
    }
    let target = PathBuf::from(target);
    Some(if target.is_absolute() {
        target
    } else {
        checkout.join(target)
    })
}

/// Changed tracked files and new files Git would commit. Git-ignored files are
/// not reported: they go with the folder.
async fn dirty_files(path: &Path, context: &GitContext) -> GitResult<Vec<PathBuf>> {
    if !is_usable_checkout(path).await {
        return Ok(Vec::new());
    }
    Ok(repository::status(path, context)
        .await?
        .changes
        .into_iter()
        .map(|change| change.path)
        .collect())
}

/// Commits of `branch` that no remote reference contains. Without any remote
/// reference the work's base branch is the baseline, as before.
async fn unpublished_commits(
    root: &Path,
    branch: Option<&str>,
    fallback_base: Option<&str>,
    context: &GitContext,
) -> GitResult<Vec<CommitId>> {
    let Some(branch) = branch else {
        return Ok(Vec::new());
    };
    let reference = format!("{MAIN_BRANCH_PREFIX}{branch}");
    if !ref_exists(root, &reference, context).await? {
        return Ok(Vec::new());
    }
    let remotes: Vec<String> = repository::refs(root, RefQuery::remote_branches(), context)
        .await?
        .into_iter()
        .map(|info| info.reference)
        .collect();
    let excluded = if remotes.is_empty() {
        match fallback_base {
            Some(base) => {
                let base = base.strip_prefix("origin/").unwrap_or(base);
                let local = format!("{MAIN_BRANCH_PREFIX}{base}");
                if ref_exists(root, &local, context).await? {
                    vec![local]
                } else {
                    Vec::new()
                }
            }
            None => Vec::new(),
        }
    } else {
        remotes
    };

    let mut args: Vec<String> = vec!["rev-list".into(), reference];
    if !excluded.is_empty() {
        args.push("--not".into());
        args.extend(excluded);
    }
    let output = run_git_read(root, &args, None, context)
        .await
        .map_err(repository_error)?;
    let mut commits = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        commits.push(CommitId::new(line).map_err(|_| GitError::Io {
            message: "Git returned an invalid commit".into(),
        })?);
    }
    Ok(commits)
}

async fn ref_exists(root: &Path, reference: &str, context: &GitContext) -> GitResult<bool> {
    match run_git_read(
        root,
        &["show-ref", "--verify", "--quiet", reference],
        None,
        context,
    )
    .await
    {
        Ok(_) => Ok(true),
        Err(GitError::Failed { .. }) => Ok(false),
        Err(error) => Err(repository_error(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_entries_with_separators() {
        let output = b"worktree C:/repo\0HEAD 0123456789abcdef0123456789abcdef01234567\0branch refs/heads/main\0\0\
worktree C:/tasks/one\0HEAD 0123456789abcdef0123456789abcdef01234567\0detached\0locked reason\0\0\
worktree C:/gone\0HEAD 0123456789abcdef0123456789abcdef01234567\0branch refs/heads/feature\0prunable gitdir file points to non-existent location\0";
        let records = parse_records(output);
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].path.as_deref(), Some(Path::new("C:/repo")));
        assert_eq!(records[0].reference.as_deref(), Some("refs/heads/main"));
        assert!(records[1].detached);
        assert!(records[1].locked);
        assert_eq!(records[1].lock_reason.as_deref(), Some("reason"));
        assert!(records[2].prunable);
        assert_eq!(
            records[2].prune_reason.as_deref(),
            Some("gitdir file points to non-existent location")
        );
    }

    #[test]
    fn parses_porcelain_entries_without_extra_nul() {
        let output = b"worktree C:/repo\0HEAD 0123456789abcdef0123456789abcdef01234567\0branch refs/heads/main\0worktree C:/tasks/one\0HEAD 0123456789abcdef0123456789abcdef01234567\0branch refs/heads/task\0";
        let records = parse_records(output);
        assert_eq!(records.len(), 2);
        assert_eq!(records[1].path.as_deref(), Some(Path::new("C:/tasks/one")));
        assert_eq!(records[1].reference.as_deref(), Some("refs/heads/task"));
    }

    #[tokio::test]
    async fn removed_folder_spellings_resolve_to_the_same_path() {
        let directory = tempfile::TempDir::new().expect("temp directory");
        let missing = directory.path().join("worktree").join("gone");
        assert!(fs::metadata(&missing).await.is_err());

        let alternate = PathBuf::from(missing.to_string_lossy().replace('\\', "/"));
        assert!(same_path(&missing, &alternate).await);

        #[cfg(windows)]
        {
            let uppercased = PathBuf::from(missing.to_string_lossy().to_uppercase());
            assert!(same_path(&missing, &uppercased).await);
        }
    }

    #[test]
    fn reads_git_dir_link_target() {
        assert_eq!(
            git_dir_target(
                Path::new("/work/task"),
                "gitdir: /repo/.git/worktrees/task\n"
            ),
            Some(PathBuf::from("/repo/.git/worktrees/task"))
        );
        assert_eq!(
            git_dir_target(
                Path::new("/work/task"),
                "gitdir: ../repo/.git/worktrees/task"
            ),
            Some(PathBuf::from("/work/task/../repo/.git/worktrees/task"))
        );
        assert_eq!(git_dir_target(Path::new("/work/task"), ""), None);
    }
}
