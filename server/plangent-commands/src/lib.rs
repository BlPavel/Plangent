//! Command policy, agent command execution and project launch-command
//! discovery for Plangent.
//!
//! Level 1 crate that depends locally only on `plangent-utils` and
//! `plangent-terminals`. It owns no database state: effective restriction
//! rules are passed with every request and decisions are pure functions of the
//! request, session policy and rules. The crate has three independent
//! submodules: `policy` evaluates restriction rules for agent calls, `runner`
//! executes agent commands through the shared heavy-slot queue, temporary logs
//! and the real operating-system process tree, and `launch` discovers project
//! launch commands from project manifests without keeping state between calls.

#![forbid(unsafe_code)]

pub mod api;
pub mod launch;
pub mod models;
pub mod policy;
pub mod runner;

pub use api::Commands;
pub use launch::list_launch_commands;
pub use models::{
    CommandCancellation, CommandLogQuery, CommandLogSlice, CommandRequest, CommandResult,
    CommandsError, CommandsResult, DecisionOutcome, DecisionReasonKind, EvaluateFsRequest,
    EvaluatePermissionRequest, EvaluationDecision, FolderScope, FsOperationKind, LaunchCommand,
    MatchedRuleInfo, PermissionPolicy, RestrictionAction, RestrictionKind, RestrictionMatchMode,
    RestrictionRule, SlotEntry, SlotStatus, ToolCallContext, WriteScopeRule,
};
pub use policy::{
    evaluate_fs_operation, evaluate_permission, extract_command_paths, is_plain_git_command,
    is_plain_read_command, plain_file_write_path, plain_read_paths, shell_git_decision,
    shell_git_decision_for_command, ShellGitDecision,
};
