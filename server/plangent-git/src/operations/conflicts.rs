//! Unfinished Git operations and the resolution of their conflicts.
//!
//! The state is read from the files Git keeps while a merge, rebase,
//! cherry-pick or revert is stopped. A resolution and a continue or abort run
//! under the checkout lock and re-read that state, so a stale caller cannot
//! write after the developer finished the operation in their own Git client.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::fs;

use crate::contract::{
    ChangeKind, CommitId, ConflictCommit, ConflictFile, ConflictKind, ConflictOnto, ConflictSide,
    ConflictState, ConflictStep, GitContext, GitError, GitResult, IndexStage, IndexStages,
    IntegrationOutcome, Resolution, StatusEntry,
};
use crate::operations::locks::LockManager;
use crate::operations::process::{run_git, run_git_read, run_git_with_env};
use crate::operations::repository::{self, normalize_relative_path, repository_error};

const ORIGIN_PREFIX: &str = "origin/";

fn trim(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

fn io_error(error: std::io::Error) -> GitError {
    GitError::Io {
        message: error.to_string(),
    }
}

async fn exists(path: &Path) -> bool {
    fs::metadata(path).await.is_ok()
}

/// Trimmed contents of one of Git's operation files; `None` when it is absent
/// or empty.
async fn read_metadata(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).await.ok()?;
    let text = text.trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Paths of the files Git keeps while an operation is stopped.
struct GitPaths {
    rebase_merge: PathBuf,
    rebase_apply: PathBuf,
    merge_head: PathBuf,
    cherry_pick_head: PathBuf,
    revert_head: PathBuf,
}

async fn git_paths(root: &Path, context: &GitContext) -> GitResult<GitPaths> {
    let output = run_git_read(
        root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "rebase-merge",
            "--git-path",
            "rebase-apply",
            "--git-path",
            "MERGE_HEAD",
            "--git-path",
            "CHERRY_PICK_HEAD",
            "--git-path",
            "REVERT_HEAD",
        ],
        None,
        context,
    )
    .await
    .map_err(repository_error)?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut lines = text.lines();
    let mut next = || PathBuf::from(lines.next().unwrap_or_default().trim());
    Ok(GitPaths {
        rebase_merge: next(),
        rebase_apply: next(),
        merge_head: next(),
        cherry_pick_head: next(),
        revert_head: next(),
    })
}

