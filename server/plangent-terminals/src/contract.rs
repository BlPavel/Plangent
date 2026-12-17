//! Inputs, results and events of the terminals module.
//!
//! The types cross the Node-API boundary as JSON, so every struct and enum
//! keeps the `camelCase` names the server and client contracts use.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Identifier of a terminal session (format `shell-<uuid>`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalId(pub String);

/// Description of a shell available on the platform.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellInfo {
    /// Stable identifier (`pwsh`, `powershell`, `cmd`, `bash`, `default`).
    pub id: String,
    /// Short name for tab numbering (`pwsh`, `bash`, …).
    pub name: String,
    /// Name shown in the shell menu (`PowerShell 7`, …).
    pub label: String,
    /// Executable.
    pub command: String,
    /// Default launch arguments.
    pub args: Vec<String>,
}

/// Status of a PTY session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalStatus {
    Running,
    Exited,
}

/// State of a registered terminal.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalInfo {
    pub id: TerminalId,
    pub project_id: String,
    pub workspace_id: Option<String>,
    pub title: String,
    pub shell: String,
    pub cwd: PathBuf,
    pub status: TerminalStatus,
    pub exit_code: Option<i32>,
}

/// Request to create a terminal.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTerminalRequest {
    pub project_id: String,
    pub workspace_id: Option<String>,
    /// Existing working directory; validated at the module boundary.
    pub cwd: PathBuf,
    /// Identifier from [`ShellInfo::id`]; `None` or an unknown value selects the
    /// first (default) shell.
    pub shell: Option<String>,
    /// Optional command line to run in the shell instead of an interactive prompt.
    /// A restart runs the same command again.
    pub command: Option<String>,
    /// Initial tab title; falls back to the shell name and stays unique per project.
    pub title: Option<String>,
    /// Extra environment variables, layered over `std::env` and
    /// `TERM=xterm-256color`.
    #[serde(default)]
    pub env: HashMap<String, String>,
    /// Initial PTY size; defaults to 220×50.
    pub cols: Option<u16>,
    pub rows: Option<u16>,
}

/// Filter of the terminal list.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalFilter {
    pub project_id: Option<String>,
    pub workspace: WorkspaceFilter,
}

/// Workspace part of [`TerminalFilter`].
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "camelCase")]
pub enum WorkspaceFilter {
    /// Do not filter by workspace.
    #[default]
    Any,
    /// Only terminals of the project root folder (`workspace_id == None`).
    RootOnly,
    /// Only terminals of one workspace.
    Workspace(String),
}

/// PTY size in columns and rows (both > 0).
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

/// Buffer and exit code snapshot for a new subscriber.
///
/// `instance_id` names the PTY start the snapshot was read from and
/// `last_seq` is the sequence number of the last event already reflected in
/// the snapshot. A subscriber skips in-flight events up to that number and
/// events of an earlier start of the same terminal.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSnapshot {
    pub buffer: String,
    pub exit_code: Option<i32>,
    /// `None` while a restart moves the terminal between two PTYs.
    pub instance_id: Option<String>,
    pub last_seq: u32,
}

/// A child process started inside a shell.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildProcessInfo {
    pub pid: u32,
    pub name: String,
}

/// A live terminal of a project with a non-empty list of child processes.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningTerminalInfo {
    pub id: TerminalId,
    pub title: String,
    pub workspace_id: Option<String>,
    pub processes: Vec<ChildProcessInfo>,
}

/// Asynchronous event of a PTY session.
///
/// Every event carries the PTY instance it belongs to and a sequence number
/// that grows in the order the event effects reach the snapshot, so a new
/// subscriber can skip events it has already received and ignore events of a
/// previous PTY start of the same terminal.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TerminalEvent {
    Data {
        #[serde(rename = "sessionId")]
        session_id: TerminalId,
        #[serde(rename = "instanceId")]
        instance_id: String,
        seq: u32,
        data: String,
    },
    Exit {
        #[serde(rename = "sessionId")]
        session_id: TerminalId,
        #[serde(rename = "instanceId")]
        instance_id: String,
        seq: u32,
        #[serde(rename = "exitCode")]
        exit_code: i32,
    },
}

/// Receiver of the PTY events of every session of one `Terminals` instance.
pub type EventSink = Arc<dyn Fn(TerminalEvent) + Send + Sync>;

/// Typed errors of the module.
#[derive(Debug, Error)]
pub enum TerminalError {
    /// The terminal with the given `id` does not exist (HTTP 404).
    #[error("Терминал не найден")]
    NotFound { id: String },

