//! Public module API: the `Git` handle and the types it re-exports.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::contract::{
    AmendRequest, BranchAction, BranchOutcome, CherryPickRequest, CloneRequest, Coauthor, CommitId,
    CommitInfo, CommitMessageRequest, CommitMessageSettings, CommitOutcome, CommitPlan,
    CommitPlanOutcome, CommitRequest, CommitViolation, ConflictState, CreateWorktree, Diff,
    DiffQuery, DiscardRequest, ExcludeUpdate, FetchOutcome, FetchRequest, FileQuery, GitContext,
    GitRef, GitResult, HistoryQuery, IndexStages, IntegrationOutcome, InternalRefAction,
    MergeRequest, PreparedCommitMessage, PullRequest, PushOutcome, PushRequest, RebaseRequest,
    RefInfo, RefPair, RefQuery, RemoteRefsQuery, RemoteUrl, RemoveWorktree, RepoPath,
    RepositoryInfo, RepositoryStatus, RepositorySummary, ResetOutcome, ResetRequest, Resolution,
    RevertRequest, RevisionFile, RollbackCommits, SearchQuery, SearchStream, SquashRequest,
    StashAction, StashOutcome, StatusEntry, TagAction, TagOutcome, TreeSnapshot, WorktreeInfo,
    WorktreeRemovalCheck, WorktreeRemovalQuery,
};
use crate::operations::locks::LockManager;

/// Read operations on one repository.
///
/// Consumers obtain this interface with [`Git::repository`] and pass the context
/// of the operation; the module determines the Git directory itself.
#[allow(async_fn_in_trait)]
pub trait Repository {
    /// Determines the working tree root and the checkout and common Git
    /// directories. `Ok(None)` means the folder is not a repository root.
    async fn discover(&self, path: &Path) -> GitResult<Option<RepositoryInfo>>;

    /// Reads HEAD, upstream, the index and the working tree.
    async fn status(&self, repo: &RepoPath) -> GitResult<RepositoryStatus>;

    /// Reads HEAD, upstream and HEAD's message without scanning the working tree.
    async fn summary(&self, repo: &RepoPath) -> GitResult<RepositorySummary>;

    /// Reads only the index and working tree entries, without branch and
    /// upstream metadata or the extra Git commands that query them.
    async fn changes(&self, repo: &RepoPath) -> GitResult<Vec<StatusEntry>>;

    /// Reads local and remote references and tags.
    async fn refs(&self, repo: &RepoPath, query: RefQuery) -> GitResult<Vec<RefInfo>>;

    /// Resolves a reference to the commit it points to.
    async fn resolve_ref(&self, repo: &RepoPath, reference: &GitRef) -> GitResult<CommitId>;

    /// Common ancestor of two revisions; `None` when they are unrelated.
    async fn merge_base(&self, repo: &RepoPath, range: RefPair) -> GitResult<Option<CommitId>>;

    /// Whether `range.base` is an ancestor of `range.head`.
    async fn is_ancestor(&self, repo: &RepoPath, range: RefPair) -> GitResult<bool>;

    /// History of a range or of HEAD.
    async fn history(&self, repo: &RepoPath, query: HistoryQuery) -> GitResult<Vec<CommitInfo>>;

    /// Number of commits in the range.
    async fn history_count(&self, repo: &RepoPath, range: RefPair) -> GitResult<u64>;

    /// Full message of one commit, without the trailing line breaks Git adds.
    async fn commit_message(&self, repo: &RepoPath, commit: &CommitId) -> GitResult<String>;

    /// Diff text, per-file statistics or blob ids of a working tree, index or
    /// commit range.
    async fn diff(&self, repo: &RepoPath, query: DiffQuery) -> GitResult<Diff>;

    /// Bytes of a file at a revision.
    async fn read_file(&self, repo: &RepoPath, query: RevisionFile) -> GitResult<Vec<u8>>;

