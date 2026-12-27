//! Git module of the Plangent server.
//!
//! The crate executes Git CLI commands and exposes typed operations through
//! [`api::Git`]. Consumers keep their own permission, confirmation and workflow
//! rules; this module owns Git state, process execution, locking and diagnostics.

#![forbid(unsafe_code)]

pub mod api;
mod commit_message;
pub mod contract;
// Operations are wired into the public traits in the following steps.
#[allow(dead_code)]
mod operations;
mod worktree;

pub use api::{
    Changes, ChangesHandle, Conflicts, ConflictsHandle, Git, Remotes, RemotesHandle, Repository,
    RepositoryHandle, Worktrees, WorktreesHandle,
};
pub use contract::{
    AmendRequest, BranchAction, BranchOutcome, BranchTarget, ChangeKind, CherryPickRequest,
    CloneRequest, Coauthor, CommitId, CommitInfo, CommitMessageInput, CommitMessageRequest,
    CommitMessageSettings, CommitOutcome, CommitPlan, CommitPlanOutcome, CommitPlanStop,
    CommitPlanStopKind, CommitRequest, CommitViolation, ConflictCommit, ConflictFile, ConflictKind,
    ConflictOnto, ConflictSide, ConflictState, ConflictStep, CreateWorktree, CreatedCommit, Diff,
    DiffFile, DiffQuery, DiffRange, DiscardRequest, ExcludeUpdate, FetchOutcome, FetchRequest,
    FileQuery, GitContext, GitError, GitOutput, GitRef, GitResult, HistoryQuery, IndexStage,
    IndexStages, IntegrationOutcome, InternalRefAction, MergeRequest, PlannedCommit,
    PreparedCommitMessage, ProgressSink, PullMode, PullRequest, PushOutcome, PushRequest,
    PushTarget, RebaseRequest, RefInfo, RefKind, RefPair, RefQuery, RemoteRefsQuery, RemoteSource,
    RemoteUrl, RemoveWorktree, RepoPath, RepositoryInfo, RepositoryStatus, RepositorySummary,
    ResetMode, ResetOutcome, ResetRequest, Resolution, RevertRequest, Revision, RevisionFile,
    RollbackCommits, SearchMatch, SearchQuery, SearchStream, SquashRequest, StashAction, StashKind,
    StashOutcome, StatusEntry, TagAction, TagOutcome, TreeSnapshot, UpstreamStatus, ViolationKind,
    ViolationSeverity, WorktreeInfo, WorktreeRemovalCheck, WorktreeRemovalQuery, WorktreeSource,
};
