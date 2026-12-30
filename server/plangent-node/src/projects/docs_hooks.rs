//! Node.js docs-source hooks and clone-operation registry for `projects`.
//!
//! The `docs-sources` engine stays in Node.js for now. Its two synchronous
//! operations cross into Rust through [`NativeDocsHooks`]:
//!
//! - [`JsDocsHooksBridge`] forwards both calls to the JavaScript functions on
//!   the calling (Node.js) thread. It is used by the synchronous
//!   `createProject`, `updateProject` and `deleteProject` methods.
//! - [`PrevalidatedDocsHooks`] performs no JavaScript call at all. It carries
//!   the configuration already validated on the Node.js thread into the Tokio
//!   task of `createProjectFromFolder`.
//!
//! [`CloneOperations`] owns cancellation tokens and output callbacks of
//! asynchronous folder creation, mirroring `OperationRegistry` of Git.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use napi::bindgen_prelude::{Function, FunctionRef};
use napi::threadsafe_function::ThreadsafeFunctionCallMode;
use napi::Env;
use plangent_projects::models::{OutputCallback, ProjectError, ProjectsResult};
use plangent_projects::repositories::{CancellationToken, DocsSourceHooks};
use serde_json::Value;

use crate::bridge::ProgressFunction;
use crate::chat::SyncJsCallback;

/// Synchronous callbacks of the Node.js `docs-sources` engine.
///
/// `isSyncRunning(projectId)` and `validateConfig(configJson)` return plain
/// values or throw; they must only be called on the Node.js thread.
#[napi(object)]
pub struct NativeDocsHooks {
    pub is_sync_running: Function<'static, String, bool>,
    pub validate_config: Function<'static, String, String>,
}

fn function_error(error: napi::Error) -> ProjectError {
    let message = if error.reason.is_empty() {
        error.to_string()
    } else {
        error.reason
    };
    ProjectError::validation(message)
}

/// Forwards docs hooks to JavaScript on the Node.js thread.
///
/// The callbacks are held as `FunctionRef`s bound to the calling environment
/// and borrowed back only during a synchronous N-API call, so the bridge is
/// `Send + Sync` without ever touching JavaScript from another thread.
pub struct JsDocsHooksBridge {
    env: usize,
    is_sync_running: FunctionRef<String, bool>,
    validate_config: FunctionRef<String, String>,
}

impl JsDocsHooksBridge {
    /// Wraps the callbacks passed to a synchronous N-API method.
    pub fn new(hooks: NativeDocsHooks, env: Env) -> Result<Self, String> {
        Ok(Self {
            env: env.raw() as usize,
            is_sync_running: hooks
                .is_sync_running
                .create_ref()
                .map_err(|error| error.to_string())?,
            validate_config: hooks
                .validate_config
                .create_ref()
                .map_err(|error| error.to_string())?,
        })
    }

    fn env(&self) -> Env {
        Env::from_raw(self.env as napi::sys::napi_env)
    }
}

impl DocsSourceHooks for JsDocsHooksBridge {
    fn is_sync_running(&self, project_id: &str) -> ProjectsResult<bool> {
        let env = self.env();
        self.is_sync_running
            .borrow_back(&env)
            .map_err(function_error)?
            .call(project_id.to_owned())
            .map_err(function_error)
    }

    fn validate_config(&self, value: &Value) -> ProjectsResult<Value> {
        let json = serde_json::to_string(value).map_err(ProjectError::from)?;
        let env = self.env();
        let validated = self
            .validate_config
            .borrow_back(&env)
            .map_err(function_error)?
            .call(json)
            .map_err(function_error)?;
        serde_json::from_str(&validated)
            .map_err(|error| ProjectError::validation(error.to_string()))
    }
}

/// Validates a docs configuration synchronously on the Node.js thread.
///
/// Called before spawning the Tokio task of `createProjectFromFolder`; the
/// returned value is stored in the input and reused by
/// [`PrevalidatedDocsHooks`] inside the task.
pub fn prevalidate_docs_config(
    hooks: &NativeDocsHooks,
    input: &Value,
) -> ProjectsResult<Option<Value>> {
    if input.get("source_type").and_then(Value::as_str) != Some("docs") {
        return Ok(None);
    }
    let config = input.get("docs_config").cloned().unwrap_or(Value::Null);
    let json = serde_json::to_string(&config).map_err(ProjectError::from)?;
    let validated = hooks.validate_config.call(json).map_err(function_error)?;
    let validated: Value = serde_json::from_str(&validated)
        .map_err(|error| ProjectError::validation(error.to_string()))?;
    Ok(Some(validated))
}

/// Thread-safe docs hooks for asynchronous Tokio tasks.
///
/// Calls are queued to the Node.js thread through weak threadsafe callbacks,
/// so the bridge can be held by a `Send` future without touching JavaScript
/// from a worker thread directly.
pub struct ThreadsafeDocsHooks {
    is_sync_running: SyncJsCallback<bool>,
    validate_config: SyncJsCallback<String>,
}

impl ThreadsafeDocsHooks {
    /// Wraps callbacks passed to an asynchronous N-API method.
    pub fn new(hooks: NativeDocsHooks, env: Env) -> Result<Self, String> {
        Ok(Self {
            is_sync_running: SyncJsCallback::new(hooks.is_sync_running, env)?,
            validate_config: SyncJsCallback::new(hooks.validate_config, env)?,
        })
    }
}