    /// Writes a tree of the working tree through a temporary index, leaving the
    /// real index untouched.
    async fn snapshot(&self, repo: &RepoPath) -> GitResult<TreeSnapshot>;

    /// Streams matches of a Git search.
    async fn search(&self, repo: &RepoPath, query: SearchQuery) -> GitResult<SearchStream>;

    /// Paths of tracked, untracked and optionally ignored files.
    async fn list_files(&self, repo: &RepoPath, query: FileQuery) -> GitResult<Vec<PathBuf>>;

    /// Ignored files of a `core.hooksPath` folder inside the checkout.
    async fn hook_support_files(&self, repo: &RepoPath) -> GitResult<Vec<PathBuf>>;

    /// Adds a pattern or replaces/removes a managed block of the repository's
    /// local `info/exclude`, preserving the developer's lines.
    async fn update_excludes(&self, repo: &RepoPath, update: ExcludeUpdate) -> GitResult<()>;

    /// Authors and `Co-authored-by` trailers of the last 100 commits of HEAD.
    async fn recent_coauthors(&self, repo: &RepoPath) -> GitResult<Vec<Coauthor>>;
}

/// Remote addresses and network operations on one repository.
///
/// Reads of a remote (`origin`, `ls_remote`, `is_published`) never change local
/// refs. Fetch, pull, push and clone take the network lock, so linked worktrees
/// sharing a common Git directory never update refs concurrently.
#[allow(async_fn_in_trait)]
pub trait Remotes {
    /// Raw origin URL as Git stores it; `None` when the repository has no
    /// origin. Parse it with [`Remotes::parse_url`] for structured fields.
    async fn origin(&self, repo: &RepoPath) -> GitResult<Option<String>>;

    /// Parses an SSH, SCP or HTTP(S) address. Credentials never appear in the
    /// normalized or public form.
    fn parse_url(&self, raw: &str) -> GitResult<RemoteUrl>;

    /// Compares two raw addresses by their normalized form. Local paths and
    /// other values compare without trailing separators.
    fn same_url(&self, left: &str, right: &str) -> bool;

    /// Clones the source into the destination and returns the created
    /// repository.
    async fn clone(&self, request: CloneRequest) -> GitResult<RepositoryInfo>;

    /// Fetches every branch of the remote with prune.
    async fn fetch(&self, repo: &RepoPath, request: FetchRequest) -> GitResult<FetchOutcome>;

    /// Integrates the upstream by fast-forward or rebase.
    async fn pull(&self, repo: &RepoPath, request: PullRequest) -> GitResult<IntegrationOutcome>;

    /// Publishes the checked out branch, a named branch, a tag or explicit refs.
    async fn push(&self, repo: &RepoPath, request: PushRequest) -> GitResult<PushOutcome>;

    /// Reads references of a remote without touching the local repository.
    async fn ls_remote(&self, request: RemoteRefsQuery) -> GitResult<Vec<RefInfo>>;

    /// Whether any commit of `range.base..range.head` is reachable from the
    /// fetched origin refs.
    async fn is_published(&self, repo: &RepoPath, range: RefPair) -> GitResult<bool>;
}

/// Index, branch, stash, tag, commit and integration writes on one repository.
///
/// Every write takes the checkout lock and checks the current Git state before
/// changing an index, ref or working file.
#[allow(async_fn_in_trait)]
pub trait Changes {
    /// Stages the selected paths.
    async fn stage(&self, repo: &RepoPath, paths: &[PathBuf]) -> GitResult<()>;

    /// Removes the selected paths from the index. Before the first commit there
    /// is no HEAD to reset to, so the entries are removed with `git rm --cached`.
    async fn unstage(&self, repo: &RepoPath, paths: &[PathBuf]) -> GitResult<()>;

    /// Restores tracked files and deletes new ones.
    async fn discard(&self, repo: &RepoPath, request: DiscardRequest) -> GitResult<()>;

