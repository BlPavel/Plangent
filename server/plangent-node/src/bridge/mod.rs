//! Shared primitives of the Node-API modules: call results, typed errors,
//! progress delivery and cancellation.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use napi::bindgen_prelude::{Buffer, Unknown};
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi::{Result, Status};
use plangent_agent_instructions::AgentInstructionsError;
use plangent_agents::{AgentsError, AgentsResult};
use plangent_assistant::{AssistantError, AssistantResult};
use plangent_chat::{ChatError, ChatResult};
use plangent_commands::{CommandsError, CommandsResult};
use plangent_files::{ContentSearchEvent, FilesError, FilesResult, ReadBytesOutcome};
use plangent_git::{GitContext, GitError, IndexStages};
use plangent_integrations::{IntegrationError, IntegrationsResult};
use plangent_projects::{ProjectError, ProjectsResult};
use plangent_settings::SettingsError;
use plangent_settings::SettingsResult;
use plangent_terminals::{TerminalError, TerminalResult};
use plangent_utils::paths::{PathError, PathResult};
use plangent_workflows::{WorkflowError, WorkflowResult};

/// Progress receiver with plain `(chunk: string)` JavaScript callback.
///
/// The error placeholder of a callee-handled threadsafe function is disabled,
/// so the adapter's `onOutput` receives the redacted chunk as its only
/// argument.
pub type ProgressFunction = ThreadsafeFunction<String, Unknown<'static>, String, Status, false>;

/// A Git failure that crossed the Node boundary.
///
/// `code` is the code existing server callers already handle; `details` is a
/// JSON object with the remaining typed fields of the Rust error.
#[napi(object)]
pub struct NativeError {
    pub code: String,
    pub message: String,
    pub output: Option<String>,
    pub status: u32,
    pub details: Option<String>,
}

impl From<GitError> for NativeError {
    fn from(error: GitError) -> Self {
        let message = error.to_string();
        let (code, status, output, details) = match &error {
            GitError::GitUnavailable { .. } => ("git_unavailable", 500, None, None),
            GitError::NotRepository => ("not_repository", 400, None, None),
            GitError::InvalidInput { .. } => ("invalid_input", 400, None, None),
            GitError::StaleHead { expected, actual } => (
                "stale_head",
                409,
                None,
                detail(serde_json::json!({ "expected": expected, "actual": actual })),
            ),
            GitError::StaleBranch { expected, actual } => (
                "stale_branch",
                409,
                None,
                detail(serde_json::json!({ "expected": expected, "actual": actual })),
            ),
            GitError::StaleSnapshot { expected, actual } => (
                "stale_snapshot",
                409,
                None,
                detail(serde_json::json!({ "expected": expected, "actual": actual })),
            ),
            GitError::CommitsPublished => ("commits_published", 409, None, None),
            GitError::BaseNotAncestor { base, head } => (
                "base_not_ancestor",
                409,
                None,
                detail(serde_json::json!({ "base": base, "head": head })),
            ),
            GitError::OperationInProgress { operation } => (
                "operation_in_progress",
                409,
                None,
                detail(serde_json::json!({ "operation": operation })),
            ),
            GitError::NoOperationInProgress => ("no_operation", 409, None, None),
            GitError::BranchInUse { branch, path } => (
                "branch_in_use",
                409,
                None,
                detail(serde_json::json!({ "branch": branch, "path": path })),
            ),
            GitError::DirtyWorktree { files } => (
                "dirty_worktree",
                409,
                None,
                detail(serde_json::json!({ "files": files })),
            ),
            GitError::ForbiddenMessage { violations } => (
                "forbidden_message",
                409,
                None,
                detail(serde_json::json!({ "violations": violations })),
            ),
            GitError::Conflict { output } => ("conflict", 409, Some(output.clone()), None),
            GitError::HookRejected { output } => ("hook_rejected", 409, Some(output.clone()), None),
            GitError::Authentication { output } => {
                ("authentication", 409, Some(output.clone()), None)
            }
            GitError::Diverged { output } => ("diverged", 409, Some(output.clone()), None),
            GitError::RebaseFailed { output } => ("rebase_failed", 409, Some(output.clone()), None),
            GitError::Timeout { output } => ("timeout", 409, Some(output.clone()), None),
            GitError::Cancelled { output } => ("cancelled", 409, Some(output.clone()), None),
            GitError::Failed { code, output } => (
                "git_failed",
                409,
                Some(output.clone()),
                detail(serde_json::json!({ "exitCode": code })),
            ),
            GitError::Io { .. } => ("git_io", 500, None, None),
        };
        Self {
            code: code.to_owned(),
            message,
            output,
            status,
            details,
        }
    }
}

/// A terminals failure that crossed the Node boundary.
///
/// The codes match the HTTP statuses of the existing server routes:
/// `not_found` → 404, `invalid_cwd` / `invalid_input` / `spawn_failed` → 400,
/// `terminal_io` → 500.
impl From<TerminalError> for NativeError {
    fn from(error: TerminalError) -> Self {
        let message = error.to_string();
        let (code, status) = match &error {
            TerminalError::NotFound { .. } => ("not_found", 404),
            TerminalError::InvalidCwd { .. } => ("invalid_cwd", 400),
            TerminalError::InvalidInput { .. } => ("invalid_input", 400),
            TerminalError::SpawnFailed { .. } => ("spawn_failed", 400),
            TerminalError::Io { .. } => ("terminal_io", 500),
        };
        Self {
            code: code.to_owned(),
            message,
            output: None,
            status,
            details: None,
        }
    }
}

/// An integrations failure that crossed the Node boundary.
///
/// `code` and `status` match the existing server error contract; a nested
/// `Http` error keeps the code and status of its source and adds the remote
/// response context to `details`.
impl From<IntegrationError> for NativeError {
    fn from(error: IntegrationError) -> Self {
        let (code, status, details) = match &error {
            IntegrationError::Http {
                source,
                url,
                remote_status,
                headers,
            } => (
                source.code(),
                u32::from(source.status()),
                detail(serde_json::json!({
                    "http": true,
                    "url": url,
                    "remote_status": remote_status,
                    "headers": headers,
                })),
            ),
            other => (other.code(), u32::from(other.status()), None),
        };
        Self {
            code: code.to_owned(),
            message: error.to_string(),
            output: None,
            status,
            details,
        }
    }
}

