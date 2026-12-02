//! Public module API: the `Terminals` handle and its typed operations.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use crate::contract::{
    ChildProcessInfo, CreateTerminalRequest, EventSink, RunningTerminalInfo, ShellInfo,
    TerminalFilter, TerminalId, TerminalInfo, TerminalResult, TerminalSize, TerminalSnapshot,
};
use crate::process_tree::SystemProcessTree;
use crate::sessions::SessionRegistry;
use crate::shells::DetectedShells;

/// Detection of the shells available on the platform.
pub trait Shells {
    /// Available shells; the first entry is the default shell.
    fn list(&self) -> Vec<ShellInfo>;
}

/// Registry and lifecycle of interactive terminals.
///
/// Async operations are `Send` futures so Node-API callers can run them on
/// the shared runtime.
pub trait Sessions {
    /// Creates a terminal, starts its PTY and registers it in memory.
    fn create(&self, request: CreateTerminalRequest) -> TerminalResult<TerminalInfo>;

    /// Registered terminals with their current status and `exit_code`.
    fn list(&self, filter: TerminalFilter) -> Vec<TerminalInfo>;

    /// One terminal by identifier.
    fn get(&self, id: &TerminalId) -> Option<TerminalInfo>;

    /// Renames a terminal: trims spaces and limits the title to 100 characters;
    /// an empty string keeps the previous name.
    fn rename(&self, id: &TerminalId, title: String) -> TerminalResult<TerminalInfo>;

    /// Current buffer (up to 50 000 characters) and `exit_code` for a new
    /// subscriber.
    fn snapshot(&self, id: &TerminalId) -> TerminalResult<TerminalSnapshot>;

    /// Writes user input to the PTY. Writes to an exited session are ignored.
    fn write(&self, id: &TerminalId, data: &str) -> TerminalResult<()>;

    /// Resizes the PTY. Returns `InvalidInput` when `cols == 0 || rows == 0`.
    fn resize(&self, id: &TerminalId, size: TerminalSize) -> TerminalResult<()>;

    /// Clears the ring buffer of the session output.
    fn clear_buffer(&self, id: &TerminalId) -> TerminalResult<TerminalInfo>;

    /// Stops the current PTY with its process tree and starts a new one with
    /// the same `id`, `title`, `shell`, `cwd` and a fresh `env`.
    fn restart(
        &self,
        id: &TerminalId,
        env: HashMap<String, String>,
    ) -> impl Future<Output = TerminalResult<TerminalInfo>> + Send;

    /// Idempotently stops the process tree, closes the PTY and removes the
    /// terminal from the registry.
    fn close(&self, id: &TerminalId) -> impl Future<Output = TerminalResult<()>> + Send;

    /// Closes every terminal of the workspace in parallel.
    fn close_workspace(
        &self,
        workspace_id: &str,
    ) -> impl Future<Output = TerminalResult<()>> + Send;

    /// Closes every terminal of the process (at server shutdown) in parallel.
    fn shutdown(&self) -> impl Future<Output = TerminalResult<()>> + Send;

    /// Live terminals of the project that run child processes (one snapshot of
    /// the operating system process table).
    fn running_in_project(
        &self,
        project_id: &str,
    ) -> impl Future<Output = TerminalResult<Vec<RunningTerminalInfo>>> + Send;

    /// Live terminals of the project with running processes in other
    /// workspaces (`workspace_id != target`).
    fn viewing_warnings(
        &self,
        project_id: &str,
        workspace_id: Option<&str>,
    ) -> impl Future<Output = TerminalResult<Vec<RunningTerminalInfo>>> + Send;
}

/// Low-level operations on the operating system process tree (for terminals and
/// external consumers).
pub trait ProcessTree {
    /// Children of the given PIDs from one pass over the process table.
    fn child_processes_of(
        &self,
        pids: &[u32],
    ) -> impl Future<Output = TerminalResult<HashMap<u32, Vec<ChildProcessInfo>>>> + Send;

    /// Idempotently stops `pid` and all its descendants. Safe when the process
    /// has already exited.
    fn kill_process_tree(&self, pid: u32) -> impl Future<Output = TerminalResult<()>> + Send;
}

/// Entry point of the `plangent-terminals` module. One instance per process;
/// cloning it shares the same sessions, shells and process tree.
#[derive(Clone)]
pub struct Terminals {
    inner: Arc<TerminalsInner>,
}

/// Shared state of one module instance.
struct TerminalsInner {
    shells: DetectedShells,
    sessions: SessionRegistry,
    process_tree: SystemProcessTree,
}

impl Terminals {
    /// Maximum size of the output ring buffer in characters (`char`).
    pub const MAX_BUFFER_CHARS: usize = 50_000;

    /// Creates the module with shell detection and the PTY event sink.
    pub fn new(on_event: EventSink) -> Self {
        let shells = DetectedShells::detect();
        let process_tree = SystemProcessTree::new();
        let sessions = SessionRegistry::new(shells.list(), Arc::clone(&on_event), process_tree);
        Self {
            inner: Arc::new(TerminalsInner {
                shells,
                sessions,
                process_tree,
            }),
        }
    }

    /// Shell detection of the platform; the first entry is the default shell.
    pub fn shells(&self) -> impl Shells + '_ {
        self.inner.shells.clone()
    }

    /// Registry and lifecycle of interactive terminals. The returned handle
    /// shares the registry with this `Terminals` instance.
    pub fn sessions(&self) -> impl Sessions + '_ {
        self.inner.sessions.clone()
    }

    /// Process-tree operations for terminals and external consumers.
    pub fn process_tree(&self) -> impl ProcessTree + '_ {
        self.inner.process_tree
    }
}