    /// Assembles the message and checks it against the project policy without
    /// touching the repository.
    fn prepare_commit_message(
        &self,
        request: CommitMessageRequest,
    ) -> GitResult<PreparedCommitMessage>;

    /// Checks an arbitrary message against the forbidden and format patterns.
    fn validate_commit_message(
        &self,
        message: &str,
        settings: &CommitMessageSettings,
    ) -> GitResult<Vec<CommitViolation>>;

    /// Removes the lines touched by forbidden patterns from an arbitrary
    /// message.
    fn clean_commit_message(
        &self,
        message: &str,
        settings: &CommitMessageSettings,
    ) -> GitResult<String>;

    /// Creates a commit. Selected paths are staged and committed as a partial
    /// commit, leaving other staged changes untouched.
    async fn commit(&self, repo: &RepoPath, request: CommitRequest) -> GitResult<CommitOutcome>;

    /// Rewrites the last commit with staged changes and/or a new message.
    async fn amend(&self, repo: &RepoPath, request: AmendRequest) -> GitResult<CommitOutcome>;

    /// Combines the last `count` commits into one commit with the given
    /// message, keeping working files and the index as they are.
    async fn squash(&self, repo: &RepoPath, request: SquashRequest) -> GitResult<CommitOutcome>;

    /// Applies one commit on top of the current branch; a conflict is returned
    /// as a stopped operation.
    async fn cherry_pick(
        &self,
        repo: &RepoPath,
        request: CherryPickRequest,
    ) -> GitResult<IntegrationOutcome>;

    /// Reverts one commit; a conflict is returned as a stopped operation.
    async fn revert(
        &self,
        repo: &RepoPath,
        request: RevertRequest,
    ) -> GitResult<IntegrationOutcome>;

    /// Moves HEAD, the index and optionally the working tree to a commit.
    async fn reset(&self, repo: &RepoPath, request: ResetRequest) -> GitResult<ResetOutcome>;

    /// Creates, switches to, deletes or renames a branch.
    async fn branch(&self, repo: &RepoPath, action: BranchAction) -> GitResult<BranchOutcome>;

    /// Pushes, pops, applies or drops a stash entry.
    async fn stash(&self, repo: &RepoPath, action: StashAction) -> GitResult<StashOutcome>;

    /// Creates or deletes a tag. Publication belongs to [`Remotes::push`].
    async fn tag(&self, repo: &RepoPath, action: TagAction) -> GitResult<TagOutcome>;

    /// Updates, deletes or deletes a prefix of internal `refs/plangent/`
    /// references. The operation takes the common-directory lock and only
    /// accepts names under `refs/plangent/`.
    async fn update_internal_ref(
        &self,
        repo: &RepoPath,
        action: InternalRefAction,
    ) -> GitResult<()>;

    /// Merges a branch; a conflict is returned as a stopped operation.
    async fn merge(&self, repo: &RepoPath, request: MergeRequest) -> GitResult<IntegrationOutcome>;

    /// Rebases onto a branch; a conflict is returned as a stopped operation.
    async fn rebase(
        &self,
        repo: &RepoPath,
        request: RebaseRequest,
    ) -> GitResult<IntegrationOutcome>;

    /// Reassembles the reviewed commits of `plan` under one lock.
    ///
    /// The branch, HEAD, base ancestry, working tree snapshot and publication
    /// are checked before the first write. The outcome returns the prefix of
    /// commits Git actually created even when a hook rejects a commit, a hook
    /// rewrites files or the operation is cancelled after writing;
    /// `needs_inspection` then tells the caller to re-read Git state before a
    /// retry.
    async fn apply_commit_plan(
        &self,
        repo: &RepoPath,
        plan: CommitPlan,
    ) -> GitResult<CommitPlanOutcome>;

    /// Takes the workflow commits back to `base`.
    ///
    /// The branch, HEAD and base ancestry are checked first. The mixed reset
    /// moves only HEAD and the index, so working files keep their content,
    /// including changes a hook made.
    async fn rollback_commits(&self, repo: &RepoPath, request: RollbackCommits) -> GitResult<()>;
}

