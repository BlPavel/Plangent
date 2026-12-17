//! Policy and restriction rule engine.
//!
//! [`evaluator`] holds pure evaluation functions, [`shell_parser`] ports the
//! shell command parsers from `permissions.ts`, and [`matcher`] handles path
//! normalization, glob masks, substrings and regular expressions.

pub mod evaluator;
pub mod matcher;
pub mod shell_parser;

pub use evaluator::{evaluate_fs_operation, evaluate_permission};
pub use shell_parser::{
    extract_command_paths, is_plain_git_command, is_plain_read_command, plain_file_write_path,
    plain_read_paths, shell_git_decision, shell_git_decision_for_command, ShellGitDecision,
};
