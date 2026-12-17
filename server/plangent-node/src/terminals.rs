//! JavaScript exports of the terminals module.
//!
//! One `Terminals` class serves every consumer of the process. Requests and
//! results cross the boundary as JSON; PTY output and exits arrive through the
//! single weak `ThreadsafeFunction` registered in the constructor. Module
//! errors keep their server codes through [`crate::bridge::NativeError`].

use std::collections::HashMap;

use napi::bindgen_prelude::Unknown;
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi::Status;
use plangent_terminals::{
    CreateTerminalRequest, ProcessTree, Sessions, Shells, TerminalError, TerminalEvent,
    TerminalFilter, TerminalId, TerminalSize, Terminals,
};

use crate::bridge::NativeCallResult;

/// PTY event as it crosses the Node-API boundary.
///
/// napi-rs exposes the snake-case fields as `sessionId`, `instanceId` and
/// `exitCode`. `instanceId` names the PTY start and `seq` grows with the
/// output, so the adapter can skip events a new socket already got in its
/// snapshot and ignore events of a previous PTY start.
#[napi(object)]
pub struct NativeTerminalEvent {
    /// `"data"` or `"exit"`.
    pub kind: String,
    pub session_id: String,
    pub instance_id: String,
    pub seq: u32,
    pub data: Option<String>,
    pub exit_code: Option<i32>,
}

impl From<TerminalEvent> for NativeTerminalEvent {
    fn from(event: TerminalEvent) -> Self {
        match event {
            TerminalEvent::Data {
                session_id,
                instance_id,
                seq,
                data,
            } => Self {
                kind: "data".to_owned(),
                session_id: session_id.0,
                instance_id,
                seq,
                data: Some(data),
                exit_code: None,
            },
            TerminalEvent::Exit {
                session_id,
                instance_id,
                seq,
                exit_code,
            } => Self {
                kind: "exit".to_owned(),
                session_id: session_id.0,
                instance_id,
                seq,
                data: None,
                exit_code: Some(exit_code),
            },
        }
    }
}

/// Receiver of the PTY events of every session of the module.
///
/// The weak mode (`true`) unrefs the callback, so idle terminals do not keep
/// the Node.js event loop alive; a queued event still runs it.
pub type TerminalEventFunction = ThreadsafeFunction<
    NativeTerminalEvent,
    Unknown<'static>,
    NativeTerminalEvent,
    Status,
    false,
    true,
>;

/// The terminals section of the addon.
#[napi(js_name = "Terminals")]
pub struct TerminalsModule {
    terminals: Terminals,
}

#[napi]
impl TerminalsModule {
    /// Creates the module and registers the PTY event receiver.
    ///
    /// The receiver is created once per instance; the adapter routes the events
    /// to the WebSocket clients of each session.
    #[napi(constructor)]
    pub fn new(on_event: TerminalEventFunction) -> Self {
        let terminals = Terminals::new(std::sync::Arc::new(move |event: TerminalEvent| {
            let _ = on_event.call(event.into(), ThreadsafeFunctionCallMode::NonBlocking);
        }));
        Self { terminals }
    }

    /// Shells available on the platform; the first one is the default.
    #[napi]
    pub fn list_shells(&self) -> NativeCallResult {
        NativeCallResult::terminal_json(&self.terminals.shells().list())
    }

    /// Registered terminals, optionally filtered by project and workspace.
    #[napi]
    pub fn list_terminals(&self, filter: Option<serde_json::Value>) -> NativeCallResult {
        let filter = match filter {
            Some(value) => match decode::<TerminalFilter>(value) {
                Ok(filter) => filter,
                Err(error) => return NativeCallResult::terminal_error(error),
            },
            None => TerminalFilter::default(),
        };
        NativeCallResult::terminal_json(&self.terminals.sessions().list(filter))
    }

    /// One terminal by identifier; `null` when it does not exist.
    #[napi]
    pub fn get_terminal(&self, id: String) -> NativeCallResult {
        NativeCallResult::terminal_json(&self.terminals.sessions().get(&TerminalId(id)))
    }