/// State and resolution of a stopped merge, rebase, cherry-pick or revert.
///
/// Every write takes the checkout lock and re-reads the operation state before
/// touching the index, so a caller whose operation already ended gets a typed
/// [`crate::contract::GitError::NoOperationInProgress`].
#[allow(async_fn_in_trait)]
pub trait Conflicts {
    /// Reads the unfinished operation, its unmerged paths and the commit it
    /// applies. `None` means no operation is in progress.
    async fn state(&self, repo: &RepoPath) -> GitResult<Option<ConflictState>>;

    /// Reads the ancestor, ours and theirs versions of a conflicted path. A
    /// side that deleted the file has no stage.
    async fn read_index_stages(&self, repo: &RepoPath, path: &Path) -> GitResult<IndexStages>;

    /// Records one resolution in the index.
    async fn update_resolution(&self, repo: &RepoPath, resolution: Resolution) -> GitResult<()>;

    /// Continues the stopped operation. A conflict of the next commit is
    /// returned as a stopped outcome, not as an error.
    async fn continue_operation(&self, repo: &RepoPath) -> GitResult<IntegrationOutcome>;

    /// Aborts the stopped operation and restores the checkout it started from.
    async fn abort_operation(&self, repo: &RepoPath) -> GitResult<()>;
}

/// Worktrees of one repository.
///
/// Creation and removal take the common-directory lock, so linked worktrees
/// never register a branch or folder concurrently. Removal keeps the branch and
/// every commit. A folder that is not a usable checkout is never passed to Git.
#[allow(async_fn_in_trait)]
pub trait Worktrees {
    /// Registered worktrees of the repository, including the main one and
    /// entries Git considers prunable.
    async fn list(&self, repo: &RepoPath) -> GitResult<Vec<WorktreeInfo>>;

    /// Adds a worktree for an existing, new or tracking branch, or a detached
    /// ref. A new or tracking branch name is validated before any folder, ref
    /// or registration is created.
    async fn create(&self, repo: &RepoPath, request: CreateWorktree) -> GitResult<WorktreeInfo>;

    /// Reads uncommitted files and unpublished commits before closing.
    /// A folder Git no longer knows is unregistered and a folder whose Git link
    /// is broken is not usable: the application removes such leftovers itself
    /// without running Git there.
    async fn inspect_removal(
        &self,
        repo: &RepoPath,
        query: WorktreeRemovalQuery,
    ) -> GitResult<WorktreeRemovalCheck>;

    /// Removes a registered worktree and keeps its branch. Uncommitted files
    /// and a locked entry are refused unless the caller explicitly discards
    /// them. A partially deleted checkout is only unregistered.
    async fn remove(&self, repo: &RepoPath, request: RemoveWorktree) -> GitResult<()>;

    /// Drops registrations of worktrees whose folders are gone.
    async fn prune(&self, repo: &RepoPath) -> GitResult<()>;
}

/// Entry point of the Git module.
///
/// One `Git` instance serves every consumer of a process. The operation context
/// carries cancellation, an optional timeout and a progress receiver; the lock
/// manager coordinates writes and network operations inside the process.
#[derive(Clone)]
pub struct Git {
    context: GitContext,
    locks: Arc<LockManager>,
}

impl Git {
    pub fn new(context: GitContext) -> Self {
        Self {
            context,
            locks: Arc::new(LockManager::new()),
        }
    }

    /// Context of this instance. Consumers derive per-operation contexts from it
    /// and keep its cancellation token.
    pub fn context(&self) -> &GitContext {
        &self.context
    }

    /// Repository reads with the given operation context.
    pub fn repository(&self, context: GitContext) -> RepositoryHandle {
        RepositoryHandle {
            context,
            locks: Arc::clone(&self.locks),
        }
    }

