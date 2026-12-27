//! The index, branches, stashes, tags, commits and integrations.
//!
//! Every write takes the checkout lock, then checks the current Git state and
//! the operation conditions. Branch names pass the shared
//! `git check-ref-format --branch` validator, so a name that Git would shorten
//! contextually (`@{-1}`) or reject never reaches a ref update or a checkout.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::fs;

use crate::commit_message;
use crate::contract::{
    AmendRequest, BranchAction, BranchOutcome, BranchTarget, ChangeKind, CherryPickRequest,
    CommitId, CommitMessageInput, CommitMessageRequest, CommitMessageSettings, CommitOutcome,
    CommitPlan, CommitPlanOutcome, CommitPlanStop, CommitPlanStopKind, CommitRequest,
    CommitViolation, CreatedCommit, DiffQuery, DiffRange, DiscardRequest, GitContext, GitError,
    GitResult, IntegrationOutcome, InternalRefAction, MergeRequest, PreparedCommitMessage,
    RebaseRequest, RefPair, RefQuery, RepositoryStatus, ResetMode, ResetOutcome, ResetRequest,
    RevertRequest, Revision, RollbackCommits, SquashRequest, StashAction, StashKind, StashOutcome,
    TagAction, TagOutcome, TreeSnapshot, ViolationKind,
};
use crate::operations::locks::LockManager;
use crate::operations::process::{run_git, run_git_read, run_git_with_env};
use crate::operations::remotes;
use crate::operations::repository::{self, normalize_relative_path, repository_error};

const MAX_PATHS: usize = 10_000;
const MAX_PLAN_COMMITS: usize = 1_000;
const ORIGIN: &str = "origin";