/// A settings failure that crossed the Node boundary.
///
/// The wire code and HTTP status are the stable ones of `SettingsError`:
/// `validation` / `agent_not_configured` → 400, `not_found` → 404,
/// `vault_unavailable` → 503 and `internal` → 500.
impl From<SettingsError> for NativeError {
    fn from(error: SettingsError) -> Self {
        let code = error.code();
        let status = u32::from(error.status());
        let message = error.to_string();
        Self {
            code: code.to_owned(),
            message,
            output: None,
            status,
            details: None,
        }
    }
}

/// An agents failure that crossed the Node boundary.
///
/// `code` and `status` follow [`AgentsError::code`] and
/// [`AgentsError::status`]. A missing CLI keeps its `command` and optional
/// npm `install` specification in `details` so the adapter can restore
/// `AgentCliMissingError` with the installation offer.
impl From<AgentsError> for NativeError {
    fn from(error: AgentsError) -> Self {
        let code = error.code();
        let status = u32::from(error.status());
        let message = error.to_string();
        let details = match &error {
            AgentsError::CliMissing {
                command, install, ..
            } => detail(serde_json::json!({
                "command": command,
                "install": install,
            })),
            _ => None,
        };
        Self {
            code: code.to_owned(),
            message,
            output: None,
            status,
            details,
        }
    }
}

/// An agent-instructions failure that crossed the Node boundary.
impl From<AgentInstructionsError> for NativeError {
    fn from(error: AgentInstructionsError) -> Self {
        let message = error.to_string();
        let (code, status) = match &error {
            AgentInstructionsError::Validation { .. } => ("validation", 400),
            AgentInstructionsError::Conflict { .. } => ("conflict", 409),
            AgentInstructionsError::Io { .. } => ("io", 500),
            AgentInstructionsError::Git { .. } => ("git", 500),
        };
        Self {
            code: code.to_owned(),
            message,
            output: None,
            status,
            details: None,
        }
    }
}

/// A commands failure that crossed the Node boundary.
///
/// The wire code and HTTP status follow [`CommandsError::code`]:
/// `validation` → 400, `not_found` → 404 and `io` → 500.
impl From<CommandsError> for NativeError {
    fn from(error: CommandsError) -> Self {
        let code = error.code();
        let status = match code {
            "validation" => 400,
            "not_found" => 404,
            _ => 500,
        };
        Self {
            code: code.to_owned(),
            message: error.to_string(),
            output: None,
            status,
            details: None,
        }
    }
}

/// A projects failure that crossed the Node boundary.
///
/// The original integration code keeps an `integration_` prefix so the
/// adapter can restore `IntegrationError` with the unfixed code from
/// `details`; Git failures keep their code and `output`.
impl From<ProjectError> for NativeError {
    fn from(error: ProjectError) -> Self {
        if let ProjectError::Integration {
            code,
            message,
            status,
        } = &error
        {
            return Self {
                code: format!("integration_{code}"),
                message: message.clone(),
                output: None,
                status: u32::from(*status),
                details: detail(serde_json::json!({
                    "kind": "integration",
                    "code": code,
                    "status": status,
                })),
            };
        }
        let code = error.code();
        let status = u32::from(error.status());
        let output = error.output().map(str::to_owned);
        let message = error.to_string();
        let details = match &error {
            ProjectError::Git { .. } => detail(serde_json::json!({ "kind": "git" })),
            _ => None,
        };
        Self {
            code: code.to_owned(),
            message,
            output,
            status,
            details,
        }
    }
}

/// A files failure that crossed the Node boundary.
///
/// `code` and `status` match the existing server HTTP contract:
/// `invalid_path` / `invalid_input` / `not_a_file` → 400,
/// `permission_denied` → 403, `not_found` → 404, `too_large` → 413,
/// `cancelled` → 499, `files_io` → 500.
impl From<FilesError> for NativeError {
    fn from(error: FilesError) -> Self {
        let message = error.to_string();
        let (code, status) = match &error {
            FilesError::InvalidPath { .. } => ("invalid_path", 400),
            FilesError::InvalidInput { .. } => ("invalid_input", 400),
            FilesError::NotAFile => ("not_a_file", 400),
            FilesError::PermissionDenied { .. } => ("permission_denied", 403),
            FilesError::NotFound { .. } => ("not_found", 404),
            FilesError::TooLarge { .. } => ("too_large", 413),
            FilesError::Cancelled => ("cancelled", 499),
            FilesError::Io { .. } => ("files_io", 500),
        };
        Self {
            code: code.to_owned(),
            message,
            output: None,
            status,
            details: None,
        }
    }
}

/// A path validation failure that crossed the Node boundary.
impl From<PathError> for NativeError {
    fn from(error: PathError) -> Self {
        let message = error.to_string();
        let (code, status) = match &error {
            PathError::InvalidPath { .. } => ("invalid_path", 400),
            PathError::NotFound { .. } => ("not_found", 404),
            PathError::PermissionDenied { .. } => ("permission_denied", 403),
            PathError::Io { .. } => ("files_io", 500),
        };
        Self {
            code: code.to_owned(),
            message,
            output: None,
            status,
            details: None,
        }
    }
}

fn detail(value: serde_json::Value) -> Option<String> {
    serde_json::to_string(&value).ok()
}

/// Result of one native call.
///
/// Errors are returned as values, not thrown, so the adapter can restore the
/// output, code and status of the existing server errors. Binary payloads cross
/// the boundary as `Buffer`, everything else as JSON.
#[napi(object)]
pub struct NativeCallResult {
    pub ok: bool,
    pub error: Option<NativeError>,
    pub json: Option<String>,
    pub bytes: Option<Buffer>,
}

impl NativeCallResult {
    pub fn json<T: serde::Serialize>(value: &T) -> Self {
        match serde_json::to_string(value) {
            Ok(json) => Self {
                ok: true,
                error: None,
                json: Some(json),
                bytes: None,
            },
            Err(error) => Self::failure(
                "git_io",
                format!("Could not serialize the Git result: {error}"),
                500,
            ),
        }
    }