    /// Remote addresses and transport with the given operation context.
    pub fn remotes(&self, context: GitContext) -> RemotesHandle {
        RemotesHandle {
            context,
            locks: Arc::clone(&self.locks),
        }
    }

    /// Index, branch, stash, tag, commit and integration writes with the given
    /// operation context.
    pub fn changes(&self, context: GitContext) -> ChangesHandle {
        ChangesHandle {
            context,
            locks: Arc::clone(&self.locks),
        }
    }

    /// Conflict state and resolution with the given operation context.
    pub fn conflicts(&self, context: GitContext) -> ConflictsHandle {
        ConflictsHandle {
            context,
            locks: Arc::clone(&self.locks),
        }
    }

    /// Worktree registration, creation and removal with the given operation
    /// context.
    pub fn worktrees(&self, context: GitContext) -> WorktreesHandle {
        WorktreesHandle {
            context,
            locks: Arc::clone(&self.locks),
        }
    }

    /// Shared lock manager. Operations acquire their keys through it so every
    /// consumer of the same checkout or common Git directory is serialized.
    #[allow(dead_code)] // Used by the operations implemented in the following steps.
    pub(crate) fn locks(&self) -> &Arc<LockManager> {
        &self.locks
    }
}

impl Default for Git {
    fn default() -> Self {
        Self::new(GitContext::default())
    }
}

/// Repository reads bound to one operation context.
#[derive(Clone)]
pub struct RepositoryHandle {
    context: GitContext,
    locks: Arc<LockManager>,
}

impl RepositoryHandle {
    pub fn context(&self) -> &GitContext {
        &self.context
    }

    pub(crate) fn locks(&self) -> &Arc<LockManager> {
        &self.locks
    }
}

impl Repository for RepositoryHandle {
    async fn discover(&self, path: &Path) -> GitResult<Option<RepositoryInfo>> {
        crate::operations::repository::discover(path, &self.context).await
    }

    async fn status(&self, repo: &RepoPath) -> GitResult<RepositoryStatus> {
        crate::operations::repository::status(repo.as_path(), &self.context).await
    }

    async fn summary(&self, repo: &RepoPath) -> GitResult<RepositorySummary> {
        crate::operations::repository::summary(repo.as_path(), &self.context).await
    }

    async fn changes(&self, repo: &RepoPath) -> GitResult<Vec<StatusEntry>> {
        crate::operations::repository::changes(repo.as_path(), &self.context).await
    }

    async fn refs(&self, repo: &RepoPath, query: RefQuery) -> GitResult<Vec<RefInfo>> {
        crate::operations::repository::refs(repo.as_path(), query, &self.context).await
    }

    async fn resolve_ref(&self, repo: &RepoPath, reference: &GitRef) -> GitResult<CommitId> {
        crate::operations::repository::resolve_ref(repo.as_path(), reference, &self.context).await
    }

    async fn merge_base(&self, repo: &RepoPath, range: RefPair) -> GitResult<Option<CommitId>> {
        crate::operations::repository::merge_base(repo.as_path(), range, &self.context).await
    }

    async fn is_ancestor(&self, repo: &RepoPath, range: RefPair) -> GitResult<bool> {
        crate::operations::repository::is_ancestor(repo.as_path(), range, &self.context).await
    }

    async fn history(&self, repo: &RepoPath, query: HistoryQuery) -> GitResult<Vec<CommitInfo>> {
        crate::operations::repository::history(repo.as_path(), query, &self.context).await
    }

    async fn history_count(&self, repo: &RepoPath, range: RefPair) -> GitResult<u64> {
        crate::operations::repository::history_count(repo.as_path(), range, &self.context).await
    }

    async fn commit_message(&self, repo: &RepoPath, commit: &CommitId) -> GitResult<String> {
        crate::operations::repository::commit_message(repo.as_path(), commit, &self.context).await
    }

    async fn diff(&self, repo: &RepoPath, query: DiffQuery) -> GitResult<Diff> {
        crate::operations::repository::diff(repo.as_path(), query, &self.context).await
    }