    /// Creates a terminal, starts its PTY and registers it in memory.
    #[napi]
    pub fn create_terminal(&self, request: serde_json::Value) -> NativeCallResult {
        let request = match decode::<CreateTerminalRequest>(request) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::terminal_error(error),
        };
        NativeCallResult::terminal(self.terminals.sessions().create(request))
    }

    /// Renames a terminal; an empty title keeps the previous name.
    #[napi]
    pub fn rename_terminal(&self, id: String, title: String) -> NativeCallResult {
        NativeCallResult::terminal(self.terminals.sessions().rename(&TerminalId(id), title))
    }

    /// Buffer and exit code for a newly attached WebSocket.
    #[napi]
    pub fn snapshot_terminal(&self, id: String) -> NativeCallResult {
        NativeCallResult::terminal(self.terminals.sessions().snapshot(&TerminalId(id)))
    }

    /// Writes user input to the PTY; a completed session ignores the write.
    #[napi]
    pub fn write_terminal(&self, id: String, data: String) -> NativeCallResult {
        match self.terminals.sessions().write(&TerminalId(id), &data) {
            Ok(()) => NativeCallResult::terminal_json(&serde_json::Value::Null),
            Err(error) => NativeCallResult::terminal_error(error),
        }
    }

    /// Resizes the PTY; a zero or out-of-range size is `invalid_input`.
    #[napi]
    pub fn resize_terminal(&self, id: String, cols: u32, rows: u32) -> NativeCallResult {
        let size = match terminal_size(cols, rows) {
            Ok(size) => size,
            Err(error) => return NativeCallResult::terminal_error(error),
        };
        match self.terminals.sessions().resize(&TerminalId(id), size) {
            Ok(()) => NativeCallResult::terminal_json(&serde_json::Value::Null),
            Err(error) => NativeCallResult::terminal_error(error),
        }
    }

    /// Clears the output ring buffer of the session.
    #[napi]
    pub fn clear_terminal_buffer(&self, id: String) -> NativeCallResult {
        NativeCallResult::terminal(self.terminals.sessions().clear_buffer(&TerminalId(id)))
    }

    /// Stops the process tree and starts a fresh PTY with the same identity.
    #[napi]
    pub async fn restart_terminal(
        &self,
        id: String,
        env: Option<serde_json::Value>,
    ) -> NativeCallResult {
        let env = match env {
            Some(value) => match decode::<HashMap<String, String>>(value) {
                Ok(env) => env,
                Err(error) => return NativeCallResult::terminal_error(error),
            },
            None => HashMap::new(),
        };
        let sessions = self.terminals.sessions();
        NativeCallResult::terminal(sessions.restart(&TerminalId(id), env).await)
    }

    /// Idempotently stops the process tree and removes the terminal.
    #[napi]
    pub async fn close_terminal(&self, id: String) -> NativeCallResult {
        let sessions = self.terminals.sessions();
        NativeCallResult::terminal(sessions.close(&TerminalId(id)).await)
    }

    /// Closes every terminal of the workspace in parallel.
    #[napi]
    pub async fn close_workspace_terminals(&self, workspace_id: String) -> NativeCallResult {
        let sessions = self.terminals.sessions();
        NativeCallResult::terminal(sessions.close_workspace(&workspace_id).await)
    }

    /// Closes every terminal of the process at server shutdown.
    #[napi]
    pub async fn shutdown_terminals(&self) -> NativeCallResult {
        let sessions = self.terminals.sessions();
        NativeCallResult::terminal(sessions.shutdown().await)
    }

    /// Live terminals of the project that run child processes.
    #[napi]
    pub async fn running_in_project(&self, project_id: String) -> NativeCallResult {
        let sessions = self.terminals.sessions();
        NativeCallResult::terminal(sessions.running_in_project(&project_id).await)
    }

    /// Live terminals of other workspaces that still run processes.
    #[napi]
    pub async fn viewing_warnings(
        &self,
        project_id: String,
        workspace_id: Option<String>,
    ) -> NativeCallResult {
        let sessions = self.terminals.sessions();
        NativeCallResult::terminal(
            sessions
                .viewing_warnings(&project_id, workspace_id.as_deref())
                .await,
        )
    }

    /// Children of the given PIDs from one process-table snapshot.
    #[napi]
    pub async fn child_processes_of(&self, pids: Vec<u32>) -> NativeCallResult {
        let process_tree = self.terminals.process_tree();
        NativeCallResult::terminal(process_tree.child_processes_of(&pids).await)
    }

    /// Idempotently stops a process and all its descendants.
    #[napi]
    pub async fn kill_process_tree(&self, pid: u32) -> NativeCallResult {
        let process_tree = self.terminals.process_tree();
        NativeCallResult::terminal(process_tree.kill_process_tree(pid).await)
    }
}

fn terminal_size(cols: u32, rows: u32) -> Result<TerminalSize, TerminalError> {
    let invalid = || TerminalError::InvalidInput {
        message: format!("Некорректный размер терминала: {cols}×{rows}"),
    };
    Ok(TerminalSize {
        cols: u16::try_from(cols).map_err(|_| invalid())?,
        rows: u16::try_from(rows).map_err(|_| invalid())?,
    })
}