    pub fn value(value: serde_json::Value) -> Self {
        Self::json(&value)
    }

    pub fn bytes(value: Vec<u8>) -> Self {
        Self {
            ok: true,
            error: None,
            json: None,
            bytes: Some(value.into()),
        }
    }

    pub fn error(error: GitError) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
            json: None,
            bytes: None,
        }
    }

    /// Encodes a terminals result as a successful JSON payload or a typed
    /// error.
    pub fn terminal<T: serde::Serialize>(result: TerminalResult<T>) -> Self {
        match result {
            Ok(value) => Self::terminal_json(&value),
            Err(error) => Self::terminal_error(error),
        }
    }

    /// Encodes an infallible terminals value as a successful JSON payload.
    pub fn terminal_json<T: serde::Serialize>(value: &T) -> Self {
        match serde_json::to_string(value) {
            Ok(json) => Self {
                ok: true,
                error: None,
                json: Some(json),
                bytes: None,
            },
            Err(error) => Self::failure(
                "terminal_io",
                format!("Could not serialize the terminals result: {error}"),
                500,
            ),
        }
    }

    pub fn terminal_error(error: TerminalError) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
            json: None,
            bytes: None,
        }
    }

    /// Encodes an integrations result as a successful JSON payload or a typed
    /// error.
    pub fn integration<T: serde::Serialize>(result: IntegrationsResult<T>) -> Self {
        match result {
            Ok(value) => Self::integration_json(&value),
            Err(error) => Self::integration_error(error),
        }
    }

    /// Encodes an infallible integrations value as a successful JSON payload.
    pub fn integration_json<T: serde::Serialize>(value: &T) -> Self {
        match serde_json::to_string(value) {
            Ok(json) => Self {
                ok: true,
                error: None,
                json: Some(json),
                bytes: None,
            },
            Err(error) => Self::failure(
                "internal",
                format!("Could not serialize the integrations result: {error}"),
                500,
            ),
        }
    }

    pub fn integration_error(error: IntegrationError) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
            json: None,
            bytes: None,
        }
    }

    /// Encodes a settings result as a successful JSON payload or a typed error.
    pub fn settings<T: serde::Serialize>(result: SettingsResult<T>) -> Self {
        match result {
            Ok(value) => Self::settings_json(&value),
            Err(error) => Self::settings_error(error),
        }
    }

    /// Encodes an infallible settings value as a successful JSON payload.
    pub fn settings_json<T: serde::Serialize>(value: &T) -> Self {
        match serde_json::to_string(value) {
            Ok(json) => Self {
                ok: true,
                error: None,
                json: Some(json),
                bytes: None,
            },
            Err(error) => Self::failure(
                "internal",
                format!("Could not serialize the settings result: {error}"),
                500,
            ),
        }
    }

    pub fn settings_error(error: SettingsError) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
            json: None,
            bytes: None,
        }
    }

    /// Encodes a workflows result as a successful JSON payload or a typed error.
    pub fn workflows<T: serde::Serialize>(result: WorkflowResult<T>) -> Self {
        match result {
            Ok(value) => match serde_json::to_string(&value) {
                Ok(json) => Self {
                    ok: true,
                    error: None,
                    json: Some(json),
                    bytes: None,
                },
                Err(error) => Self::failure(
                    "internal",
                    format!("Could not serialize the workflows result: {error}"),
                    500,
                ),
            },
            Err(error) => Self {
                ok: false,
                error: Some(error.into()),
                json: None,
                bytes: None,
            },
        }
    }
    /// Encodes an agents result as a successful JSON payload or a typed error.
    pub fn agents<T: serde::Serialize>(result: AgentsResult<T>) -> Self {
        match result {
            Ok(value) => Self::agents_json(&value),
            Err(error) => Self::agents_error(error),
        }
    }

    /// Encodes an infallible agents value as a successful JSON payload.
    pub fn agents_json<T: serde::Serialize>(value: &T) -> Self {
        match serde_json::to_string(value) {
            Ok(json) => Self {
                ok: true,
                error: None,
                json: Some(json),
                bytes: None,
            },
            Err(error) => Self::failure(
                "internal",
                format!("Could not serialize the agents result: {error}"),
                500,
            ),
        }
    }

    pub fn agents_error(error: AgentsError) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
            json: None,
            bytes: None,
        }
    }

    /// Encodes a commands result as a successful JSON payload or a typed error.
    pub fn commands<T: serde::Serialize>(result: CommandsResult<T>) -> Self {
        match result {
            Ok(value) => Self::commands_json(&value),
            Err(error) => Self::commands_error(error),
        }
    }

    /// Encodes an infallible commands value as a successful JSON payload.
    pub fn commands_json<T: serde::Serialize>(value: &T) -> Self {
        match serde_json::to_string(value) {
            Ok(json) => Self {
                ok: true,
                error: None,
                json: Some(json),
                bytes: None,
            },
            Err(error) => Self::failure(
                "io",
                format!("Could not serialize the commands result: {error}"),
                500,
            ),
        }
    }

    pub fn commands_error(error: CommandsError) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
            json: None,
            bytes: None,
        }
    }

    /// Encodes an assistant result as a successful JSON payload or a typed error.
    pub fn assistant<T: serde::Serialize>(result: AssistantResult<T>) -> Self {
        match result {
            Ok(value) => match serde_json::to_string(&value) {
                Ok(json) => Self {
                    ok: true,
                    error: None,
                    json: Some(json),
                    bytes: None,
                },
                Err(error) => Self::failure(
                    "internal",
                    format!("Could not serialize the assistant result: {error}"),
                    500,
                ),
            },
            Err(error) => Self {
                ok: false,
                error: Some(error.into()),
                json: None,
                bytes: None,
            },
        }
    }

    /// Encodes a chat result as a successful JSON payload or a typed error.
    pub fn chat<T: serde::Serialize>(result: ChatResult<T>) -> Self {
        match result {
            Ok(value) => match serde_json::to_string(&value) {
                Ok(json) => Self {
                    ok: true,
                    error: None,
                    json: Some(json),
                    bytes: None,
                },
                Err(error) => Self::failure(
                    "internal",
                    format!("Could not serialize the chat result: {error}"),
                    500,
                ),
            },
            Err(error) => Self {
                ok: false,
                error: Some(error.into()),
                json: None,
                bytes: None,
            },
        }
    }

    /// Encodes a projects result as a successful JSON payload or a typed error.
    pub fn projects<T: serde::Serialize>(result: ProjectsResult<T>) -> Self {
        match result {
            Ok(value) => Self::projects_json(&value),
            Err(error) => Self::projects_error(error),
        }
    }

    /// Encodes an infallible projects value as a successful JSON payload.
    pub fn projects_json<T: serde::Serialize>(value: &T) -> Self {
        match serde_json::to_string(value) {
            Ok(json) => Self {
                ok: true,
                error: None,
                json: Some(json),
                bytes: None,
            },
            Err(error) => Self::failure(
                "internal",
                format!("Could not serialize the projects result: {error}"),
                500,
            ),
        }
    }

    pub fn projects_error(error: ProjectError) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
            json: None,
            bytes: None,
        }
    }

    /// Encodes a files result as a successful JSON payload or a typed error.
    pub fn files<T: serde::Serialize>(result: FilesResult<T>) -> Self {
        match result {
            Ok(value) => Self::files_json(&value),
            Err(error) => Self::files_error(error),
        }
    }

    /// Encodes an infallible files value as a successful JSON payload.
    pub fn files_json<T: serde::Serialize>(value: &T) -> Self {
        match serde_json::to_string(value) {
            Ok(json) => Self {
                ok: true,
                error: None,
                json: Some(json),
                bytes: None,
            },
            Err(error) => Self::failure(
                "files_io",
                format!("Could not serialize the files result: {error}"),
                500,
            ),
        }
    }

    /// Encodes a path validation result as JSON or a typed error.
    pub fn files_path<T: serde::Serialize>(result: PathResult<T>) -> Self {
        match result {
            Ok(value) => Self::files_json(&value),
            Err(error) => Self {
                ok: false,
                error: Some(error.into()),
                json: None,
                bytes: None,
            },
        }
    }

    pub fn files_error(error: FilesError) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
            json: None,
            bytes: None,
        }
    }

    /// Encodes a bounded read outcome: bytes cross as `Buffer` next to
    /// `{ path, size }`, a size overflow as `{ tooLarge: true, path, size }`.
    pub fn files_read_bytes(result: FilesResult<ReadBytesOutcome>) -> Self {
        match result {
            Ok(ReadBytesOutcome::Bytes { path, size, bytes }) => {
                let json = serde_json::to_string(&ReadBytesJson { path: &path, size });
                match json {
                    Ok(json) => Self {
                        ok: true,
                        error: None,
                        json: Some(json),
                        bytes: Some(bytes.into()),
                    },
                    Err(error) => Self::failure(
                        "files_io",
                        format!("Could not serialize the files result: {error}"),
                        500,
                    ),
                }
            }
            Ok(ReadBytesOutcome::TooLarge { path, size }) => {
                let json = serde_json::to_string(&TooLargeJson {
                    too_large: true,
                    path: &path,
                    size,
                });
                match json {
                    Ok(json) => Self {
                        ok: true,
                        error: None,
                        json: Some(json),
                        bytes: None,
                    },
                    Err(error) => Self::failure(
                        "files_io",
                        format!("Could not serialize the files result: {error}"),
                        500,
                    ),
                }
            }
            Err(error) => Self::files_error(error),
        }
    }

    pub fn failure(code: &str, message: impl Into<String>, status: u32) -> Self {
        Self {
            ok: false,
            error: Some(NativeError {
                code: code.to_owned(),
                message: message.into(),
                output: None,
                status,
                details: None,
            }),
            json: None,
            bytes: None,
        }
    }
}