async fn current_branch(root: &Path, context: &GitContext) -> GitResult<Option<String>> {
    match run_git_read(
        root,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
        None,
        context,
    )
    .await
    {
        Ok(output) => {
            let branch = trim(&output.stdout);
            Ok((!branch.is_empty()).then_some(branch))
        }
        // A detached HEAD is a normal state, not a failure.
        Err(GitError::Failed { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Short name of a local or remote reference pointing at the commit. Remote
/// references win so a replayed `origin/feature` keeps its remote form.
async fn ref_name(
    root: &Path,
    commit: &CommitId,
    context: &GitContext,
) -> GitResult<Option<String>> {
    let output = match run_git_read(
        root,
        &[
            "for-each-ref",
            "--points-at",
            commit.as_str(),
            "--format=%(refname:short)",
            "refs/heads/",
            "refs/remotes/",
        ],
        None,
        context,
    )
    .await
    {
        Ok(output) => output,
        Err(GitError::Failed { .. }) => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok(choose_ref(String::from_utf8_lossy(&output.stdout).lines()))
}

fn choose_ref<'a>(names: impl Iterator<Item = &'a str>) -> Option<String> {
    let names: Vec<String> = names
        .map(str::trim)
        .filter(|name| !name.is_empty() && !name.ends_with("/HEAD"))
        .map(str::to_owned)
        .collect();
    names
        .iter()
        .find(|name| name.starts_with(ORIGIN_PREFIX))
        .cloned()
        .or_else(|| names.first().cloned())
}

struct CommitDetails {
    id: CommitId,
    subject: String,
    message: Option<String>,
    name: Option<String>,
}

/// Subject, full message and reference of the commit a stopped operation
/// applies.
async fn commit_details(
    root: &Path,
    reference: &str,
    context: &GitContext,
) -> GitResult<Option<CommitDetails>> {
    let revision = format!("{reference}^{{commit}}");
    let output = match run_git_read(
        root,
        &["rev-parse", "--verify", "--quiet", revision.as_str()],
        None,
        context,
    )
    .await
    {
        Ok(output) => output,
        Err(GitError::Failed { .. }) => return Ok(None),
        Err(error) => return Err(error),
    };
    let value = trim(&output.stdout);
    if value.is_empty() {
        return Ok(None);
    }
    let id = CommitId::new(value).map_err(|_| GitError::Io {
        message: "Git returned an invalid commit".into(),
    })?;
    let log = run_git_read(
        root,
        &["log", "-1", "--format=%s%x00%B", id.as_str(), "--"],
        None,
        context,
    )
    .await
    .map_err(repository_error)?;
    let text = String::from_utf8_lossy(&log.stdout);
    let (subject, message) = match text.split_once('\0') {
        Some((subject, message)) => (subject.to_owned(), message.trim().to_owned()),
        None => (text.trim().to_owned(), String::new()),
    };
    let name = ref_name(root, &id, context).await?;
    Ok(Some(CommitDetails {
        id,
        subject,
        message: (!message.is_empty()).then_some(message),
        name,
    }))
}

fn into_commit(details: CommitDetails) -> (ConflictCommit, Option<String>) {
    (
        ConflictCommit {
            id: details.id,
            subject: details.subject,
            name: details.name,
        },
        details.message,
    )
}

fn conflicted_files_from(entries: &[StatusEntry]) -> Vec<ConflictFile> {
    entries
        .iter()
        .filter(|entry| entry.status == ChangeKind::Unmerged)
        .map(|entry| ConflictFile {
            path: entry.path.clone(),
            code: format!("{}{}", entry.index_status, entry.worktree_status),
        })
        .collect()
}

fn parse_rebase_step(done: &str, total: &str) -> Option<ConflictStep> {
    let done = done.trim().parse().ok()?;
    let total = total.trim().parse().ok()?;
    (total > 0).then_some(ConflictStep { done, total })
}

async fn rebase_state(
    root: &Path,
    directory: &Path,
    merge_backend: bool,
    files: Vec<ConflictFile>,
    context: &GitContext,
) -> GitResult<ConflictState> {
    let branch = read_metadata(&directory.join("head-name"))
        .await
        .map(|name| match name.strip_prefix("refs/heads/") {
            Some(branch) => branch.to_owned(),
            None => name,
        });
    let onto = match read_metadata(&directory.join("onto")).await {
        Some(value) => match CommitId::new(value) {
            Ok(id) => Some(ConflictOnto {
                name: ref_name(root, &id, context).await?,
                id,
            }),
            Err(_) => None,
        },
        None => None,
    };
    let (done, total) = if merge_backend {
        ("msgnum", "end")
    } else {
        ("next", "last")
    };
    let step = match (
        read_metadata(&directory.join(done)).await,
        read_metadata(&directory.join(total)).await,
    ) {
        (Some(done), Some(total)) => parse_rebase_step(&done, &total),
        _ => None,
    };
    let details = commit_details(root, "REBASE_HEAD", context).await?;
    let (commit, message) = match details {
        Some(details) => {
            let (commit, message) = into_commit(details);
            (Some(commit), message)
        }
        None => (None, None),
    };
    Ok(ConflictState {
        kind: ConflictKind::Rebase,
        branch,
        commit,
        onto,
        step,
        message,
        files,
    })
}

/// Reads the unfinished operation, its unmerged paths and the commit it
/// applies; `None` when no operation is running.
pub(crate) async fn state(root: &Path, context: &GitContext) -> GitResult<Option<ConflictState>> {
    // The operation files and the changes-only status are independent, and a
    // clean checkout only needs them to decide there is nothing to resolve.
    let (paths, entries) =
        tokio::join!(git_paths(root, context), repository::changes(root, context));
    let paths = paths?;
    let entries = entries?;
    let conflicts = conflicted_files_from(&entries);
    if exists(&paths.rebase_merge).await {
        return rebase_state(root, &paths.rebase_merge, true, conflicts, context)
            .await
            .map(Some);
    }
    if exists(&paths.rebase_apply).await {
        // `git am` uses the same folder; it is not a rebase and is not managed
        // by this module.
        if exists(&paths.rebase_apply.join("applying")).await {
            return Ok(None);
        }
        return rebase_state(root, &paths.rebase_apply, false, conflicts, context)
            .await
            .map(Some);
    }
    let operations = [
        (&paths.merge_head, ConflictKind::Merge, "MERGE_HEAD"),
        (
            &paths.cherry_pick_head,
            ConflictKind::CherryPick,
            "CHERRY_PICK_HEAD",
        ),
        (&paths.revert_head, ConflictKind::Revert, "REVERT_HEAD"),
    ];
    for (path, kind, reference) in operations {
        if exists(path).await {
            let branch = current_branch(root, context).await?;
            let details = commit_details(root, reference, context).await?;
            let (commit, message) = match details {
                Some(details) => {
                    let (commit, message) = into_commit(details);
                    (Some(commit), message)
                }
                None => (None, None),
            };
            return Ok(Some(ConflictState {
                kind,
                branch,
                commit,
                onto: None,
                step: None,
                message,
                files: conflicts,
            }));
        }
    }

    if conflicts.is_empty() {
        return Ok(None);
    }
    let branch = current_branch(root, context).await?;
    Ok(Some(ConflictState {
        kind: ConflictKind::Unmerged,
        branch,
        commit: None,
        onto: None,
        step: None,
        message: None,
        files: conflicts,
    }))
}

struct StageRecord {
    mode: u32,
    object: String,
    stage: u8,
    path: String,
}

fn parse_stage_records(bytes: &[u8]) -> Vec<StageRecord> {
    let mut records = Vec::new();
    for record in bytes.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        let Some(tab) = record.iter().position(|byte| *byte == b'\t') else {
            continue;
        };
        let header = String::from_utf8_lossy(&record[..tab]);
        let path = String::from_utf8_lossy(&record[tab + 1..]).into_owned();
        let mut fields = header.split(' ');
        let (Some(mode), Some(object), Some(stage)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let (Ok(mode), Ok(stage)) = (u32::from_str_radix(mode, 8), stage.parse::<u8>()) else {
            continue;
        };
        records.push(StageRecord {
            mode,
            object: object.to_owned(),
            stage,
            path,
        });
    }
    records
}

async fn read_stages(root: &Path, relative: &str, context: &GitContext) -> GitResult<IndexStages> {
    let output = run_git_read(
        root,
        &["ls-files", "-u", "-z", "--", relative],
        None,
        context,
    )
    .await
    .map_err(repository_error)?;
    let mut stages = IndexStages::default();
    for record in parse_stage_records(&output.stdout) {
        // `ls-files` accepts a folder as a pathspec too; only the requested
        // file is a conflict of this operation.
        if record.path != relative {
            continue;
        }
        let content = run_git_read(
            root,
            &["cat-file", "blob", record.object.as_str()],
            None,
            context,
        )
        .await
        .map_err(repository_error)?;
        let stage = IndexStage {
            content: content.stdout,
            mode: record.mode,
        };
        match record.stage {
            1 => stages.ancestor = Some(stage),
            2 => stages.ours = Some(stage),
            3 => stages.theirs = Some(stage),
            _ => {}
        }
    }
    Ok(stages)
}

/// Ancestor, ours and theirs versions of a conflicted path.
pub(crate) async fn read_index_stages(
    root: &Path,
    path: &Path,
    context: &GitContext,
) -> GitResult<IndexStages> {
    let relative = normalize_relative_path(path)?;
    read_stages(root, &relative, context).await
}

fn same_path(path: &Path, relative: &str) -> bool {
    let text = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        text.eq_ignore_ascii_case(relative)
    } else {
        text == relative
    }
}

async fn stage_path(root: &Path, relative: &str, context: &GitContext) -> GitResult<()> {
    run_git(root, &["add", "-A", "--", relative], None, context)
        .await
        .map(|_| ())
        .map_err(repository_error)
}

async fn remove_working_file(root: &Path, relative: &str) -> GitResult<()> {
    let full = root.join(relative);
    match fs::remove_file(&full).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(GitError::Io {
            message: format!("{}: {error}", full.display()),
        }),
    }
}

async fn write_file(
    root: &Path,
    relative: &str,
    content: &[u8],
    mode: Option<u32>,
) -> GitResult<()> {
    let full = root.join(relative);
    if let Some(parent) = full.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).await.map_err(io_error)?;
        }
    }
    // A symlink at the resolved path is replaced, never written through: its
    // target may be outside the checkout.
    if let Ok(metadata) = fs::symlink_metadata(&full).await {
        if metadata.file_type().is_symlink() {
            fs::remove_file(&full).await.map_err(io_error)?;
        }
    }
    fs::write(&full, content).await.map_err(io_error)?;
    if let Some(mode) = mode {
        set_mode(&full, mode)?;
    }
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> GitResult<()> {
    use std::os::unix::fs::PermissionsExt;
    // A resolved file is either executable or not; other Git mode bits belong
    // to the file type, which the working tree keeps.
    let permissions = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(permissions)).map_err(io_error)
}