fn decode<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T, TerminalError> {
    serde_json::from_value(value).map_err(|error| TerminalError::InvalidInput {
        message: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_create_requests_in_camel_case() {
        let request = decode::<CreateTerminalRequest>(json!({
            "projectId": "project-1",
            "workspaceId": "workspace-1",
            "cwd": "C:/repo",
            "shell": "pwsh",
            "command": "npm run dev",
            "title": "dev",
            "env": { "TERM": "xterm-256color" },
            "cols": 220,
            "rows": 50,
        }))
        .expect("decode the create request");
        assert_eq!(request.project_id, "project-1");
        assert_eq!(request.workspace_id.as_deref(), Some("workspace-1"));
        assert_eq!(request.shell.as_deref(), Some("pwsh"));
        assert_eq!(request.command.as_deref(), Some("npm run dev"));
        assert_eq!(request.title.as_deref(), Some("dev"));
        assert_eq!(
            request.env.get("TERM").map(String::as_str),
            Some("xterm-256color")
        );
        assert_eq!(request.cols, Some(220));
        assert_eq!(request.rows, Some(50));

        let minimal = decode::<CreateTerminalRequest>(json!({
            "projectId": "project-1",
            "cwd": "C:/repo",
        }))
        .expect("decode the minimal create request");
        assert_eq!(minimal.workspace_id, None);
        assert_eq!(minimal.shell, None);
        assert_eq!(minimal.command, None);
        assert_eq!(minimal.title, None);
        assert!(minimal.env.is_empty());
    }

    #[test]
    fn decodes_every_terminal_filter() {
        let any = decode::<TerminalFilter>(json!({
            "projectId": "project-1",
            "workspace": { "kind": "any" },
        }))
        .expect("decode the any filter");
        assert_eq!(any.project_id.as_deref(), Some("project-1"));
        assert!(matches!(
            any.workspace,
            plangent_terminals::WorkspaceFilter::Any
        ));

        let root = decode::<TerminalFilter>(json!({ "workspace": { "kind": "rootOnly" } }))
            .expect("decode the root filter");
        assert!(matches!(
            root.workspace,
            plangent_terminals::WorkspaceFilter::RootOnly
        ));

        let workspace = decode::<TerminalFilter>(json!({
            "workspace": { "kind": "workspace", "id": "workspace-1" },
        }))
        .expect("decode the workspace filter");
        assert!(matches!(
            workspace.workspace,
            plangent_terminals::WorkspaceFilter::Workspace(ref id) if id == "workspace-1"
        ));

        let unfiltered = decode::<TerminalFilter>(json!({
            "workspace": { "kind": "any" },
        }))
        .expect("decode the unfiltered query");
        assert_eq!(unfiltered.project_id, None);
        assert!(matches!(
            unfiltered.workspace,
            plangent_terminals::WorkspaceFilter::Any
        ));
    }

    #[test]
    fn rejects_malformed_requests_as_invalid_input() {
        let error = decode::<CreateTerminalRequest>(json!({ "cwd": 1 }))
            .expect_err("a request without projectId must fail");
        assert!(matches!(error, TerminalError::InvalidInput { .. }));

        let error = decode::<HashMap<String, String>>(json!({ "TERM": 42 }))
            .expect_err("a non-string env value must fail");
        assert!(matches!(error, TerminalError::InvalidInput { .. }));
    }

    #[test]
    fn decodes_environment_overrides() {
        let env = decode::<HashMap<String, String>>(json!({
            "TERM": "xterm-256color",
            "PLANGENT_PORT_SLOT": "2",
        }))
        .expect("decode the environment");
        assert_eq!(env.get("TERM").map(String::as_str), Some("xterm-256color"));
        assert_eq!(env.get("PLANGENT_PORT_SLOT").map(String::as_str), Some("2"));
    }

    #[test]
    fn converts_data_events_to_the_node_shape() {
        let event = NativeTerminalEvent::from(TerminalEvent::Data {
            session_id: TerminalId("shell-1".to_owned()),
            instance_id: "pty-1".to_owned(),
            seq: 7,
            data: "hello".to_owned(),
        });

        assert_eq!(event.kind, "data");
        assert_eq!(event.session_id, "shell-1");
        assert_eq!(event.instance_id, "pty-1");
        assert_eq!(event.seq, 7);
        assert_eq!(event.data.as_deref(), Some("hello"));
        assert_eq!(event.exit_code, None);
    }

    #[test]
    fn converts_exit_events_to_the_node_shape() {
        let event = NativeTerminalEvent::from(TerminalEvent::Exit {
            session_id: TerminalId("shell-1".to_owned()),
            instance_id: "pty-1".to_owned(),
            seq: 8,
            exit_code: 3,
        });

        assert_eq!(event.kind, "exit");
        assert_eq!(event.session_id, "shell-1");
        assert_eq!(event.instance_id, "pty-1");
        assert_eq!(event.seq, 8);
        assert_eq!(event.data, None);
        assert_eq!(event.exit_code, Some(3));
    }

    #[test]
    fn accepts_a_terminal_size_that_fits_the_contract() {
        let size = terminal_size(220, 50).expect("accept the size");
        assert_eq!(size.cols, 220);
        assert_eq!(size.rows, 50);

        let error = terminal_size(u32::MAX, 50).expect_err("reject an out-of-range size");
        assert!(matches!(error, TerminalError::InvalidInput { .. }));
        assert!(
            terminal_size(220, 0).is_ok(),
            "zero is rejected by the PTY, not the bridge"
        );
    }
}
