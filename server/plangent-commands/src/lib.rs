//! Command policy and restriction rules engine for Plangent.
//!
//! Level 1 crate that depends locally only on `plangent-utils`. It owns no
//! database state: effective restriction rules are passed with every request
//! and decisions are pure functions of the request, session policy and rules.

#![forbid(unsafe_code)]

pub mod api;
pub mod models;
pub mod policy;
pub mod runner;

pub use api::Commands;
pub use models::{
    CommandCancellation, CommandLogQuery, CommandLogSlice, CommandRequest, CommandResult,
    CommandsError, CommandsResult, DecisionOutcome, DecisionReasonKind, EvaluateFsRequest,
    EvaluatePermissionRequest, EvaluationDecision, FolderScope, FsOperationKind, MatchedRuleInfo,
    PermissionPolicy, ProcessTreeTerminator, RestrictionAction, RestrictionKind,
    RestrictionMatchMode, RestrictionRule, SlotEntry, SlotStatus, ToolCallContext,
};
pub use policy::{
    evaluate_fs_operation, evaluate_permission, extract_command_paths, is_plain_git_command,
    is_plain_read_command, plain_file_write_path, plain_read_paths, shell_git_decision,
    shell_git_decision_for_command, ShellGitDecision,
};