/// Windows has no executable bit; Git derives the mode from the file type.
#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> GitResult<()> {
    Ok(())
}

/// Writes one recorded stage to the working tree. An empty stage means that
/// side deleted the file, so the working file is removed as well.
async fn resolve_from_stage(
    root: &Path,
    relative: &str,
    side: ConflictSide,
    context: &GitContext,
) -> GitResult<()> {
    let stages = read_stages(root, relative, context).await?;
    let (number, stage) = match side {
        ConflictSide::Ancestor => (1, stages.ancestor),
        ConflictSide::Ours => (2, stages.ours),
        ConflictSide::Theirs => (3, stages.theirs),
    };
    if stage.is_some() {
        let checkout = format!("--stage={number}");
        run_git(
            root,
            &["checkout-index", "-f", checkout.as_str(), "--", relative],
            None,
            context,
        )
        .await
        .map_err(repository_error)?;
    } else {
        remove_working_file(root, relative).await?;
    }
    stage_path(root, relative, context).await
}

/// Records a resolution in the index.
pub(crate) async fn update_resolution(
    root: &Path,
    resolution: Resolution,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<()> {
    let _guard = locks.acquire_checkout(root, context).await?;
    let state = state(root, context)
        .await?
        .ok_or(GitError::NoOperationInProgress)?;
    let relative = normalize_relative_path(resolution.path())?;
    if !state
        .files
        .iter()
        .any(|file| same_path(&file.path, &relative))
    {
        return Err(GitError::invalid_input(format!(
            "Path is not conflicted: {relative}"
        )));
    }
    match resolution {
        Resolution::Worktree { .. } => stage_path(root, &relative, context).await,
        Resolution::Stage { stage, .. } => {
            resolve_from_stage(root, &relative, stage, context).await
        }
        Resolution::Content { content, mode, .. } => {
            write_file(root, &relative, &content, mode).await?;
            stage_path(root, &relative, context).await
        }
    }
}

/// Continues the stopped operation. A conflict of the next commit is returned
/// as a stopped outcome rather than an error.
pub(crate) async fn continue_operation(
    root: &Path,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<IntegrationOutcome> {
    let _guard = locks.acquire_checkout(root, context).await?;
    let state = state(root, context)
        .await?
        .ok_or(GitError::NoOperationInProgress)?;
    let args: &[&str] = match state.kind {
        ConflictKind::Merge => &["merge", "--continue"],
        ConflictKind::Rebase => &["rebase", "--continue"],
        ConflictKind::CherryPick => &["cherry-pick", "--continue"],
        ConflictKind::Revert => &["revert", "--continue"],
        ConflictKind::Unmerged => return Err(GitError::NoOperationInProgress),
    };
    if !state.files.is_empty() {
        let names = state
            .files
            .iter()
            .map(|file| file.path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(GitError::Conflict {
            output: format!("Unresolved conflicts: {names}"),
        });
    }
    match run_git_with_env(root, args, None, context, &[("GIT_EDITOR", "true")]).await {
        Ok(output) => Ok(IntegrationOutcome {
            output: output.output,
            conflict: false,
        }),
        Err(GitError::Conflict { output }) => Ok(IntegrationOutcome {
            output,
            conflict: true,
        }),
        Err(error) => Err(error),
    }
}

/// Aborts the stopped operation and restores the checkout it started from.
pub(crate) async fn abort_operation(
    root: &Path,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<()> {
    let _guard = locks.acquire_checkout(root, context).await?;
    let state = state(root, context)
        .await?
        .ok_or(GitError::NoOperationInProgress)?;
    let args: &[&str] = match state.kind {
        ConflictKind::Merge => &["merge", "--abort"],
        ConflictKind::Rebase => &["rebase", "--abort"],
        ConflictKind::CherryPick => &["cherry-pick", "--abort"],
        ConflictKind::Revert => &["revert", "--abort"],
        // Unmerged entries without an operation have nothing to abort.
        ConflictKind::Unmerged => return Err(GitError::NoOperationInProgress),
    };
    run_git(root, args, None, context)
        .await
        .map(|_| ())
        .map_err(repository_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ls_files_stage_records() {
        let output = b"100644 abcdef0123456789abcdef0123456789abcdef01 1\tfile.txt\0\
100755 1234567890123456789012345678901234567890 2\tfolder/file.txt\0\
120000 deadbeefdeadbeefdeadbeefdeadbeefdeadbeef 3\tlink\0";
        let records = parse_stage_records(output);
        assert_eq!(records.len(), 3);
        assert_eq!(
            (records[0].mode, records[0].stage, records[0].path.as_str()),
            (0o100644, 1, "file.txt")
        );
        assert_eq!(
            (records[1].mode, records[1].stage, records[1].path.as_str()),
            (0o100755, 2, "folder/file.txt")
        );
        assert_eq!(
            (records[2].mode, records[2].stage, records[2].path.as_str()),
            (0o120000, 3, "link")
        );
    }

    #[test]
    fn ignores_malformed_stage_records() {
        assert!(parse_stage_records(b"not a record\0").is_empty());
        assert!(parse_stage_records(b"100644 abc 1\0").is_empty());
        assert!(parse_stage_records(b"100644 abc x\tfile.txt\0").is_empty());
        assert!(parse_stage_records(b"").is_empty());
    }

    #[test]
    fn chooses_a_remote_reference_and_skips_symbolic_heads() {
        assert_eq!(
            choose_ref(["feature"].into_iter()).as_deref(),
            Some("feature")
        );
        assert_eq!(
            choose_ref(["feature", "origin/feature"].into_iter()).as_deref(),
            Some("origin/feature")
        );
        assert_eq!(
            choose_ref(["origin/HEAD", "main"].into_iter()).as_deref(),
            Some("main")
        );
        assert_eq!(choose_ref(["origin/HEAD"].into_iter()), None);
        assert_eq!(choose_ref(std::iter::empty::<&str>()), None);
    }

    #[test]
    fn parses_rebase_steps() {
        assert_eq!(
            parse_rebase_step("1", "2"),
            Some(ConflictStep { done: 1, total: 2 })
        );
        assert_eq!(parse_rebase_step("0", "0"), None);
        assert_eq!(parse_rebase_step("x", "2"), None);
        assert_eq!(parse_rebase_step("1", ""), None);
    }

    #[test]
    fn keeps_only_unmerged_entries_with_their_codes() {
        let entry = |path: &str, status, index: char, worktree: char| StatusEntry {
            path: PathBuf::from(path),
            original_path: None,
            status,
            index_status: index,
            worktree_status: worktree,
        };
        let entries = vec![
            entry("a.txt", ChangeKind::Unmerged, 'U', 'U'),
            entry("b.txt", ChangeKind::Modified, 'M', '.'),
            entry("c.txt", ChangeKind::Unmerged, 'D', 'U'),
        ];
        assert_eq!(
            conflicted_files_from(&entries),
            vec![
                ConflictFile {
                    path: PathBuf::from("a.txt"),
                    code: "UU".into(),
                },
                ConflictFile {
                    path: PathBuf::from("c.txt"),
                    code: "DU".into(),
                },
            ]
        );
    }

    #[test]
    fn compares_conflicted_paths_by_their_git_form() {
        assert!(same_path(Path::new("folder/file.txt"), "folder/file.txt"));
        assert!(same_path(Path::new("folder\\file.txt"), "folder/file.txt"));
        assert!(!same_path(Path::new("other.txt"), "folder/file.txt"));
    }
}