    /// The working directory does not exist or is not a directory (HTTP 400).
    #[error(
        "Рабочая директория не существует: \"{path}\". Проверьте путь к репозиторию в настройках проекта."
    )]
    InvalidCwd { path: String },

    /// Invalid input parameters, for example `cols == 0` or `rows == 0`
    /// (HTTP 400).
    #[error("{message}")]
    InvalidInput { message: String },

    /// The shell was not found or the PTY could not be started (HTTP 400).
    #[error("Не удалось запустить \"{command}\": {message}")]
    SpawnFailed { command: String, message: String },

    /// PTY input/output or operating system process listing failed (HTTP 500).
    #[error("{message}")]
    Io { message: String },
}

pub type TerminalResult<T> = Result<T, TerminalError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_ids_are_transparent_strings() {
        let id = TerminalId("shell-1".to_owned());
        assert_eq!(serde_json::to_value(&id).expect("encode"), "shell-1");
        assert_eq!(
            serde_json::from_value::<TerminalId>(serde_json::json!("shell-1")).expect("decode"),
            id
        );
    }

    #[test]
    fn serializes_shell_info_in_camel_case() {
        let shell = ShellInfo {
            id: "pwsh".to_owned(),
            name: "pwsh".to_owned(),
            label: "PowerShell 7".to_owned(),
            command: "C:/Program Files/PowerShell/7/pwsh.exe".to_owned(),
            args: vec!["-NoLogo".to_owned()],
        };
        let encoded = serde_json::to_value(&shell).expect("encode");
        assert_eq!(
            encoded,
            serde_json::json!({
                "id": "pwsh",
                "name": "pwsh",
                "label": "PowerShell 7",
                "command": "C:/Program Files/PowerShell/7/pwsh.exe",
                "args": ["-NoLogo"],
            })
        );
        let decoded: ShellInfo = serde_json::from_value(encoded).expect("decode");
        assert_eq!(decoded.id, shell.id);
        assert_eq!(decoded.args, shell.args);
    }

    #[test]
    fn serializes_terminal_info_in_camel_case() {
        let terminal = TerminalInfo {
            id: TerminalId("shell-1".to_owned()),
            project_id: "project-1".to_owned(),
            workspace_id: Some("workspace-1".to_owned()),
            title: "pwsh".to_owned(),
            shell: "pwsh".to_owned(),
            cwd: PathBuf::from("C:/repo"),
            status: TerminalStatus::Running,
            exit_code: None,
        };
        let encoded = serde_json::to_value(&terminal).expect("encode");
        assert_eq!(encoded["id"], "shell-1");
        assert_eq!(encoded["projectId"], "project-1");
        assert_eq!(encoded["workspaceId"], "workspace-1");
        assert_eq!(encoded["cwd"], "C:/repo");
        assert_eq!(encoded["status"], "running");
        assert_eq!(encoded["exitCode"], serde_json::Value::Null);

        let exited = TerminalInfo {
            workspace_id: None,
            status: TerminalStatus::Exited,
            exit_code: Some(1),
            ..terminal
        };
        let encoded = serde_json::to_value(&exited).expect("encode");
        assert_eq!(encoded["workspaceId"], serde_json::Value::Null);
        assert_eq!(encoded["status"], "exited");
        assert_eq!(encoded["exitCode"], 1);
    }

    #[test]
    fn deserializes_create_request_with_defaults() {
        let request: CreateTerminalRequest = serde_json::from_value(serde_json::json!({
            "projectId": "project-1",
            "cwd": "C:/repo",
        }))
        .expect("decode");
        assert_eq!(request.project_id, "project-1");
        assert_eq!(request.workspace_id, None);
        assert_eq!(request.cwd, PathBuf::from("C:/repo"));
        assert_eq!(request.shell, None);
        assert_eq!(request.command, None);
        assert_eq!(request.title, None);
        assert!(request.env.is_empty());
        assert_eq!(request.cols, None);
        assert_eq!(request.rows, None);
    }

    #[test]
    fn deserializes_create_request_in_camel_case() {
        let request: CreateTerminalRequest = serde_json::from_value(serde_json::json!({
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
        .expect("decode");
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
    }

    #[test]
    fn deserializes_workspace_filters() {
        let filter: TerminalFilter = serde_json::from_value(serde_json::json!({
            "projectId": "project-1",
            "workspace": { "kind": "any" },
        }))
        .expect("decode");
        assert_eq!(filter.project_id.as_deref(), Some("project-1"));
        assert!(matches!(filter.workspace, WorkspaceFilter::Any));

        let filter: TerminalFilter = serde_json::from_value(serde_json::json!({
            "workspace": { "kind": "rootOnly" },
        }))
        .expect("decode");
        assert_eq!(filter.project_id, None);
        assert!(matches!(filter.workspace, WorkspaceFilter::RootOnly));

        let filter: TerminalFilter = serde_json::from_value(serde_json::json!({
            "workspace": { "kind": "workspace", "id": "workspace-1" },
        }))
        .expect("decode");
        assert!(
            matches!(filter.workspace, WorkspaceFilter::Workspace(ref id) if id == "workspace-1")
        );
    }

    #[test]
    fn defaults_to_any_workspace_and_serializes_events() {
        let filter = TerminalFilter::default();
        assert_eq!(filter.project_id, None);
        assert!(matches!(filter.workspace, WorkspaceFilter::Any));

        let data = TerminalEvent::Data {
            session_id: TerminalId("shell-1".to_owned()),
            instance_id: "pty-1".to_owned(),
            seq: 7,
            data: "hello".to_owned(),
        };
        assert_eq!(
            serde_json::to_value(&data).expect("encode"),
            serde_json::json!({
                "kind": "data",
                "sessionId": "shell-1",
                "instanceId": "pty-1",
                "seq": 7,
                "data": "hello",
            })
        );

        let exit = TerminalEvent::Exit {
            session_id: TerminalId("shell-1".to_owned()),
            instance_id: "pty-1".to_owned(),
            seq: 8,
            exit_code: 3,
        };
        assert_eq!(
            serde_json::to_value(&exit).expect("encode"),
            serde_json::json!({
                "kind": "exit",
                "sessionId": "shell-1",
                "instanceId": "pty-1",
                "seq": 8,
                "exitCode": 3,
            })
        );
    }

    #[test]
    fn serializes_snapshots_and_running_terminals_in_camel_case() {
        let snapshot = TerminalSnapshot {
            buffer: "output".to_owned(),
            exit_code: Some(0),
            instance_id: Some("pty-1".to_owned()),
            last_seq: 7,
        };
        assert_eq!(
            serde_json::to_value(&snapshot).expect("encode"),
            serde_json::json!({
                "buffer": "output",
                "exitCode": 0,
                "instanceId": "pty-1",
                "lastSeq": 7,
            })
        );

        let pending = TerminalSnapshot {
            buffer: String::new(),
            exit_code: None,
            instance_id: None,
            last_seq: 0,
        };
        assert_eq!(
            serde_json::to_value(&pending).expect("encode"),
            serde_json::json!({
                "buffer": "",
                "exitCode": null,
                "instanceId": null,
                "lastSeq": 0,
            })
        );

        let running = RunningTerminalInfo {
            id: TerminalId("shell-1".to_owned()),
            title: "pwsh".to_owned(),
            workspace_id: None,
            processes: vec![ChildProcessInfo {
                pid: 42,
                name: "node".to_owned(),
            }],
        };
        assert_eq!(
            serde_json::to_value(&running).expect("encode"),
            serde_json::json!({
                "id": "shell-1",
                "title": "pwsh",
                "workspaceId": null,
                "processes": [{ "pid": 42, "name": "node" }],
            })
        );
    }

    #[test]
    fn displays_terminal_errors() {
        assert_eq!(
            TerminalError::NotFound {
                id: "shell-1".to_owned(),
            }
            .to_string(),
            "Терминал не найден"
        );
        assert_eq!(
            TerminalError::InvalidCwd {
                path: "C:/missing".to_owned(),
            }
            .to_string(),
            "Рабочая директория не существует: \"C:/missing\". Проверьте путь к репозиторию в настройках проекта."
        );
        assert_eq!(
            TerminalError::InvalidInput {
                message: "Размер терминала должен быть больше нуля".to_owned(),
            }
            .to_string(),
            "Размер терминала должен быть больше нуля"
        );
        assert_eq!(
            TerminalError::SpawnFailed {
                command: "cmd.exe".to_owned(),
                message: "not found".to_owned(),
            }
            .to_string(),
            "Не удалось запустить \"cmd.exe\": not found"
        );
        assert_eq!(
            TerminalError::Io {
                message: "read failed".to_owned(),
            }
            .to_string(),
            "read failed"
        );
    }
}