    async fn read_file(&self, repo: &RepoPath, query: RevisionFile) -> GitResult<Vec<u8>> {
        crate::operations::repository::read_file(repo.as_path(), query, &self.context).await
    }

    async fn snapshot(&self, repo: &RepoPath) -> GitResult<TreeSnapshot> {
        crate::operations::repository::snapshot(repo.as_path(), &self.context).await
    }

    async fn search(&self, repo: &RepoPath, query: SearchQuery) -> GitResult<SearchStream> {
        crate::operations::repository::search(repo.as_path(), query, &self.context).await
    }

    async fn list_files(&self, repo: &RepoPath, query: FileQuery) -> GitResult<Vec<PathBuf>> {
        crate::operations::repository::list_files(repo.as_path(), query, &self.context).await
    }

    async fn hook_support_files(&self, repo: &RepoPath) -> GitResult<Vec<PathBuf>> {
        crate::operations::repository::hook_support_files(repo.as_path(), &self.context).await
    }

    async fn update_excludes(&self, repo: &RepoPath, update: ExcludeUpdate) -> GitResult<()> {
        crate::operations::repository::update_excludes(
            repo.as_path(),
            update,
            &self.context,
            self.locks(),
        )
        .await
    }

    async fn recent_coauthors(&self, repo: &RepoPath) -> GitResult<Vec<Coauthor>> {
        crate::operations::repository::recent_coauthors(repo.as_path(), &self.context).await
    }
}

/// Remote operations bound to one operation context.
///
/// The handle is not `Clone` because the [`Remotes::clone`] operation would
/// otherwise be ambiguous with `Clone::clone`; create a new handle from [`Git`]
/// for another operation context.
pub struct RemotesHandle {
    context: GitContext,
    locks: Arc<LockManager>,
}

impl RemotesHandle {
    pub fn context(&self) -> &GitContext {
        &self.context
    }

    pub(crate) fn locks(&self) -> &Arc<LockManager> {
        &self.locks
    }
}

impl Remotes for RemotesHandle {
    async fn origin(&self, repo: &RepoPath) -> GitResult<Option<String>> {
        crate::operations::remotes::origin(repo.as_path(), &self.context).await
    }

    fn parse_url(&self, raw: &str) -> GitResult<RemoteUrl> {
        crate::operations::remotes::parse_url(raw)
    }

    fn same_url(&self, left: &str, right: &str) -> bool {
        crate::operations::remotes::same_url(left, right)
    }

    async fn clone(&self, request: CloneRequest) -> GitResult<RepositoryInfo> {
        crate::operations::remotes::clone(request, &self.context, self.locks()).await
    }

    async fn fetch(&self, repo: &RepoPath, request: FetchRequest) -> GitResult<FetchOutcome> {
        crate::operations::remotes::fetch(repo.as_path(), request, &self.context, self.locks())
            .await
    }

    async fn pull(&self, repo: &RepoPath, request: PullRequest) -> GitResult<IntegrationOutcome> {
        crate::operations::remotes::pull(repo.as_path(), request, &self.context, self.locks()).await
    }

    async fn push(&self, repo: &RepoPath, request: PushRequest) -> GitResult<PushOutcome> {
        crate::operations::remotes::push(repo.as_path(), request, &self.context, self.locks()).await
    }

    async fn ls_remote(&self, request: RemoteRefsQuery) -> GitResult<Vec<RefInfo>> {
        crate::operations::remotes::ls_remote(request, &self.context).await
    }

    async fn is_published(&self, repo: &RepoPath, range: RefPair) -> GitResult<bool> {
        crate::operations::remotes::is_published(repo.as_path(), range, &self.context).await
    }
}

/// Index, branch, stash, tag, commit and integration writes bound to one
/// operation context.
#[derive(Clone)]
pub struct ChangesHandle {
    context: GitContext,
    locks: Arc<LockManager>,
}