impl DocsSourceHooks for ThreadsafeDocsHooks {
    fn is_sync_running(&self, project_id: &str) -> ProjectsResult<bool> {
        self.is_sync_running
            .call(project_id.to_owned())
            .map_err(ProjectError::validation)
    }

    fn validate_config(&self, value: &Value) -> ProjectsResult<Value> {
        let json = serde_json::to_string(value).map_err(ProjectError::from)?;
        let validated = self
            .validate_config
            .call(json)
            .map_err(ProjectError::validation)?;
        serde_json::from_str(&validated)
            .map_err(|error| ProjectError::validation(error.to_string()))
    }
}

/// A docs hooks implementation carrying an already validated configuration.
///
/// It never calls JavaScript, so it is safe to use from a Tokio worker thread.
pub struct PrevalidatedDocsHooks {
    validated: Option<Value>,
    sync_running: bool,
}

impl PrevalidatedDocsHooks {
    /// Wraps the configuration validated on the Node.js thread, if the source
    /// is a docs source.
    pub fn new(validated: Option<Value>) -> Self {
        Self {
            validated,
            sync_running: false,
        }
    }

    /// Carries the `isSyncRunning` snapshot captured on the Node.js thread.
    pub fn with_sync_running(mut self, sync_running: bool) -> Self {
        self.sync_running = sync_running;
        self
    }
}

impl DocsSourceHooks for PrevalidatedDocsHooks {
    fn is_sync_running(&self, _project_id: &str) -> ProjectsResult<bool> {
        Ok(self.sync_running)
    }

    fn validate_config(&self, value: &Value) -> ProjectsResult<Value> {
        Ok(self.validated.clone().unwrap_or_else(|| value.clone()))
    }
}

/// Converts a N-API progress callback into a `plangent-projects` output sink.
pub fn output_callback(progress: ProgressFunction) -> OutputCallback {
    Arc::new(move |chunk: &str| {
        // Blocking delivery keeps chunk order and hands every chunk to Node.js
        // before the operation settles.
        let _ = progress.call(chunk.to_owned(), ThreadsafeFunctionCallMode::Blocking);
    })
}

struct CloneOperation {
    token: CancellationToken,
    on_output: Option<ProgressFunction>,
}

/// Cancellation tokens and output callbacks of folder-creation operations.
#[derive(Default)]
pub struct CloneOperations {
    entries: Mutex<HashMap<String, CloneOperation>>,
    next: AtomicU64,
}

impl CloneOperations {
    /// Registers a fresh cancellation token and output callback.
    pub fn begin(&self, on_output: Option<ProgressFunction>) -> String {
        let id = format!("projects-{}", self.next.fetch_add(1, Ordering::Relaxed));
        self.lock().insert(
            id.clone(),
            CloneOperation {
                token: CancellationToken::new(),
                on_output,
            },
        );
        id
    }

    /// Requests cancellation; unknown identifiers are ignored.
    pub fn cancel(&self, id: &str) {
        if let Some(operation) = self.lock().get(id) {
            operation.token.cancel();
        }
    }

    /// Releases the token and callback; calling it twice is a no-op.
    pub fn finish(&self, id: &str) {
        self.lock().remove(id);
    }

    /// Takes the callback and clones the token for the asynchronous task.
    pub fn start(&self, id: &str) -> Option<(CancellationToken, Option<ProgressFunction>)> {
        let mut entries = self.lock();
        let operation = entries.get_mut(id)?;
        Some((operation.token.clone(), operation.on_output.take()))
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, CloneOperation>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn prevalidated_hooks_return_the_validated_config_without_js() {
        let hooks = PrevalidatedDocsHooks::new(Some(json!({ "root": "1" })));
        assert!(!hooks.is_sync_running("any").expect("sync check"));
        assert_eq!(
            hooks
                .validate_config(&json!({ "unvalidated": true }))
                .expect("validated"),
            json!({ "root": "1" })
        );

        let passthrough = PrevalidatedDocsHooks::new(None);
        assert_eq!(
            passthrough
                .validate_config(&json!({ "root": "2" }))
                .expect("passthrough"),
            json!({ "root": "2" })
        );
    }

    #[test]
    fn clone_operations_track_tokens_and_callbacks_independently() {
        let operations = CloneOperations::default();
        let first = operations.begin(None);
        let second = operations.begin(None);
        assert_ne!(first, second);

        let (first_token, first_output) = operations.start(&first).expect("first operation");
        let (second_token, second_output) = operations.start(&second).expect("second operation");
        assert!(first_output.is_none());
        assert!(second_output.is_none());
        assert!(!first_token.is_cancelled());
        assert!(!second_token.is_cancelled());
        // The callback is handed out only once per operation.
        let (_, again) = operations.start(&first).expect("still registered");
        assert!(again.is_none());

        operations.cancel(&first);
        assert!(first_token.is_cancelled());
        assert!(!second_token.is_cancelled());

        operations.finish(&first);
        assert!(operations.start(&first).is_none());
        assert!(operations.start(&second).is_some());
        operations.finish(&first);
        operations.cancel("unknown");
        operations.finish("unknown");
    }
}
