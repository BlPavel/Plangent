//! Shared primitives of the Node-API modules: call results, typed errors,
//! progress delivery and cancellation.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use napi::bindgen_prelude::{Buffer, Unknown};
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi::{Result, Status};
use plangent_git::{GitContext, GitError, IndexStages};
use plangent_integrations::{IntegrationError, IntegrationsResult};
use plangent_terminals::{TerminalError, TerminalResult};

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
}
