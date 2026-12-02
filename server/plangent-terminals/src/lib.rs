//! Terminals module of the Plangent server.
//!
//! The crate owns interactive PTY terminals, shell detection and operations on
//! the operating system process tree. Consumers keep their own HTTP and
//! WebSocket contracts; this module owns terminal state and PTY lifetimes.

#![forbid(unsafe_code)]

pub mod api;
pub mod contract;
pub mod process_tree;
pub mod pty;
pub mod sessions;
pub mod shells;

pub use api::{ProcessTree, Sessions, Shells, Terminals};
pub use contract::{
    ChildProcessInfo, CreateTerminalRequest, EventSink, RunningTerminalInfo, ShellInfo,
    TerminalError, TerminalEvent, TerminalFilter, TerminalId, TerminalInfo, TerminalResult,
    TerminalSize, TerminalSnapshot, TerminalStatus, WorkspaceFilter,
};
pub use process_tree::SystemProcessTree;
pub use shells::DetectedShells;