impl ChangesHandle {
    pub fn context(&self) -> &GitContext {
        &self.context
    }

    pub(crate) fn locks(&self) -> &Arc<LockManager> {
        &self.locks
    }
}

impl Changes for ChangesHandle {
    async fn stage(&self, repo: &RepoPath, paths: &[PathBuf]) -> GitResult<()> {
        crate::operations::changes::stage(repo.as_path(), paths, &self.context, self.locks()).await
    }

    async fn unstage(&self, repo: &RepoPath, paths: &[PathBuf]) -> GitResult<()> {
        crate::operations::changes::unstage(repo.as_path(), paths, &self.context, self.locks())
            .await
    }

    async fn discard(&self, repo: &RepoPath, request: DiscardRequest) -> GitResult<()> {
        crate::operations::changes::discard(repo.as_path(), request, &self.context, self.locks())
            .await
    }

    fn prepare_commit_message(
        &self,
        request: CommitMessageRequest,
    ) -> GitResult<PreparedCommitMessage> {
        crate::operations::changes::prepare_commit_message(request)
    }

    fn validate_commit_message(
        &self,
        message: &str,
        settings: &CommitMessageSettings,
    ) -> GitResult<Vec<CommitViolation>> {
        crate::operations::changes::validate_commit_message(message, settings)
    }

    fn clean_commit_message(
        &self,
        message: &str,
        settings: &CommitMessageSettings,
    ) -> GitResult<String> {
        crate::operations::changes::clean_commit_message(message, settings)
    }

    async fn commit(&self, repo: &RepoPath, request: CommitRequest) -> GitResult<CommitOutcome> {
        crate::operations::changes::commit(repo.as_path(), request, &self.context, self.locks())
            .await
    }

    async fn amend(&self, repo: &RepoPath, request: AmendRequest) -> GitResult<CommitOutcome> {
        crate::operations::changes::amend(repo.as_path(), request, &self.context, self.locks())
            .await
    }

    async fn squash(&self, repo: &RepoPath, request: SquashRequest) -> GitResult<CommitOutcome> {
        crate::operations::changes::squash(repo.as_path(), request, &self.context, self.locks())
            .await
    }

    async fn cherry_pick(
        &self,
        repo: &RepoPath,
        request: CherryPickRequest,
    ) -> GitResult<IntegrationOutcome> {
        crate::operations::changes::cherry_pick(
            repo.as_path(),
            request,
            &self.context,
            self.locks(),
        )
        .await
    }

    async fn revert(
        &self,
        repo: &RepoPath,
        request: RevertRequest,
    ) -> GitResult<IntegrationOutcome> {
        crate::operations::changes::revert(repo.as_path(), request, &self.context, self.locks())
            .await
    }

    async fn reset(&self, repo: &RepoPath, request: ResetRequest) -> GitResult<ResetOutcome> {
        crate::operations::changes::reset(repo.as_path(), request, &self.context, self.locks())
            .await
    }

    async fn branch(&self, repo: &RepoPath, action: BranchAction) -> GitResult<BranchOutcome> {
        crate::operations::changes::branch(repo.as_path(), action, &self.context, self.locks())
            .await
    }

    async fn stash(&self, repo: &RepoPath, action: StashAction) -> GitResult<StashOutcome> {
        crate::operations::changes::stash(repo.as_path(), action, &self.context, self.locks()).await
    }

    async fn tag(&self, repo: &RepoPath, action: TagAction) -> GitResult<TagOutcome> {
        crate::operations::changes::tag(repo.as_path(), action, &self.context, self.locks()).await
    }

    async fn update_internal_ref(
        &self,
        repo: &RepoPath,
        action: InternalRefAction,
    ) -> GitResult<()> {
        crate::operations::changes::update_internal_ref(
            repo.as_path(),
            action,
            &self.context,
            self.locks(),
        )
        .await
    }