/// An assistant failure that crossed the Node boundary.
impl From<AssistantError> for NativeError {
    fn from(error: AssistantError) -> Self {
        Self {
            code: error.code().to_owned(),
            message: error.to_string(),
            output: None,
            status: u32::from(error.status()),
            details: None,
        }
    }
}

/// A chat failure that crossed the Node boundary.
impl From<ChatError> for NativeError {
    fn from(error: ChatError) -> Self {
        Self {
            code: error.code().to_owned(),
            message: error.to_string(),
            output: None,
            status: u32::from(error.status()),
            details: None,
        }
    }
}

/// A workflows failure that crossed the Node boundary.
impl From<WorkflowError> for NativeError {
    fn from(error: WorkflowError) -> Self {
        let code = error.code().to_owned();
        let status = u32::from(error.status());
        let output = error.output().map(str::to_owned);
        let details = error.details().map(str::to_owned);
        let message = error.to_string();
        Self {
            code,
            message,
            output,
            status,
            details,
        }
    }
}

/// One item of a search stream: a match, a single failure or the completion.
#[napi(object)]
pub struct NativeSearchItem {
    pub done: bool,
    pub matched: Option<String>,
    pub error: Option<NativeError>,
}

impl NativeSearchItem {
    pub fn done() -> Self {
        Self {
            done: true,
            matched: None,
            error: None,
        }
    }

    pub fn matched(value: &plangent_git::SearchMatch) -> Self {
        match serde_json::to_string(value) {
            Ok(matched) => Self {
                done: false,
                matched: Some(matched),
                error: None,
            },
            Err(error) => Self::failed(GitError::Io {
                message: format!("Could not serialize a search match: {error}"),
            }),
        }
    }

    pub fn failed(error: GitError) -> Self {
        Self {
            done: true,
            matched: None,
            error: Some(error.into()),
        }
    }
}

/// One item of a files content search stream: an event, a failure or the end.
#[napi(object)]
pub struct NativeFilesSearchItem {
    pub done: bool,
    pub event: Option<String>,
    pub error: Option<NativeError>,
}

impl NativeFilesSearchItem {
    pub fn done() -> Self {
        Self {
            done: true,
            event: None,
            error: None,
        }
    }

    pub fn from_event(event: &ContentSearchEvent) -> Self {
        let done = matches!(event, ContentSearchEvent::Done { .. });
        match serde_json::to_string(event) {
            Ok(json) => Self {
                done,
                event: Some(json),
                error: None,
            },
            Err(error) => Self::failed(FilesError::Io {
                message: format!("Could not serialize a search event: {error}"),
            }),
        }
    }