fn trim(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

fn io_error(error: std::io::Error) -> GitError {
    GitError::Io {
        message: error.to_string(),
    }
}

/// Validates selected repository-relative paths and returns them with forward
/// slashes, the form Git pathspecs use.
fn validate_paths(paths: &[PathBuf]) -> GitResult<Vec<String>> {
    if paths.is_empty() || paths.len() > MAX_PATHS {
        return Err(GitError::invalid_input("Choose files"));
    }
    paths
        .iter()
        .map(|path| normalize_relative_path(path))
        .collect()
}

async fn current_head(root: &Path, context: &GitContext) -> GitResult<Option<CommitId>> {
    match run_git_read(
        root,
        &["rev-parse", "--verify", "--quiet", "HEAD"],
        None,
        context,
    )
    .await
    .map_err(repository_error)
    {
        Ok(output) => {
            let value = trim(&output.stdout);
            if value.is_empty() {
                Ok(None)
            } else {
                CommitId::new(value).map(Some).map_err(|_| GitError::Io {
                    message: "Git returned an invalid commit".into(),
                })
            }
        }
        Err(GitError::Failed { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

async fn require_head(root: &Path, context: &GitContext) -> GitResult<CommitId> {
    current_head(root, context)
        .await?
        .ok_or_else(|| GitError::Io {
            message: "Git did not report HEAD".into(),
        })
}

async fn exists(path: &str) -> bool {
    !path.is_empty() && fs::metadata(path).await.is_ok()
}

/// Refuses a write while the developer's own merge, rebase, cherry-pick, revert
/// or conflict resolution is unfinished.
pub(crate) async fn assert_no_operation(root: &Path, context: &GitContext) -> GitResult<()> {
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
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines().map(str::trim);
    let rebase_merge = lines.next().unwrap_or_default().to_owned();
    let rebase_apply = lines.next().unwrap_or_default().to_owned();
    let merge_head = lines.next().unwrap_or_default().to_owned();
    let cherry_pick_head = lines.next().unwrap_or_default().to_owned();
    let revert_head = lines.next().unwrap_or_default().to_owned();

    if exists(&rebase_merge).await {
        return Err(operation("rebase"));
    }
    if exists(&rebase_apply).await {
        // `git am` uses the same folder; it is not a rebase.
        let applying = Path::new(&rebase_apply).join("applying");
        if !fs::metadata(applying).await.is_ok() {
            return Err(operation("rebase"));
        }
    }
    if exists(&merge_head).await {
        return Err(operation("merge"));
    }
    if exists(&cherry_pick_head).await {
        return Err(operation("cherry-pick"));
    }
    if exists(&revert_head).await {
        return Err(operation("revert"));
    }

    let status = repository::status(root, context).await?;
    if status
        .changes
        .iter()
        .any(|change| change.status == ChangeKind::Unmerged)
    {
        return Err(operation("conflict resolution"));
    }
    Ok(())
}

fn operation(name: &str) -> GitError {
    GitError::OperationInProgress {
        operation: name.to_owned(),
    }
}

async fn require_clean_worktree(root: &Path, context: &GitContext) -> GitResult<()> {
    let status = repository::status(root, context).await?;
    if status.changes.is_empty() {
        Ok(())
    } else {
        Err(GitError::DirtyWorktree {
            files: status
                .changes
                .into_iter()
                .map(|change| change.path)
                .collect(),
        })
    }
}

/// Adds the selected paths, or refreshes the whole index for an empty list.
async fn stage_locked(root: &Path, paths: &[String], context: &GitContext) -> GitResult<()> {
    let mut args: Vec<String> = vec!["add".into(), "-A".into(), "--".into()];
    args.extend(paths.iter().cloned());
    run_git(root, &args, None, context)
        .await
        .map_err(repository_error)?;
    Ok(())
}

pub(crate) async fn stage(
    root: &Path,
    paths: &[PathBuf],
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<()> {
    let paths = validate_paths(paths)?;
    let _guard = locks.acquire_checkout(root, context).await?;
    stage_locked(root, &paths, context).await
}

pub(crate) async fn unstage(
    root: &Path,
    paths: &[PathBuf],
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<()> {
    let paths = validate_paths(paths)?;
    let _guard = locks.acquire_checkout(root, context).await?;
    if current_head(root, context).await?.is_some() {
        let mut args: Vec<String> = vec!["reset".into(), "-q".into(), "HEAD".into(), "--".into()];
        args.extend(paths);
        run_git(root, &args, None, context)
            .await
            .map_err(repository_error)?;
    } else {
        // `reset` needs a commit; `rm --cached --ignore-unmatch` also tolerates
        // paths that were never staged.
        let mut args: Vec<String> = vec![
            "rm".into(),
            "--cached".into(),
            "-r".into(),
            "--ignore-unmatch".into(),
            "--".into(),
        ];
        args.extend(paths);
        run_git(root, &args, None, context)
            .await
            .map_err(repository_error)?;
    }
    Ok(())
}

pub(crate) async fn discard(
    root: &Path,
    request: DiscardRequest,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<()> {
    let paths = validate_paths(&request.paths)?;
    let _guard = locks.acquire_checkout(root, context).await?;
    assert_no_operation(root, context).await?;
    discard_locked(root, &paths, context).await
}

/// Restores tracked files and deletes new ones. The caller holds the lock.
async fn discard_locked(root: &Path, paths: &[String], context: &GitContext) -> GitResult<()> {
    let mut tracked: HashSet<String> = HashSet::new();
    if current_head(root, context).await?.is_some() {
        let mut args: Vec<String> = vec![
            "ls-tree".into(),
            "-r".into(),
            "--name-only".into(),
            "-z".into(),
            "HEAD".into(),
            "--".into(),
        ];
        args.extend(paths.iter().cloned());
        let output = run_git_read(root, &args, None, context)
            .await
            .map_err(repository_error)?;
        tracked = String::from_utf8_lossy(&output.stdout)
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect();
    }

    let (known, added): (Vec<&String>, Vec<&String>) =
        paths.iter().partition(|path| tracked.contains(*path));
    if !known.is_empty() {
        let mut args: Vec<String> = vec![
            "restore".into(),
            "--source=HEAD".into(),
            "--staged".into(),
            "--worktree".into(),
            "--".into(),
        ];
        args.extend(known.into_iter().cloned());
        run_git(root, &args, None, context)
            .await
            .map_err(repository_error)?;
    }
    if !added.is_empty() {
        let mut args: Vec<String> = vec![
            "rm".into(),
            "--cached".into(),
            "-r".into(),
            "--ignore-unmatch".into(),
            "-q".into(),
            "--".into(),
        ];
        args.extend(added.iter().map(|path| (*path).clone()));
        run_git(root, &args, None, context)
            .await
            .map_err(repository_error)?;
        for path in added {
            remove_path(&root.join(path)).await?;
        }
    }
    Ok(())
}

async fn remove_path(path: &Path) -> GitResult<()> {
    match fs::remove_dir_all(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => match fs::remove_file(path).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error(error)),
        },
    }
}

pub(crate) fn prepare_commit_message(
    request: CommitMessageRequest,
) -> GitResult<PreparedCommitMessage> {
    commit_message::prepare_message(&request.input, &request.settings)
}

pub(crate) fn validate_commit_message(
    message: &str,
    settings: &CommitMessageSettings,
) -> GitResult<Vec<CommitViolation>> {
    commit_message::validate_message(message, settings)
}

pub(crate) fn clean_commit_message(
    message: &str,
    settings: &CommitMessageSettings,
) -> GitResult<String> {
    commit_message::clean_message(message, settings)
}

pub(crate) async fn commit(
    root: &Path,
    request: CommitRequest,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<CommitOutcome> {
    let paths = if request.paths.is_empty() {
        Vec::new()
    } else {
        validate_paths(&request.paths)?
    };
    let _guard = locks.acquire_checkout(root, context).await?;
    assert_no_operation(root, context).await?;
    commit_locked(root, &request, &paths, context).await
}

/// Applies the project message policy and returns the commit message Git must
/// write. Validation happens before any index or ref change.
fn prepare_commit_policy(
    input: &CommitMessageInput,
    settings: &CommitMessageSettings,
    allow_forbidden: bool,
) -> GitResult<String> {
    let prepared = commit_message::prepare_message(input, settings)?;
    if prepared.message.encode_utf16().count() > 1024 * 1024 {
        return Err(GitError::invalid_input("Commit message too large"));
    }
    if !allow_forbidden {
        let forbidden: Vec<_> = prepared
            .violations
            .iter()
            .filter(|violation| violation.kind == ViolationKind::Forbidden)
            .cloned()
            .collect();
        if !forbidden.is_empty() {
            return Err(GitError::ForbiddenMessage {
                violations: forbidden,
            });
        }
    }
    Ok(prepared.message)
}

/// Creates one commit. The caller holds the lock and has already checked that
/// no other Git operation is in progress and validated `paths`.
async fn commit_locked(
    root: &Path,
    request: &CommitRequest,
    paths: &[String],
    context: &GitContext,
) -> GitResult<CommitOutcome> {
    // Validate before staging so a refused message changes nothing.
    let prepared =
        prepare_commit_policy(&request.input, &request.settings, request.allow_forbidden)?;
    if !paths.is_empty() {
        stage_locked(root, paths, context).await?;
    }

    let mut args: Vec<String> = vec![
        "commit".into(),
        "--cleanup=verbatim".into(),
        "--file=-".into(),
    ];
    if request.skip_hooks {
        args.push("--no-verify".into());
    }
    if !paths.is_empty() {
        args.push("--only".into());
        args.push("--".into());
        for path in paths {
            args.push(format!(":(literal){path}"));
        }
    }
    let message = format!("{prepared}\n");
    let output = run_git(root, &args, Some(message.as_bytes()), context)
        .await
        .map_err(repository_error)?;
    Ok(CommitOutcome {
        commit: require_head(root, context).await?,
        output: output.output,
    })
}

/// Rewrites the last commit with optionally selected paths and message.
pub(crate) async fn amend(
    root: &Path,
    request: AmendRequest,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<CommitOutcome> {
    let paths = if request.paths.is_empty() {
        Vec::new()
    } else {
        validate_paths(&request.paths)?
    };
    let _guard = locks.acquire_checkout(root, context).await?;
    assert_no_operation(root, context).await?;
    require_head(root, context).await?;
    let message = match &request.input {
        Some(input) => Some(format!(
            "{}\n",
            prepare_commit_policy(input, &request.settings, request.allow_forbidden)?
        )),
        None => None,
    };
    if !paths.is_empty() {
        stage_locked(root, &paths, context).await?;
    }
    let mut args: Vec<String> = vec![
        "commit".into(),
        "--amend".into(),
        "--cleanup=verbatim".into(),
    ];
    if message.is_some() {
        args.push("--file=-".into());
    } else {
        args.push("--no-edit".into());
    }
    if !paths.is_empty() {
        args.push("--only".into());
        args.push("--".into());
        for path in &paths {
            args.push(format!(":(literal){path}"));
        }
    }
    let output = run_git(root, &args, message.as_deref().map(str::as_bytes), context)
        .await
        .map_err(repository_error)?;
    Ok(CommitOutcome {
        commit: require_head(root, context).await?,
        output: output.output,
    })
}

/// Resolves a safe revision expression to one commit id. Git receives the
/// resolved id, so a reference syntax can never turn into an option or range.
async fn resolve_commit(root: &Path, reference: &str, context: &GitContext) -> GitResult<CommitId> {
    if reference.is_empty()
        || reference.starts_with('-')
        || reference.contains('\0')
        || reference.contains("..")
        || reference.chars().any(|character| {
            character.is_whitespace() || matches!(character, ':' | '?' | '*' | '[' | '\\')
        })
    {
        return Err(GitError::invalid_input(format!(
            "Invalid revision: {reference}"
        )));
    }
    let spec = format!("{reference}^{{commit}}");
    let output = match run_git_read(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            spec.as_str(),
        ],
        None,
        context,
    )
    .await
    {
        Ok(output) => output,
        Err(GitError::Failed { .. }) => {
            return Err(GitError::invalid_input(format!(
                "Revision not found: {reference}"
            )))
        }
        Err(error) => return Err(error),
    };
    CommitId::new(trim(&output.stdout))
        .map_err(|_| GitError::invalid_input(format!("Revision not found: {reference}")))
}

async fn author_environment(
    root: &Path,
    commit: &CommitId,
    context: &GitContext,
) -> GitResult<Vec<(String, String)>> {
    let output = run_git_read(
        root,
        &["show", "-s", "--format=%an%x00%ae%x00%aI", commit.as_str()],
        None,
        context,
    )
    .await
    .map_err(repository_error)?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut fields = text.trim_end_matches(['\r', '\n']).split('\0');
    let mut environment = Vec::new();
    for (name, value) in [
        ("GIT_AUTHOR_NAME", fields.next()),
        ("GIT_AUTHOR_EMAIL", fields.next()),
        ("GIT_AUTHOR_DATE", fields.next()),
    ] {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            environment.push((name.to_owned(), value.to_owned()));
        }
    }
    Ok(environment)
}

/// Combines the last `count` commits into one commit with the current HEAD
/// tree. Working files and the index stay untouched, so uncommitted changes
/// keep their state after the squash.
pub(crate) async fn squash(
    root: &Path,
    request: SquashRequest,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<CommitOutcome> {
    if request.count < 2 {
        return Err(GitError::invalid_input("Squash needs at least two commits"));
    }
    let _guard = locks.acquire_checkout(root, context).await?;
    assert_no_operation(root, context).await?;
    let head = require_head(root, context).await?;
    let message =
        prepare_commit_policy(&request.input, &request.settings, request.allow_forbidden)?;
    let depth_output = run_git_read(
        root,
        &["rev-list", "--first-parent", "--count", "HEAD"],
        None,
        context,
    )
    .await
    .map_err(repository_error)?;
    let depth: u64 = trim(&depth_output.stdout)
        .parse()
        .map_err(|_| GitError::Io {
            message: "Git returned an invalid history depth".into(),
        })?;
    let count = u64::from(request.count);
    if count > depth {
        return Err(GitError::invalid_input("Not enough commits to squash"));
    }
    let base = if count == depth {
        None
    } else {
        let spec = format!("HEAD~{count}");
        let output = run_git_read(
            root,
            &["rev-parse", "--verify", "--quiet", spec.as_str()],
            None,
            context,
        )
        .await
        .map_err(|_| GitError::invalid_input("Cannot resolve the squash base"))?;
        Some(
            CommitId::new(trim(&output.stdout))
                .map_err(|_| GitError::invalid_input("Cannot resolve the squash base"))?,
        )
    };
    let tree_spec = format!("{}^{{tree}}", head.as_str());
    let tree_output = run_git_read(root, &["rev-parse", tree_spec.as_str()], None, context)
        .await
        .map_err(repository_error)?;
    let tree = trim(&tree_output.stdout);
    if tree.is_empty() {
        return Err(GitError::Io {
            message: "Git did not report the HEAD tree".into(),
        });
    }
    let oldest_spec = format!("HEAD~{}", request.count - 1);
    let oldest = match run_git_read(
        root,
        &["rev-parse", "--verify", "--quiet", oldest_spec.as_str()],
        None,
        context,
    )
    .await
    {
        Ok(output) => CommitId::new(trim(&output.stdout))
            .map_err(|_| GitError::invalid_input("Cannot resolve the oldest squashed commit"))?,
        Err(_) => {
            return Err(GitError::invalid_input(
                "Cannot resolve the oldest squashed commit",
            ))
        }
    };
    let environment = author_environment(root, &oldest, context).await?;
    let env_refs: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let mut args: Vec<String> = vec!["commit-tree".into(), tree];
    if let Some(base) = &base {
        args.push("-p".into());
        args.push(base.as_str().to_owned());
    }
    args.push("-F".into());
    args.push("-".into());
    let body = format!("{message}\n");
    let created = run_git_with_env(root, &args, Some(body.as_bytes()), context, &env_refs)
        .await
        .map_err(repository_error)?;
    let commit = CommitId::new(trim(&created.stdout)).map_err(|_| GitError::Io {
        message: "Git returned an invalid commit".into(),
    })?;
    run_git(root, &["reset", "--soft", commit.as_str()], None, context)
        .await
        .map_err(repository_error)?;
    Ok(CommitOutcome {
        commit: commit.clone(),
        output: format!(
            "squashed {} commits into {}: {}\n",
            request.count,
            commit,
            message.lines().next().unwrap_or_default()
        ),
    })
}

async fn integrate_commit(
    root: &Path,
    command: &str,
    commit: &CommitId,
    context: &GitContext,
) -> GitResult<IntegrationOutcome> {
    let args = if command == "revert" {
        vec!["revert", "--no-edit", commit.as_str()]
    } else {
        vec!["cherry-pick", "--no-edit", commit.as_str()]
    };
    match run_git_with_env(root, &args, None, context, &[("GIT_EDITOR", "true")]).await {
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

pub(crate) async fn cherry_pick(
    root: &Path,
    request: CherryPickRequest,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<IntegrationOutcome> {
    let _guard = locks.acquire_checkout(root, context).await?;
    assert_no_operation(root, context).await?;
    let commit = resolve_commit(root, &request.reference, context).await?;
    integrate_commit(root, "cherry-pick", &commit, context).await
}

pub(crate) async fn revert(
    root: &Path,
    request: RevertRequest,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<IntegrationOutcome> {
    let _guard = locks.acquire_checkout(root, context).await?;
    assert_no_operation(root, context).await?;
    let commit = resolve_commit(root, &request.reference, context).await?;
    integrate_commit(root, "revert", &commit, context).await
}

pub(crate) async fn reset(
    root: &Path,
    request: ResetRequest,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<ResetOutcome> {
    let _guard = locks.acquire_checkout(root, context).await?;
    assert_no_operation(root, context).await?;
    let commit = resolve_commit(root, &request.reference, context).await?;
    let flag = match request.mode {
        ResetMode::Soft => "--soft",
        ResetMode::Mixed => "--mixed",
        ResetMode::Hard => "--hard",
    };
    let output = run_git(root, &["reset", flag, commit.as_str()], None, context)
        .await
        .map_err(repository_error)?;
    Ok(ResetOutcome {
        head: require_head(root, context).await?,
        output: output.output,
    })
}

/// A local or `origin/` branch found by its exact name.
#[derive(Clone, Debug)]
struct BranchRecord {
    name: String,
    reference: String,
}

async fn branch_records(root: &Path, context: &GitContext) -> GitResult<Vec<BranchRecord>> {
    let mut records = Vec::new();
    for info in repository::refs(root, RefQuery::LocalBranches, context).await? {
        records.push(BranchRecord {
            name: info.name,
            reference: info.reference,
        });
    }
    for info in repository::refs(
        root,
        RefQuery::RemoteBranches {
            remote: Some(ORIGIN.to_owned()),
        },
        context,
    )
    .await?
    {
        records.push(BranchRecord {
            name: info.name,
            reference: info.reference,
        });
    }
    Ok(records)
}

async fn resolve_branch(root: &Path, name: &str, context: &GitContext) -> GitResult<BranchRecord> {
    branch_records(root, context)
        .await?
        .into_iter()
        .find(|record| record.name == name)
        .ok_or_else(|| GitError::invalid_input("Branch not found"))
}

async fn local_branch_exists(name: &str, root: &Path, context: &GitContext) -> GitResult<bool> {
    Ok(repository::refs(root, RefQuery::LocalBranches, context)
        .await?
        .into_iter()
        .any(|info| info.name == name))
}

/// The branch validator shared with the worktree operations.
pub(crate) async fn validate_branch_name(
    root: &Path,
    name: &str,
    context: &GitContext,
) -> GitResult<()> {
    if name.is_empty() || name.starts_with('-') || name.contains('\0') {
        return Err(GitError::invalid_input(format!(
            "Invalid branch name: {name:?}"
        )));
    }
    match run_git_read(root, &["check-ref-format", "--branch", name], None, context).await {
        Ok(output) => {
            if trim(&output.stdout) == name {
                Ok(())
            } else {
                // Git expands `@{-1}` and similar contextual names; a caller
                // must pass the explicit branch name instead.
                Err(GitError::invalid_input("Use an explicit branch name"))
            }
        }
        Err(GitError::Failed { .. }) => Err(GitError::invalid_input(format!(
            "Invalid branch name: {name}"
        ))),
        Err(error) => Err(error),
    }
}

/// Worktrees with the checked out branch of each entry.
async fn worktrees(root: &Path, context: &GitContext) -> GitResult<Vec<(PathBuf, Option<String>)>> {
    let output = run_git_read(
        root,
        &["worktree", "list", "--porcelain", "-z"],
        None,
        context,
    )
    .await
    .map_err(repository_error)?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut entries: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut branch: Option<String> = None;
    for field in text.split('\0') {
        if field.is_empty() {
            if let Some(current) = path.take() {
                entries.push((current, branch.take()));
            }
            continue;
        }
        if let Some(value) = field.strip_prefix("worktree ") {
            if let Some(current) = path.take() {
                entries.push((current, branch.take()));
            }
            path = Some(PathBuf::from(value));
            branch = None;
        } else if let Some(value) = field.strip_prefix("branch ") {
            branch = Some(value.trim().to_owned());
        }
    }
    if let Some(current) = path {
        entries.push((current, branch));
    }
    Ok(entries)
}

async fn same_path(left: &Path, right: &Path) -> bool {
    let left = fs::canonicalize(left)
        .await
        .unwrap_or_else(|_| left.to_path_buf());
    let right = fs::canonicalize(right)
        .await
        .unwrap_or_else(|_| right.to_path_buf());
    left == right
}

/// Returns the worktree that has `branch` checked out.
async fn branch_occupant(
    root: &Path,
    branch: &str,
    context: &GitContext,
) -> GitResult<Option<PathBuf>> {
    let wanted = format!("refs/heads/{branch}");
    Ok(worktrees(root, context)
        .await?
        .into_iter()
        .find(|(_, checked)| checked.as_deref() == Some(wanted.as_str()))
        .map(|(path, _)| path))
}

async fn ensure_not_busy(root: &Path, branch: &str, context: &GitContext) -> GitResult<()> {
    let Some(path) = branch_occupant(root, branch, context).await? else {
        return Ok(());
    };
    let current = repository::discover(root, context)
        .await?
        .ok_or(GitError::NotRepository)?
        .root;
    if same_path(&path, &current).await {
        return Ok(());
    }
    Err(GitError::BranchInUse {
        branch: branch.to_owned(),
        path: path.display().to_string(),
    })
}

async fn ensure_remote_mapping(
    root: &Path,
    remote: &str,
    local: &str,
    reference: &str,
    context: &GitContext,
) -> GitResult<()> {
    let configured = match run_git_read(
        root,
        &["config", "--get-all", &format!("remote.{remote}.fetch")],
        None,
        context,
    )
    .await
    {
        Ok(output) => trim(&output.stdout),
        Err(GitError::Failed { .. }) => String::new(),
        Err(error) => return Err(error),
    };
    let wildcard = format!("refs/heads/*:refs/remotes/{remote}/*");
    let exact = format!("refs/heads/{local}:{reference}");
    let present = configured.lines().map(str::trim).any(|mapping| {
        let mapping = mapping.strip_prefix('+').unwrap_or(mapping);
        mapping == wildcard || mapping == exact
    });
    if !present {
        // Single-branch clones need a persistent mapping so Git can resolve the
        // new upstream of the branch.
        run_git(
            root,
            &["remote", "set-branches", "--add", remote, local],
            None,
            context,
        )
        .await
        .map_err(repository_error)?;
    }
    Ok(())
}

/// Resolves a remote-tracking target and the local branch name it would create.
async fn resolve_remote_target(
    root: &Path,
    requested: &str,
    context: &GitContext,
) -> GitResult<(String, String, BranchRecord)> {
    let record = repository::refs(root, RefQuery::RemoteBranches { remote: None }, context)
        .await?
        .into_iter()
        .find(|info| info.reference == requested || info.name == requested)
        .map(|info| BranchRecord {
            name: info.name,
            reference: info.reference,
        })
        .ok_or_else(|| GitError::invalid_input("Branch not found"))?;
    let rest = record
        .reference
        .strip_prefix("refs/remotes/")
        .ok_or_else(|| GitError::invalid_input("Invalid remote reference"))?;
    let (remote, local) = rest
        .split_once('/')
        .ok_or_else(|| GitError::invalid_input("Invalid remote reference"))?;
    if remote.is_empty() || local.is_empty() {
        return Err(GitError::invalid_input("Invalid remote reference"));
    }
    Ok((remote.to_owned(), local.to_owned(), record))
}

pub(crate) async fn branch(
    root: &Path,
    action: BranchAction,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<BranchOutcome> {
    let _guard = locks.acquire_checkout(root, context).await?;
    match action {
        BranchAction::Create { name, base } => {
            assert_no_operation(root, context).await?;
            validate_branch_name(root, &name, context).await?;
            let base = resolve_branch(root, &base, context).await?;
            run_git(
                root,
                &["switch", "-c", name.as_str(), base.reference.as_str()],
                None,
                context,
            )
            .await
            .map_err(repository_error)?;
            Ok(BranchOutcome::Created {
                branch: name,
                commit: require_head(root, context).await?,
            })
        }
        BranchAction::Switch {
            target,
            require_clean,
        } => {
            assert_no_operation(root, context).await?;
            if require_clean {
                require_clean_worktree(root, context).await?;
            }
            let branch = match target {
                BranchTarget::Local { name } => {
                    validate_branch_name(root, &name, context).await?;
                    if !local_branch_exists(&name, root, context).await? {
                        return Err(GitError::invalid_input("Branch not found"));
                    }
                    ensure_not_busy(root, &name, context).await?;
                    run_git(root, &["switch", "--no-guess", "--", &name], None, context)
                        .await
                        .map_err(repository_error)?;
                    name
                }
                BranchTarget::Remote { reference } => {
                    let (remote, local, record) =
                        resolve_remote_target(root, &reference, context).await?;
                    validate_branch_name(root, &local, context).await?;
                    if local_branch_exists(&local, root, context).await? {
                        ensure_not_busy(root, &local, context).await?;
                        run_git(root, &["switch", "--no-guess", "--", &local], None, context)
                            .await
                            .map_err(repository_error)?;
                        local
                    } else {
                        ensure_remote_mapping(root, &remote, &local, &record.reference, context)
                            .await?;
                        run_git(
                            root,
                            &["switch", "--track", "-c", &local, &record.reference],
                            None,
                            context,
                        )
                        .await
                        .map_err(repository_error)?;
                        local
                    }
                }
            };
            Ok(BranchOutcome::Switched {
                branch,
                commit: require_head(root, context).await?,
            })
        }
        BranchAction::Delete { name, force } => {
            assert_no_operation(root, context).await?;
            validate_branch_name(root, &name, context).await?;
            if !local_branch_exists(&name, root, context).await? {
                return Err(GitError::invalid_input("Branch not found"));
            }
            if let Some(path) = branch_occupant(root, &name, context).await? {
                return Err(GitError::BranchInUse {
                    branch: name,
                    path: path.display().to_string(),
                });
            }
            let flag = if force { "-D" } else { "-d" };
            run_git(root, &["branch", flag, "--", &name], None, context)
                .await
                .map_err(repository_error)?;
            Ok(BranchOutcome::Deleted { branch: name })
        }
        BranchAction::Rename { from, to } => {
            assert_no_operation(root, context).await?;
            validate_branch_name(root, &from, context).await?;
            validate_branch_name(root, &to, context).await?;
            if !local_branch_exists(&from, root, context).await? {
                return Err(GitError::invalid_input("Branch not found"));
            }
            if local_branch_exists(&to, root, context).await? {
                return Err(GitError::invalid_input("Branch already exists"));
            }
            if let Some(path) = branch_occupant(root, &from, context).await? {
                let current = repository::discover(root, context)
                    .await?
                    .ok_or(GitError::NotRepository)?
                    .root;
                if !same_path(&path, &current).await {
                    return Err(GitError::BranchInUse {
                        branch: from,
                        path: path.display().to_string(),
                    });
                }
            }
            run_git(root, &["branch", "-m", &from, &to], None, context)
                .await
                .map_err(repository_error)?;
            Ok(BranchOutcome::Renamed { from, to })
        }
    }
}

fn stash_kind(kind: StashKind) -> &'static str {
    match kind {
        StashKind::Push => "push",
        StashKind::Pop => "pop",
        StashKind::Apply => "apply",
        StashKind::Drop => "drop",
    }
}

fn is_stash_reference(reference: &str) -> bool {
    let Some(rest) = reference.strip_prefix("stash@{") else {
        return false;
    };
    let Some(index) = rest.strip_suffix('}') else {
        return false;
    };
    !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit())
}

pub(crate) async fn stash(
    root: &Path,
    action: StashAction,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<StashOutcome> {
    let _guard = locks.acquire_checkout(root, context).await?;
    assert_no_operation(root, context).await?;
    if let Some(reference) = &action.reference {
        if !is_stash_reference(reference) {
            return Err(GitError::invalid_input("Invalid stash reference"));
        }
        if action.kind == StashKind::Push {
            return Err(GitError::invalid_input("Invalid stash reference"));
        }
    }
    let mut args: Vec<String> = vec!["stash".into(), stash_kind(action.kind).into()];
    if let Some(reference) = &action.reference {
        args.push(reference.clone());
    }
    let output = run_git(root, &args, None, context)
        .await
        .map_err(repository_error)?;
    Ok(StashOutcome {
        output: output.output,
    })
}

async fn validate_tag_name(root: &Path, name: &str, context: &GitContext) -> GitResult<()> {
    if name.is_empty() || name.starts_with('-') || name.contains('\0') {
        return Err(GitError::invalid_input(format!(
            "Invalid tag name: {name:?}"
        )));
    }
    let reference = format!("refs/tags/{name}");
    match run_git_read(root, &["check-ref-format", &reference], None, context).await {
        Ok(_) => Ok(()),
        Err(GitError::Failed { .. }) => {
            Err(GitError::invalid_input(format!("Invalid tag name: {name}")))
        }
        Err(error) => Err(error),
    }
}

async fn resolve_tag(root: &Path, name: &str, context: &GitContext) -> GitResult<CommitId> {
    let spec = format!("refs/tags/{name}^{{commit}}");
    let output = run_git_read(
        root,
        &["rev-parse", "--verify", "--end-of-options", &spec],
        None,
        context,
    )
    .await
    .map_err(repository_error)?;
    CommitId::new(trim(&output.stdout)).map_err(|_| GitError::Io {
        message: "Git returned an invalid tagged commit".into(),
    })
}

pub(crate) async fn tag(
    root: &Path,
    action: TagAction,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<TagOutcome> {
    let _guard = locks.acquire_checkout(root, context).await?;
    assert_no_operation(root, context).await?;
    match action {
        TagAction::Create {
            name,
            target,
            message,
        } => {
            validate_tag_name(root, &name, context).await?;
            let target = target.unwrap_or_else(|| "HEAD".to_owned());
            let target = target.trim().to_owned();
            if target.is_empty() || target.starts_with('-') || target.contains('\0') {
                return Err(GitError::invalid_input("Invalid tag target"));
            }
            let message = message
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty());
            let mut args: Vec<String> = vec!["tag".into()];
            if let Some(message) = &message {
                args.push("-a".into());
                args.push("-m".into());
                args.push(message.clone());
            }
            args.push("--".into());
            args.push(name.clone());
            args.push(target);
            run_git(root, &args, None, context)
                .await
                .map_err(repository_error)?;
            Ok(TagOutcome {
                commit: resolve_tag(root, &name, context).await?,
                name,
            })
        }
        TagAction::Delete { name } => {
            validate_tag_name(root, &name, context).await?;
            // Resolve before deleting so the outcome still names the commit.
            let commit = resolve_tag(root, &name, context).await?;
            run_git(root, &["tag", "-d", "--", &name], None, context)
                .await
                .map_err(repository_error)?;
            Ok(TagOutcome { name, commit })
        }
    }
}

const INTERNAL_REF_PREFIX: &str = "refs/plangent/";

/// Validates one internal reference name or namespace prefix.
///
/// Only `refs/plangent/...` is accepted so internal snapshots never become
/// branches, tags or remote refs. `allow_trailing_slash` permits the namespace
/// form for prefix deletion, while every other segment must be non-empty and
/// safe for Git.
fn validate_internal_ref_path(value: &str, allow_trailing_slash: bool) -> GitResult<()> {
    let invalid = || GitError::invalid_input(format!("Invalid internal reference: {value}"));
    if !value.starts_with(INTERNAL_REF_PREFIX) || value.contains("..") {
        return Err(invalid());
    }
    if value.chars().any(|character| {
        character.is_control()
            || character.is_whitespace()
            || matches!(character, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    }) {
        return Err(invalid());
    }
    let body = if allow_trailing_slash {
        value.strip_suffix('/').unwrap_or(value)
    } else {
        value
    };
    if !body.starts_with(INTERNAL_REF_PREFIX)
        || body.len() <= INTERNAL_REF_PREFIX.len()
        || body.contains("@{")
        || body.ends_with('.')
        || body.split('/').any(|segment| {
            segment.is_empty() || segment.starts_with('.') || segment.ends_with(".lock")
        })
    {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) async fn update_internal_ref(
    root: &Path,
    action: InternalRefAction,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<()> {
    match &action {
        InternalRefAction::Update { name, .. } => validate_internal_ref_path(name, false)?,
        InternalRefAction::Delete { name } => validate_internal_ref_path(name, false)?,
        InternalRefAction::DeletePrefix { prefix } => {
            validate_internal_ref_path(prefix, true)?;
        }
    }
    // Internal refs are shared by every linked worktree of the repository.
    let _guard = locks.acquire_network(root, context).await?;
    match action {
        InternalRefAction::Update { name, target } => {
            run_git(
                root,
                &["update-ref", name.as_str(), target.as_str()],
                None,
                context,
            )
            .await
            .map_err(repository_error)?;
        }
        InternalRefAction::Delete { name } => {
            run_git(root, &["update-ref", "-d", name.as_str()], None, context)
                .await
                .map_err(repository_error)?;
        }
        InternalRefAction::DeletePrefix { prefix } => {
            let mut namespace = prefix;
            if !namespace.ends_with('/') {
                namespace.push('/');
            }
            let output = run_git_read(
                root,
                &["for-each-ref", "--format=%(refname)", namespace.as_str()],
                None,
                context,
            )
            .await
            .map_err(repository_error)?;
            let text = String::from_utf8_lossy(&output.stdout);
            for reference in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
                if !reference.starts_with(&namespace) {
                    continue;
                }
                run_git(root, &["update-ref", "-d", reference], None, context)
                    .await
                    .map_err(repository_error)?;
            }
        }
    }
    Ok(())
}

async fn integrate(
    root: &Path,
    command: &str,
    reference: &str,
    context: &GitContext,
) -> GitResult<IntegrationOutcome> {
    let args: Vec<&str> = if command == "merge" {
        vec!["merge", "--no-edit", "--", reference]
    } else {
        vec!["rebase", "--", reference]
    };
    match run_git(root, &args, None, context).await {
        Ok(output) => Ok(IntegrationOutcome {
            output: output.output,
            conflict: false,
        }),
        // A stopped merge or rebase is a normal outcome: the developer resolves
        // it through the conflict operations.
        Err(GitError::Conflict { output }) => Ok(IntegrationOutcome {
            output,
            conflict: true,
        }),
        Err(error) => Err(error),
    }
}

fn validate_integration_reference(reference: &str) -> GitResult<()> {
    if reference.is_empty() || reference.starts_with('-') || reference.contains('\0') {
        return Err(GitError::invalid_input(format!(
            "Invalid branch name: {reference:?}"
        )));
    }
    Ok(())
}

pub(crate) async fn merge(
    root: &Path,
    request: MergeRequest,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<IntegrationOutcome> {
    let _guard = locks.acquire_checkout(root, context).await?;
    assert_no_operation(root, context).await?;
    validate_integration_reference(&request.reference)?;
    let branch = resolve_branch(root, &request.reference, context).await?;
    integrate(root, "merge", &branch.reference, context).await
}

pub(crate) async fn rebase(
    root: &Path,
    request: RebaseRequest,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<IntegrationOutcome> {
    let _guard = locks.acquire_checkout(root, context).await?;
    assert_no_operation(root, context).await?;
    validate_integration_reference(&request.reference)?;
    let branch = resolve_branch(root, &request.reference, context).await?;
    integrate(root, "rebase", &branch.reference, context).await
}

/// Validates every group of a plan before anything is written. Returns the
/// normalized paths and the prepared message of each group.
fn validate_plan(plan: &CommitPlan) -> GitResult<Vec<(Vec<String>, String)>> {
    if plan.branch.is_empty() || plan.branch.contains('\0') {
        return Err(GitError::invalid_input("Invalid branch name"));
    }
    if plan.commits.is_empty() || plan.commits.len() > MAX_PLAN_COMMITS {
        return Err(GitError::invalid_input("Предложите список коммитов"));
    }
    plan.commits
        .iter()
        .map(|group| {
            let paths = validate_paths(&group.paths)?;
            let prepared = commit_message::prepare_message(&group.input, &group.settings)?;
            if prepared.message.encode_utf16().count() > 1024 * 1024 {
                return Err(GitError::invalid_input("Commit message too large"));
            }
            if !group.allow_forbidden {
                let forbidden: Vec<_> = prepared
                    .violations
                    .iter()
                    .filter(|violation| violation.kind == ViolationKind::Forbidden)
                    .cloned()
                    .collect();
                if !forbidden.is_empty() {
                    return Err(GitError::ForbiddenMessage {
                        violations: forbidden,
                    });
                }
            }
            Ok((paths, prepared.message))
        })
        .collect()
}

/// Refuses to write when the checkout, HEAD or branch is not the reviewed one.
fn ensure_expected_state(
    status: &RepositoryStatus,
    branch: &str,
    expected: &CommitId,
) -> GitResult<()> {
    if status.branch.as_deref() != Some(branch) {
        return Err(GitError::StaleBranch {
            expected: branch.to_owned(),
            actual: status.branch.clone(),
        });
    }
    if status.head.as_ref() != Some(expected) {
        return Err(GitError::StaleHead {
            expected: expected.to_string(),
            actual: status.head.as_ref().map(ToString::to_string),
        });
    }
    Ok(())
}

async fn ensure_ancestor(
    root: &Path,
    base: &CommitId,
    head: &CommitId,
    context: &GitContext,
) -> GitResult<()> {
    let range = RefPair::new(Revision::new(base.as_str())?, Revision::new(head.as_str())?);
    if repository::is_ancestor(root, range, context).await? {
        Ok(())
    } else {
        Err(GitError::BaseNotAncestor {
            base: base.to_string(),
            head: head.to_string(),
        })
    }
}

/// Fetches origin and refuses the reassembly when a reviewed commit is already
/// published. The caller holds the common-directory lock.
async fn ensure_not_published(
    root: &Path,
    base: &CommitId,
    expected: &CommitId,
    context: &GitContext,
) -> GitResult<()> {
    if base == expected || remotes::origin(root, context).await?.is_none() {
        return Ok(());
    }
    let refspec = format!("+refs/heads/*:refs/remotes/{ORIGIN}/*");
    run_git(
        root,
        &["fetch", "--progress", "--prune", ORIGIN, refspec.as_str()],
        None,
        context,
    )
    .await
    .map_err(repository_error)?;
    let range = RefPair::new(
        Revision::new(base.as_str())?,
        Revision::new(expected.as_str())?,
    );
    if remotes::is_published(root, range, context).await? {
        return Err(GitError::CommitsPublished);
    }
    Ok(())
}

/// Paths that differ between the reviewed snapshot and the current one, capped
/// so a formatter that rewrote the whole repository stays readable.
async fn snapshot_changes(
    root: &Path,
    from: &TreeSnapshot,
    to: &TreeSnapshot,
    context: &GitContext,
) -> GitResult<Vec<PathBuf>> {
    let query = DiffQuery {
        range: DiffRange::Commits {
            from: Revision::new(from.as_str())?,
            to: Revision::new(to.as_str())?,
        },
        paths: Vec::new(),
        original_path: None,
        ignore_whitespace: false,
        detect_renames: true,
        include_text: false,
        include_stats: true,
        include_objects: false,
    };
    let diff = repository::diff(root, query, context).await?;
    Ok(diff
        .files
        .into_iter()
        .take(100)
        .map(|file| file.path)
        .collect())
}

fn is_interruption(error: &GitError) -> bool {
    matches!(error, GitError::Cancelled { .. } | GitError::Timeout { .. })
}

fn git_error_output(error: &GitError) -> String {
    match error {
        GitError::Conflict { output }
        | GitError::HookRejected { output }
        | GitError::Authentication { output }
        | GitError::Diverged { output }
        | GitError::RebaseFailed { output }
        | GitError::Timeout { output }
        | GitError::Cancelled { output }
        | GitError::Failed { output, .. } => output.clone(),
        _ => String::new(),
    }
}

fn stop_from_error(error: &GitError) -> CommitPlanStop {
    let kind = match error {
        GitError::Cancelled { .. } => CommitPlanStopKind::Cancelled,
        GitError::Timeout { .. } => CommitPlanStopKind::TimedOut,
        GitError::HookRejected { .. } => CommitPlanStopKind::HookRejected,
        _ => CommitPlanStopKind::Rejected,
    };
    CommitPlanStop {
        kind,
        message: error.to_string(),
        output: git_error_output(error),
        files: Vec::new(),
    }
}

/// A context for reading Git after the caller's context was cancelled or timed
/// out: the read must still happen, so it never carries the cancelled token.
fn inspection_context(context: &GitContext) -> GitContext {
    match context.timeout() {
        Some(timeout) => GitContext::new().with_timeout(timeout),
        None => GitContext::new(),
    }
}

/// Reads the HEAD Git actually left behind after the process tree was stopped.
///
/// A cancellation during a hook kills the `git commit` process after Git had
/// already moved HEAD, so the stopped group exists even though the command
/// failed. The group is reported when exactly one commit appeared after the
/// recorded prefix; otherwise only HEAD is refreshed for the developer.
async fn reconcile_interrupted_plan(
    root: &Path,
    plan: &CommitPlan,
    created: usize,
    group: Option<(&[PathBuf], &str)>,
    context: &GitContext,
    outcome: &mut CommitPlanOutcome,
) {
    let inspector = inspection_context(context);
    let Ok(status) = repository::status(root, &inspector).await else {
        return;
    };
    let Some(head) = status.head else {
        return;
    };
    outcome.head = Some(head.clone());
    let Some((paths, message)) = group else {
        return;
    };
    let (Ok(base), Ok(revision)) = (Revision::new(plan.base.as_str()), Revision::new("HEAD"))
    else {
        return;
    };
    let counted = repository::history_count(root, RefPair::new(base, revision), &inspector).await;
    if matches!(counted, Ok(count) if count == created as u64 + 1) {
        outcome.commits.push(CreatedCommit {
            commit: head,
            paths: paths.to_vec(),
            message: message.to_owned(),
        });
    }
}

/// Reassembles a reviewed plan under the checkout and common-directory locks.
///
/// Checks the branch, HEAD, ancestor, working tree snapshot and publication
/// before the first write. Every created commit is recorded together with the
/// state check after it, so a hook, hook changes or a cancellation still return
/// the prefix of commits Git actually made.
pub(crate) async fn apply_commit_plan(
    root: &Path,
    plan: CommitPlan,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<CommitPlanOutcome> {
    let validated = validate_plan(&plan)?;
    let _guards = locks.acquire_compound(root, context).await?;
    assert_no_operation(root, context).await?;
    context.check_cancelled()?;

    let status = repository::status(root, context).await?;
    ensure_expected_state(&status, &plan.branch, &plan.expected_head)?;
    ensure_ancestor(root, &plan.base, &plan.expected_head, context).await?;
    let actual_snapshot = repository::snapshot(root, context).await?;
    if actual_snapshot != plan.snapshot {
        return Err(GitError::StaleSnapshot {
            expected: plan.snapshot.to_string(),
            actual: actual_snapshot.to_string(),
        });
    }
    ensure_not_published(root, &plan.base, &plan.expected_head, context).await?;
    context.check_cancelled()?;

    let mut outcome = CommitPlanOutcome {
        commits: Vec::new(),
        stop: None,
        head: status.head.clone(),
        needs_inspection: false,
    };

    // The mixed reset moves HEAD and the index, never the working files.
    if let Err(error) = run_git(
        root,
        &["reset", "--mixed", plan.base.as_str()],
        None,
        context,
    )
    .await
    {
        if is_interruption(&error) {
            outcome.stop = Some(stop_from_error(&error));
            outcome.needs_inspection = true;
            reconcile_interrupted_plan(root, &plan, 0, None, context, &mut outcome).await;
            return Ok(outcome);
        }
        return Err(error);
    }

    for (index, group) in plan.commits.iter().enumerate() {
        let (paths, message) = &validated[index];
        let request = CommitRequest {
            input: group.input.clone(),
            settings: group.settings.clone(),
            paths: Vec::new(),
            skip_hooks: group.skip_hooks,
            allow_forbidden: group.allow_forbidden,
        };
        match commit_locked(root, &request, paths, context).await {
            Ok(created) => {
                outcome.commits.push(CreatedCommit {
                    commit: created.commit.clone(),
                    paths: group.paths.clone(),
                    message: message.clone(),
                });
                outcome.head = Some(created.commit.clone());
                let current = match repository::snapshot(root, context).await {
                    Ok(snapshot) => snapshot,
                    Err(error) => {
                        outcome.needs_inspection = is_interruption(&error);
                        outcome.stop = Some(stop_from_error(&error));
                        break;
                    }
                };
                if current != plan.snapshot {
                    let files = snapshot_changes(root, &plan.snapshot, &current, context)
                        .await
                        .unwrap_or_default();
                    outcome.stop = Some(CommitPlanStop {
                        kind: CommitPlanStopKind::FilesChanged,
                        message:
                            "Хук изменил рабочие файлы после коммита. Коммиты не соответствуют проверенному"
                                .into(),
                        output: String::new(),
                        files,
                    });
                    break;
                }
            }
            Err(error) => {
                let interrupted = is_interruption(&error);
                outcome.needs_inspection = interrupted;
                if interrupted {
                    // Git may have created this group before the hook was killed:
                    // the report must still carry its SHA for a later rollback.
                    let created = outcome.commits.len();
                    reconcile_interrupted_plan(
                        root,
                        &plan,
                        created,
                        Some((group.paths.as_slice(), message.as_str())),
                        context,
                        &mut outcome,
                    )
                    .await;
                }
                outcome.stop = Some(stop_from_error(&error));
                break;
            }
        }
    }

    // The caller's context may be cancelled; the trailing read still has to see
    // whether Git moved HEAD.
    let inspector = inspection_context(context);
    if let Ok(latest) = repository::status(root, &inspector).await {
        if latest.head.is_some() {
            outcome.head = latest.head;
        }
    }
    Ok(outcome)
}

/// Takes the workflow commits back to `base`. Only HEAD and the index move, so
/// the working files keep their content for the next snapshot.
pub(crate) async fn rollback_commits(
    root: &Path,
    request: RollbackCommits,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<()> {
    if request.branch.is_empty() || request.branch.contains('\0') {
        return Err(GitError::invalid_input("Invalid branch name"));
    }
    let _guards = locks.acquire_compound(root, context).await?;
    assert_no_operation(root, context).await?;
    context.check_cancelled()?;

    let status = repository::status(root, context).await?;
    ensure_expected_state(&status, &request.branch, &request.expected_head)?;
    ensure_ancestor(root, &request.base, &request.expected_head, context).await?;
    context.check_cancelled()?;

    run_git(
        root,
        &["reset", "--mixed", request.base.as_str()],
        None,
        context,
    )
    .await
    .map_err(repository_error)?;
    Ok(())
}