    async fn merge(&self, repo: &RepoPath, request: MergeRequest) -> GitResult<IntegrationOutcome> {
        crate::operations::changes::merge(repo.as_path(), request, &self.context, self.locks())
            .await
    }

    async fn rebase(
        &self,
        repo: &RepoPath,
        request: RebaseRequest,
    ) -> GitResult<IntegrationOutcome> {
        crate::operations::changes::rebase(repo.as_path(), request, &self.context, self.locks())
            .await
    }

    async fn apply_commit_plan(
        &self,
        repo: &RepoPath,
        plan: CommitPlan,
    ) -> GitResult<CommitPlanOutcome> {
        crate::operations::changes::apply_commit_plan(
            repo.as_path(),
            plan,
            &self.context,
            self.locks(),
        )
        .await
    }

    async fn rollback_commits(&self, repo: &RepoPath, request: RollbackCommits) -> GitResult<()> {
        crate::operations::changes::rollback_commits(
            repo.as_path(),
            request,
            &self.context,
            self.locks(),
        )
        .await
    }
}

/// Conflict state and resolution bound to one operation context.
#[derive(Clone)]
pub struct ConflictsHandle {
    context: GitContext,
    locks: Arc<LockManager>,
}

impl ConflictsHandle {
    pub fn context(&self) -> &GitContext {
        &self.context
    }

    pub(crate) fn locks(&self) -> &Arc<LockManager> {
        &self.locks
    }
}

impl Conflicts for ConflictsHandle {
    async fn state(&self, repo: &RepoPath) -> GitResult<Option<ConflictState>> {
        crate::operations::conflicts::state(repo.as_path(), &self.context).await
    }

    async fn read_index_stages(&self, repo: &RepoPath, path: &Path) -> GitResult<IndexStages> {
        crate::operations::conflicts::read_index_stages(repo.as_path(), path, &self.context).await
    }

    async fn update_resolution(&self, repo: &RepoPath, resolution: Resolution) -> GitResult<()> {
        crate::operations::conflicts::update_resolution(
            repo.as_path(),
            resolution,
            &self.context,
            self.locks(),
        )
        .await
    }

    async fn continue_operation(&self, repo: &RepoPath) -> GitResult<IntegrationOutcome> {
        crate::operations::conflicts::continue_operation(
            repo.as_path(),
            &self.context,
            self.locks(),
        )
        .await
    }

    async fn abort_operation(&self, repo: &RepoPath) -> GitResult<()> {
        crate::operations::conflicts::abort_operation(repo.as_path(), &self.context, self.locks())
            .await
    }
}

/// Worktree operations bound to one operation context.
#[derive(Clone)]
pub struct WorktreesHandle {
    context: GitContext,
    locks: Arc<LockManager>,
}

impl WorktreesHandle {
    pub fn context(&self) -> &GitContext {
        &self.context
    }

    pub(crate) fn locks(&self) -> &Arc<LockManager> {
        &self.locks
    }
}

impl Worktrees for WorktreesHandle {
    async fn list(&self, repo: &RepoPath) -> GitResult<Vec<WorktreeInfo>> {
        crate::worktree::list(repo.as_path(), &self.context).await
    }

    async fn create(&self, repo: &RepoPath, request: CreateWorktree) -> GitResult<WorktreeInfo> {
        crate::worktree::create(repo.as_path(), request, &self.context, self.locks()).await
    }

    async fn inspect_removal(
        &self,
        repo: &RepoPath,
        query: WorktreeRemovalQuery,
    ) -> GitResult<WorktreeRemovalCheck> {
        crate::worktree::inspect_removal(repo.as_path(), query, &self.context).await
    }

    async fn remove(&self, repo: &RepoPath, request: RemoveWorktree) -> GitResult<()> {
        crate::worktree::remove(repo.as_path(), request, &self.context, self.locks()).await
    }

    async fn prune(&self, repo: &RepoPath) -> GitResult<()> {
        crate::worktree::prune(repo.as_path(), &self.context, self.locks()).await
    }
}