    pub fn failed(error: FilesError) -> Self {
        Self {
            done: true,
            event: None,
            error: Some(error.into()),
        }
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ReadBytesJson<'a> {
    path: &'a str,
    size: u64,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TooLargeJson<'a> {
    too_large: bool,
    path: &'a str,
    size: u64,
}

#[napi(object)]
pub struct NativeIndexStage {
    pub content: Buffer,
    pub mode: u32,
}

#[napi(object)]
pub struct NativeIndexStages {
    pub ancestor: Option<NativeIndexStage>,
    pub ours: Option<NativeIndexStage>,
    pub theirs: Option<NativeIndexStage>,
}

impl From<IndexStages> for NativeIndexStages {
    fn from(stages: IndexStages) -> Self {
        fn stage(stage: Option<plangent_git::IndexStage>) -> Option<NativeIndexStage> {
            stage.map(|stage| NativeIndexStage {
                content: stage.content.into(),
                mode: stage.mode,
            })
        }
        Self {
            ancestor: stage(stages.ancestor),
            ours: stage(stages.ours),
            theirs: stage(stages.theirs),
        }
    }
}

#[napi(object)]
pub struct NativeStagesResult {
    pub ok: bool,
    pub error: Option<NativeError>,
    pub stages: Option<NativeIndexStages>,
}

/// Operation contexts of one `Git` instance.
///
/// `begin` creates the context with its timeout and progress receiver; the
/// adapter converts an `AbortSignal` to `cancel` and always calls `finish`, so
/// the context and its JavaScript callback reference are released on every
/// outcome.
#[derive(Default)]
pub struct OperationRegistry {
    contexts: Mutex<HashMap<String, GitContext>>,
    next: AtomicU64,
}

impl OperationRegistry {
    pub fn begin(&self, progress: Option<ProgressFunction>, timeout_ms: Option<u32>) -> String {
        let mut context = GitContext::new();
        if let Some(progress) = progress {
            context = context.with_progress(move |chunk: &str| {
                // Blocking delivery keeps the chunk order and guarantees that
                // accepted progress reaches Node.js before the call resolves.
                let _ = progress.call(chunk.to_owned(), ThreadsafeFunctionCallMode::Blocking);
            });
        }
        if let Some(timeout) = timeout_ms {
            context = context.with_timeout(Duration::from_millis(u64::from(timeout)));
        }
        let id = self.next_id("op");
        self.contexts
            .lock()
            .expect("operation registry")
            .insert(id.clone(), context);
        id
    }

    pub fn context(&self, id: &str) -> Result<GitContext> {
        self.contexts
            .lock()
            .expect("operation registry")
            .get(id)
            .cloned()
            .ok_or_else(|| napi::Error::from_reason("Unknown Git operation"))
    }

    pub fn cancel(&self, id: &str) {
        if let Some(context) = self.contexts.lock().expect("operation registry").get(id) {
            context.cancel();
        }
    }

    pub fn finish(&self, id: &str) {
        self.contexts.lock().expect("operation registry").remove(id);
    }

    pub fn next_id(&self, prefix: &str) -> String {
        format!("{prefix}-{}", self.next.fetch_add(1, Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_every_terminal_error_to_its_code_and_status() {
        let cases = [
            (
                TerminalError::NotFound {
                    id: "shell-1".to_owned(),
                },
                "not_found",
                404,
            ),
            (
                TerminalError::InvalidCwd {
                    path: "C:/missing".to_owned(),
                },
                "invalid_cwd",
                400,
            ),
            (
                TerminalError::InvalidInput {
                    message: "Размер терминала должен быть больше нуля".to_owned(),
                },
                "invalid_input",
                400,
            ),
            (
                TerminalError::SpawnFailed {
                    command: "cmd.exe".to_owned(),
                    message: "not found".to_owned(),
                },
                "spawn_failed",
                400,
            ),
            (
                TerminalError::Io {
                    message: "read failed".to_owned(),
                },
                "terminal_io",
                500,
            ),
        ];

        for (error, code, status) in cases {
            let message = error.to_string();
            let mapped: NativeError = error.into();
            assert_eq!(mapped.code, code);
            assert_eq!(mapped.status, status);
            assert_eq!(mapped.message, message);
            assert_eq!(mapped.output, None);
            assert_eq!(mapped.details, None);
        }
    }

    #[test]
    fn encodes_terminal_results_as_json_values_or_typed_errors() {
        let ok = NativeCallResult::terminal(Ok(serde_json::json!({ "id": "shell-1" })));
        assert!(ok.ok);
        assert_eq!(ok.json.as_deref(), Some("{\"id\":\"shell-1\"}"));
        assert!(ok.error.is_none());

        let failed = NativeCallResult::terminal_error(TerminalError::NotFound {
            id: "shell-1".to_owned(),
        });
        assert!(!failed.ok);
        assert!(failed.json.is_none());
        let error = failed.error.expect("the typed error");
        assert_eq!(error.code, "not_found");
        assert_eq!(error.status, 404);
    }

    fn message_of(error: &IntegrationError) -> String {
        error.to_string()
    }

    #[test]
    fn maps_every_integration_error_to_its_code_and_status() {
        let cases: Vec<(IntegrationError, &str, u32)> = vec![
            (
                IntegrationError::Validation {
                    message: "bad".into(),
                },
                "validation",
                400,
            ),
            (
                IntegrationError::NotFound {
                    message: "gone".into(),
                },
                "not_found",
                404,
            ),
            (
                IntegrationError::InUse {
                    message: "used".into(),
                },
                "in_use",
                409,
            ),
            (
                IntegrationError::NeedsUpdate {
                    message: "update".into(),
                },
                "needs_update",
                409,
            ),
            (
                IntegrationError::ConfigurationChanged {
                    message: "changed".into(),
                },
                "configuration_changed",
                409,
            ),
            (
                IntegrationError::InvalidCredentials {
                    message: "wrong".into(),
                },
                "invalid_credentials",
                401,
            ),
            (
                IntegrationError::Forbidden {
                    message: "denied".into(),
                },
                "forbidden",
                403,
            ),
            (
                IntegrationError::UnsupportedAuth {
                    message: "unsupported".into(),
                },
                "unsupported_auth",
                422,
            ),
            (
                IntegrationError::Network {
                    message: "offline".into(),
                },
                "network",
                502,
            ),
            (
                IntegrationError::RemoteError {
                    message: "remote".into(),
                },
                "remote_error",
                502,
            ),
            (IntegrationError::Cancelled, "cancelled", 499),
            (IntegrationError::VaultUnavailable, "vault_unavailable", 503),
            (
                IntegrationError::Internal {
                    message: "boom".into(),
                },
                "internal",
                500,
            ),
        ];

        for (error, code, status) in cases {
            let message = message_of(&error);
            let mapped: NativeError = error.into();
            assert_eq!(mapped.code, code);
            assert_eq!(mapped.status, status);
            assert_eq!(mapped.message, message);
            assert_eq!(mapped.output, None);
            assert_eq!(mapped.details, None);
        }
    }

    #[test]
    fn nested_http_integration_error_keeps_source_code_and_adds_details() {
        let error = IntegrationError::Http {
            source: Box::new(IntegrationError::Forbidden {
                message: "Нет прав доступа".into(),
            }),
            url: "http://service/api".into(),
            remote_status: Some(403),
            headers: Some(vec![("X-Session".into(), "expired".into())]),
        };
        let mapped: NativeError = error.into();
        assert_eq!(mapped.code, "forbidden");
        assert_eq!(mapped.status, 403);
        assert_eq!(mapped.message, "Нет прав доступа");
        let details: serde_json::Value =
            serde_json::from_str(mapped.details.as_deref().expect("details")).expect("JSON");
        assert_eq!(details["http"], serde_json::json!(true));
        assert_eq!(details["url"], serde_json::json!("http://service/api"));
        assert_eq!(details["remote_status"], serde_json::json!(403));
        assert_eq!(
            details["headers"],
            serde_json::json!([["X-Session", "expired"]])
        );
    }

    #[test]
    fn nested_http_integration_error_may_omit_remote_response() {
        let error = IntegrationError::Http {
            source: Box::new(IntegrationError::Network {
                message: "Нет связи с сервисом".into(),
            }),
            url: "http://service/login".into(),
            remote_status: None,
            headers: None,
        };
        let mapped: NativeError = error.into();
        assert_eq!(mapped.code, "network");
        assert_eq!(mapped.status, 502);
        let details: serde_json::Value =
            serde_json::from_str(mapped.details.as_deref().expect("details")).expect("JSON");
        assert_eq!(details["remote_status"], serde_json::Value::Null);
        assert_eq!(details["headers"], serde_json::Value::Null);
    }

    #[test]
    fn encodes_integration_results_as_json_values_or_typed_errors() {
        let ok = NativeCallResult::integration(Ok(serde_json::json!({ "id": "connection-1" })));
        assert!(ok.ok);
        assert_eq!(ok.json.as_deref(), Some("{\"id\":\"connection-1\"}"));
        assert!(ok.error.is_none());

        let failed = NativeCallResult::integration_error(IntegrationError::NotFound {
            message: "gone".into(),
        });
        assert!(!failed.ok);
        assert!(failed.json.is_none());
        let error = failed.error.expect("the typed error");
        assert_eq!(error.code, "not_found");
        assert_eq!(error.status, 404);
    }

    #[test]
    fn maps_every_files_error_to_its_code_and_status() {
        let cases = [
            (
                FilesError::InvalidPath {
                    message: "bad path".to_owned(),
                },
                "invalid_path",
                400,
            ),
            (
                FilesError::InvalidInput {
                    message: "bad input".to_owned(),
                },
                "invalid_input",
                400,
            ),
            (FilesError::NotAFile, "not_a_file", 400),
            (
                FilesError::PermissionDenied {
                    message: "denied".to_owned(),
                },
                "permission_denied",
                403,
            ),
            (
                FilesError::NotFound {
                    message: "gone".to_owned(),
                },
                "not_found",
                404,
            ),
            (FilesError::TooLarge { size: 2048 }, "too_large", 413),
            (FilesError::Cancelled, "cancelled", 499),
            (
                FilesError::Io {
                    message: "boom".to_owned(),
                },
                "files_io",
                500,
            ),
        ];

        for (error, code, status) in cases {
            let message = error.to_string();
            let mapped: NativeError = error.into();
            assert_eq!(mapped.code, code);
            assert_eq!(mapped.status, status);
            assert_eq!(mapped.message, message);
            assert_eq!(mapped.output, None);
            assert_eq!(mapped.details, None);
        }
    }

    #[test]
    fn maps_every_path_error_to_its_code_and_status() {
        let cases = [
            (
                PathError::InvalidPath {
                    message: "bad path".to_owned(),
                },
                "invalid_path",
                400,
            ),
            (
                PathError::NotFound {
                    message: "gone".to_owned(),
                },
                "not_found",
                404,
            ),
            (
                PathError::PermissionDenied {
                    message: "denied".to_owned(),
                },
                "permission_denied",
                403,
            ),
            (
                PathError::Io {
                    message: "boom".to_owned(),
                },
                "files_io",
                500,
            ),
        ];

        for (error, code, status) in cases {
            let message = error.to_string();
            let mapped: NativeError = error.into();
            assert_eq!(mapped.code, code);
            assert_eq!(mapped.status, status);
            assert_eq!(mapped.message, message);
            assert_eq!(mapped.output, None);
            assert_eq!(mapped.details, None);
        }
    }

    #[test]
    fn encodes_files_results_as_json_values_or_typed_errors() {
        let ok = NativeCallResult::files(Ok(serde_json::json!({ "id": "entry" })));
        assert!(ok.ok);
        assert_eq!(ok.json.as_deref(), Some("{\"id\":\"entry\"}"));
        assert!(ok.error.is_none());

        let failed = NativeCallResult::files_error(FilesError::PermissionDenied {
            message: "denied".into(),
        });
        assert!(!failed.ok);
        assert!(failed.json.is_none());
        let error = failed.error.expect("the typed error");
        assert_eq!(error.code, "permission_denied");
        assert_eq!(error.status, 403);
    }

    #[test]
    fn encodes_read_bytes_outcomes() {
        let bytes = NativeCallResult::files_read_bytes(Ok(ReadBytesOutcome::Bytes {
            path: "src/a.ts".to_owned(),
            size: 3,
            bytes: vec![1, 2, 3],
        }));
        assert!(bytes.ok);
        assert_eq!(
            bytes.json.as_deref(),
            Some("{\"path\":\"src/a.ts\",\"size\":3}")
        );
        assert_eq!(
            bytes.bytes.map(|buffer| buffer.to_vec()),
            Some(vec![1, 2, 3])
        );
        assert!(bytes.error.is_none());

        let too_large = NativeCallResult::files_read_bytes(Ok(ReadBytesOutcome::TooLarge {
            path: "big.bin".to_owned(),
            size: 2048,
        }));
        assert!(too_large.ok);
        assert_eq!(
            too_large.json.as_deref(),
            Some("{\"tooLarge\":true,\"path\":\"big.bin\",\"size\":2048}")
        );
        assert!(too_large.bytes.is_none());
        assert!(too_large.error.is_none());

        let failed = NativeCallResult::files_read_bytes(Err(FilesError::TooLarge { size: 5 }));
        assert!(!failed.ok);
        assert!(failed.json.is_none());
        let error = failed.error.expect("the typed error");
        assert_eq!(error.code, "too_large");
        assert_eq!(error.status, 413);
    }

    #[test]
    fn encodes_files_search_items() {
        let matched = NativeFilesSearchItem::from_event(&ContentSearchEvent::Match {
            path: "a.ts".to_owned(),
            line: 2,
            text: "needle".to_owned(),
        });
        assert!(!matched.done);
        assert_eq!(
            matched.event.as_deref(),
            Some("{\"type\":\"match\",\"path\":\"a.ts\",\"line\":2,\"text\":\"needle\"}")
        );
        assert!(matched.error.is_none());

        let done_event = NativeFilesSearchItem::from_event(&ContentSearchEvent::Done {
            matches: 1,
            files: 1,
            truncated: false,
        });
        assert!(done_event.done);
        assert_eq!(
            done_event.event.as_deref(),
            Some("{\"type\":\"done\",\"matches\":1,\"files\":1,\"truncated\":false}")
        );
        assert!(done_event.error.is_none());

        let failed = NativeFilesSearchItem::failed(FilesError::Cancelled);
        assert!(failed.done);
        assert!(failed.event.is_none());
        let error = failed.error.expect("the typed error");
        assert_eq!(error.code, "cancelled");
        assert_eq!(error.status, 499);

        let end = NativeFilesSearchItem::done();
        assert!(end.done);
        assert!(end.event.is_none());
        assert!(end.error.is_none());
    }

    #[test]
    fn maps_every_settings_error_to_its_code_and_status() {
        let cases = [
            (
                SettingsError::Validation {
                    message: "bad".into(),
                },
                "validation",
                400,
            ),
            (
                SettingsError::NotFound {
                    message: "gone".into(),
                },
                "not_found",
                404,
            ),
            (
                SettingsError::AgentNotConfigured {
                    message: "none".into(),
                },
                "agent_not_configured",
                400,
            ),
            (
                SettingsError::Conflict {
                    message: "busy".into(),
                },
                "conflict",
                409,
            ),
            (
                SettingsError::VaultUnavailable {
                    message: "vault".into(),
                },
                "vault_unavailable",
                503,
            ),
            (
                SettingsError::Internal {
                    message: "boom".into(),
                },
                "internal",
                500,
            ),
        ];
        for (error, code, status) in cases {
            let message = error.to_string();
            let mapped: NativeError = error.into();
            assert_eq!(mapped.code, code);
            assert_eq!(mapped.status, status);
            assert_eq!(mapped.message, message);
            assert_eq!(mapped.output, None);
            assert_eq!(mapped.details, None);
        }
    }

    #[test]
    fn maps_every_agents_error_to_its_code_and_status() {
        let cases = [
            (AgentsError::validation("bad"), "validation", 400, "bad"),
            (AgentsError::not_found("gone"), "not_found", 404, "gone"),
            (AgentsError::conflict("busy"), "conflict", 409, "busy"),
            (
                AgentsError::Proxy {
                    message: "no route".into(),
                },
                "proxy",
                502,
                "no route",
            ),
            (
                AgentsError::Acp {
                    message: "transport failed".into(),
                },
                "acp",
                502,
                "transport failed",
            ),
            (AgentsError::Cancelled, "cancelled", 499, "cancelled"),
            (
                AgentsError::Internal {
                    message: "boom".into(),
                },
                "internal",
                500,
                "boom",
            ),
        ];
        for (error, code, status, message) in cases {
            let mapped: NativeError = error.into();
            assert_eq!(mapped.code, code);
            assert_eq!(mapped.status, status);
            assert_eq!(mapped.message, message);
            assert_eq!(mapped.output, None);
            assert_eq!(mapped.details, None);
        }
    }

    #[test]
    fn maps_missing_agent_cli_with_command_and_install_details() {
        let install = plangent_agents::AgentInstallSpec {
            package: "@openai/codex@latest".into(),
            command: "codex".into(),
            bin: "codex".into(),
        };
        let error = AgentsError::cli_missing("codex", Some(install));
        let expected_message = error.to_string();
        let mapped: NativeError = error.into();
        assert_eq!(mapped.code, "agent_cli_missing");
        assert_eq!(mapped.status, 400);
        assert_eq!(mapped.message, expected_message);
        let details: serde_json::Value =
            serde_json::from_str(mapped.details.as_deref().expect("details")).expect("JSON");
        assert_eq!(details["command"], serde_json::json!("codex"));
        assert_eq!(
            details["install"],
            serde_json::json!({
                "package": "@openai/codex@latest",
                "command": "codex",
                "bin": "codex",
            })
        );

        let manual: NativeError = AgentsError::cli_missing("custom", None).into();
        assert_eq!(manual.code, "agent_cli_missing");
        let details: serde_json::Value =
            serde_json::from_str(manual.details.as_deref().expect("details")).expect("JSON");
        assert_eq!(details["command"], serde_json::json!("custom"));
        assert_eq!(details["install"], serde_json::Value::Null);
    }

    #[test]
    fn maps_every_agent_instructions_error_to_its_code_and_status() {
        let cases = [
            (
                AgentInstructionsError::Validation {
                    message: "bad".into(),
                },
                "validation",
                400,
            ),
            (
                AgentInstructionsError::Conflict {
                    message: "changed".into(),
                },
                "conflict",
                409,
            ),
            (
                AgentInstructionsError::Io {
                    message: "disk".into(),
                },
                "io",
                500,
            ),
            (
                AgentInstructionsError::Git {
                    message: "git".into(),
                },
                "git",
                500,
            ),
        ];
        for (error, code, status) in cases {
            let message = error.to_string();
            let mapped: NativeError = error.into();
            assert_eq!(mapped.code, code);
            assert_eq!(mapped.status, status);
            assert_eq!(mapped.message, message);
            assert_eq!(mapped.output, None);
            assert_eq!(mapped.details, None);
        }
    }

    #[test]
    fn encodes_agents_results_as_json_values_or_typed_errors() {
        let ok = NativeCallResult::agents(Ok(serde_json::json!({ "id": "session-1" })));
        assert!(ok.ok);
        assert_eq!(ok.json.as_deref(), Some("{\"id\":\"session-1\"}"));
        assert!(ok.error.is_none());

        let failed = NativeCallResult::agents_error(AgentsError::conflict("busy"));
        assert!(!failed.ok);
        assert!(failed.json.is_none());
        let error = failed.error.expect("the typed error");
        assert_eq!(error.code, "conflict");
        assert_eq!(error.status, 409);
    }

    #[test]
    fn maps_project_errors_preserving_git_output_and_integration_origin() {
        let validation: NativeError = ProjectError::Validation {
            message: "bad".into(),
        }
        .into();
        assert_eq!(validation.code, "validation");
        assert_eq!(validation.status, 400);
        assert_eq!(validation.output, None);

        let existing: NativeError = ProjectError::ExistingClone {
            message: "exists".into(),
        }
        .into();
        assert_eq!(existing.code, "reuse_existing");
        assert_eq!(existing.status, 409);

        let cancelled: NativeError = ProjectError::Cancelled.into();
        assert_eq!(cancelled.code, "cancelled");
        assert_eq!(cancelled.status, 499);

        let git: NativeError = ProjectError::Git {
            code: "git_failed".into(),
            message: "clone failed".into(),
            output: Some("fatal: bad".into()),
            status: 409,
        }
        .into();
        assert_eq!(git.code, "git_failed");
        assert_eq!(git.status, 409);
        assert_eq!(git.message, "clone failed");
        assert_eq!(git.output.as_deref(), Some("fatal: bad"));

        let unavailable: NativeError = ProjectError::Git {
            code: "git_unavailable".into(),
            message: "Git is unavailable".into(),
            output: None,
            status: 500,
        }
        .into();
        assert_eq!(unavailable.status, 500);
        let details: serde_json::Value =
            serde_json::from_str(unavailable.details.as_deref().expect("details"))
                .expect("valid details JSON");
        assert_eq!(details["kind"], serde_json::json!("git"));

        let integration: NativeError = ProjectError::Integration {
            code: "not_found".into(),
            message: "Connection not found".into(),
            status: 404,
        }
        .into();
        assert_eq!(integration.code, "integration_not_found");
        assert_eq!(integration.status, 404);
        assert_eq!(integration.message, "Connection not found");
        let details: serde_json::Value =
            serde_json::from_str(integration.details.as_deref().expect("details"))
                .expect("valid details JSON");
        assert_eq!(details["kind"], serde_json::json!("integration"));
        assert_eq!(details["code"], serde_json::json!("not_found"));
        assert_eq!(details["status"], serde_json::json!(404));

        let internal: NativeError = ProjectError::internal("boom").into();
        assert_eq!(internal.code, "internal");
        assert_eq!(internal.status, 500);
    }

    #[test]
    fn maps_commands_errors_and_encodes_results() {
        let cases = [
            (
                CommandsError::Validation {
                    message: "bad".into(),
                },
                "validation",
                400,
            ),
            (
                CommandsError::NotFound {
                    message: "gone".into(),
                },
                "not_found",
                404,
            ),
            (
                CommandsError::Io {
                    message: "boom".into(),
                },
                "io",
                500,
            ),
        ];
        for (error, code, status) in cases {
            let message = error.to_string();
            let mapped: NativeError = error.into();
            assert_eq!(mapped.code, code);
            assert_eq!(mapped.status, status);
            assert_eq!(mapped.message, message);
        }

        let ok = NativeCallResult::commands(Ok(serde_json::json!({ "outcome": "allow" })));
        assert!(ok.ok);
        assert_eq!(ok.json.as_deref(), Some("{\"outcome\":\"allow\"}"));
        assert!(ok.error.is_none());

        let failed = NativeCallResult::commands_error(CommandsError::NotFound {
            message: "gone".into(),
        });
        assert!(!failed.ok);
        assert!(failed.json.is_none());
        let error = failed.error.expect("the typed error");
        assert_eq!(error.code, "not_found");
        assert_eq!(error.status, 404);
    }

    #[test]
    fn encodes_settings_and_projects_results_as_json_or_typed_errors() {
        let ok = NativeCallResult::settings(Ok(serde_json::json!({ "value": "x" })));
        assert!(ok.ok);
        assert_eq!(ok.json.as_deref(), Some("{\"value\":\"x\"}"));
        assert!(ok.error.is_none());

        let settings_error = NativeCallResult::settings_error(SettingsError::NotFound {
            message: "Unknown setting".into(),
        });
        assert!(!settings_error.ok);
        let error = settings_error.error.expect("settings error");
        assert_eq!(error.code, "not_found");
        assert_eq!(error.status, 404);

        let projects_ok = NativeCallResult::projects(Ok(serde_json::json!({ "id": "p" })));
        assert!(projects_ok.ok);
        assert_eq!(projects_ok.json.as_deref(), Some("{\"id\":\"p\"}"));

        let projects_error = NativeCallResult::projects_error(ProjectError::Validation {
            message: "bad".into(),
        });
        assert!(!projects_error.ok);
        let error = projects_error.error.expect("projects error");
        assert_eq!(error.code, "validation");
        assert_eq!(error.status, 400);
    }
}
