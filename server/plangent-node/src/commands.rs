//! JavaScript exports of the commands module.
//!
//! `NativeCommands` owns one process-wide `plangent-commands` facade, so the
//! heavy-slot queue and the temporary command logs are shared by every
//! session. Synchronous calls decode JSON arguments and return the public
//! contract in a [`NativeCallResult`]; `runCommand` returns a promise and keeps
//! a cancellation token registered under its `operationId` until the command
//! finishes. Timeouts and cancellation stop the real process tree through
//! `plangent-terminals`, called directly by `plangent-commands`.

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use napi::bindgen_prelude::{AsyncBlock, AsyncBlockBuilder};
use napi::Env;
use plangent_commands::{
    CommandCancellation, CommandLogQuery, CommandRequest, Commands, CommandsError,
    EvaluateFsRequest, EvaluatePermissionRequest, LaunchCommand,
};
use tokio::sync::Notify;

use crate::bridge::NativeCallResult;

struct CancellationState {
    cancelled: AtomicBool,
    notify: Notify,
}

/// Token of one running command; clones observe the same cancellation state.
#[derive(Clone)]
struct OperationCancellation {
    state: Arc<CancellationState>,
}

impl OperationCancellation {
    fn new() -> Self {
        Self {
            state: Arc::new(CancellationState {
                cancelled: AtomicBool::new(false),
                notify: Notify::new(),
            }),
        }
    }

    fn cancel(&self) {
        self.state.cancelled.store(true, Ordering::SeqCst);
        self.state.notify.notify_waiters();
    }
}

impl CommandCancellation for OperationCancellation {
    fn is_cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::SeqCst)
    }

    fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            // Register the waiter before checking the flag so a cancellation
            // racing with the first poll cannot be missed.
            let mut notified = std::pin::pin!(state.notify.notified());
            notified.as_mut().enable();
            if state.cancelled.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        })
    }
}

/// Cancellation tokens of in-flight `runCommand` calls keyed by `operationId`.
#[derive(Default)]
struct CancellationRegistry {
    tokens: Mutex<HashMap<String, OperationCancellation>>,
}

impl CancellationRegistry {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, OperationCancellation>> {
        self.tokens.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn register(&self, operation_id: &str) -> Result<OperationCancellation, String> {
        if operation_id.trim().is_empty() {
            return Err("Command operation id must not be empty".to_string());
        }
        let mut tokens = self.lock();
        if tokens.contains_key(operation_id) {
            return Err(format!(
                "Command operation is already active: {operation_id}"
            ));
        }
        let token = OperationCancellation::new();
        tokens.insert(operation_id.to_string(), token.clone());
        Ok(token)
    }

    /// Requests cancellation; returns whether an active operation was found.
    fn cancel(&self, operation_id: &str) -> bool {
        let Some(token) = self.lock().get(operation_id).cloned() else {
            return false;
        };
        token.cancel();
        true
    }

    fn finish(&self, operation_id: &str) {
        self.lock().remove(operation_id);
    }
}

fn decode<T: serde::de::DeserializeOwned>(json: &str) -> Result<T, CommandsError> {
    serde_json::from_str(json).map_err(|error| CommandsError::Validation {
        message: error.to_string(),
    })
}

fn resolved(env: &Env, result: NativeCallResult) -> napi::Result<AsyncBlock<NativeCallResult>> {
    AsyncBlockBuilder::new(async move { Ok(result) }).build(env)
}

fn launch_commands_result(
    outcome: Result<Vec<LaunchCommand>, tokio::task::JoinError>,
) -> NativeCallResult {
    match outcome {
        Ok(commands) => NativeCallResult::commands_json(&commands),
        Err(error) => NativeCallResult::commands_error(CommandsError::Io {
            message: format!("Could not discover launch commands: {error}"),
        }),
    }
}

async fn run_list_launch_commands(root: String, locale: Option<String>) -> NativeCallResult {
    let outcome = tokio::task::spawn_blocking(move || {
        Commands::list_launch_commands_with_locale(Path::new(&root), locale.as_deref())
    })
    .await;
    launch_commands_result(outcome)
}

/// The process-wide command runner shared by the Node commands section and
/// `plangent-chat` shell execution, so heavy slots and logs are one facade.
pub(crate) fn shared_commands() -> Arc<Commands> {
    static SHARED: OnceLock<Arc<Commands>> = OnceLock::new();
    SHARED.get_or_init(|| Arc::new(Commands::new())).clone()
}

/// The commands section of the addon.
#[napi(js_name = "NativeCommands")]
pub struct CommandsModule {
    commands: Arc<Commands>,
    cancellations: Arc<CancellationRegistry>,
}

impl Default for CommandsModule {
    fn default() -> Self {
        Self {
            commands: shared_commands(),
            cancellations: Arc::new(CancellationRegistry::default()),
        }
    }
}

#[napi]
impl CommandsModule {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Automatic heavy slot limit for the current machine (`max(2, cores / 4)`).
    #[napi]
    pub fn auto_slot_limit(&self) -> u32 {
        u32::try_from(Commands::auto_slot_limit()).unwrap_or(u32::MAX)
    }

    /// Evaluates an ACP/MCP permission call with the session policy and rules.
    #[napi]
    pub fn evaluate_permission(&self, request_json: String) -> NativeCallResult {
        let request: EvaluatePermissionRequest = match decode(&request_json) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::commands_error(error),
        };
        NativeCallResult::commands(Commands::evaluate_permission(&request))
    }

    /// Evaluates an ACP filesystem operation (`fs/read_text_file`,
    /// `fs/write_text_file`).
    #[napi]
    pub fn evaluate_fs_operation(&self, request_json: String) -> NativeCallResult {
        let request: EvaluateFsRequest = match decode(&request_json) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::commands_error(error),
        };
        NativeCallResult::commands(Commands::evaluate_fs_operation(&request))
    }

    /// Runs a shell command with slot queueing, timeout, cancellation and
    /// output trimming. The returned promise resolves to the command result.
    #[napi]
    pub fn run_command(
        &self,
        env: Env,
        request_json: String,
        operation_id: String,
    ) -> napi::Result<AsyncBlock<NativeCallResult>> {
        let request: CommandRequest = match decode(&request_json) {
            Ok(request) => request,
            Err(error) => {
                return resolved(&env, NativeCallResult::commands_error(error));
            }
        };
        let token = match self.cancellations.register(&operation_id) {
            Ok(token) => token,
            Err(message) => {
                return resolved(
                    &env,
                    NativeCallResult::commands_error(CommandsError::Validation { message }),
                );
            }
        };
        let commands = Arc::clone(&self.commands);
        let cancellations = Arc::clone(&self.cancellations);
        let future = async move {
            let result = commands.run_command(request, Arc::new(token)).await;
            cancellations.finish(&operation_id);
            Ok(NativeCallResult::commands(result))
        };
        AsyncBlockBuilder::new(future).build(&env)
    }

    /// Requests cancellation of a running or queued command.
    #[napi]
    pub fn cancel_command(&self, operation_id: String) -> bool {
        self.cancellations.cancel(&operation_id)
    }

    /// Reads a slice of a finished command's full log for its owner.
    #[napi]
    pub fn read_command_log(&self, query_json: String) -> NativeCallResult {
        let query: CommandLogQuery = match decode(&query_json) {
            Ok(query) => query,
            Err(error) => return NativeCallResult::commands_error(error),
        };
        NativeCallResult::commands(self.commands.read_command_log(&query))
    }

    /// Current snapshot of the heavy slot queue.
    #[napi]
    pub fn slot_status(&self, slot_limit: u32) -> NativeCallResult {
        NativeCallResult::commands_json(
            &self
                .commands
                .slot_status(usize::try_from(slot_limit).unwrap_or(usize::MAX)),
        )
    }

    /// Asynchronously discovers project launch commands in `root` on the
    /// Tokio blocking pool, returning a `NativeCallResult` with a JSON array.
    #[napi]
    pub fn list_launch_commands(
        &self,
        env: Env,
        root: String,
        locale: Option<String>,
    ) -> napi::Result<AsyncBlock<NativeCallResult>> {
        AsyncBlockBuilder::new(async move { Ok(run_list_launch_commands(root, locale).await) })
            .build(&env)
    }
}

#[cfg(test)]
mod tests {
    use plangent_commands::LaunchCommand;
    use serde_json::Value;

    use super::*;

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(future)
    }

    #[test]
    fn cancellation_registry_tracks_independent_tokens() {
        let registry = CancellationRegistry::default();
        let first = registry.register("first").expect("first token");
        let second = registry.register("second").expect("second token");
        assert!(registry.register("first").is_err());
        assert!(registry.register(" ").is_err());

        assert!(!first.is_cancelled());
        assert!(!second.is_cancelled());
        assert!(registry.cancel("first"));
        assert!(first.is_cancelled());
        assert!(!second.is_cancelled());
        assert!(!registry.cancel("unknown"));

        registry.finish("first");
        assert!(!registry.cancel("first"));
        assert!(registry.cancel("second"));
        registry.finish("second");
        registry.finish("second");
        assert!(registry.register("first").is_ok());
    }

    #[test]
    fn evaluates_permission_requests_and_restores_validation_errors() {
        let module = CommandsModule::new();
        assert!(module.auto_slot_limit() >= 2);

        let result = module.evaluate_permission(
            r#"{
                "policy": "allow-all",
                "tool_call": { "kind": "execute", "raw_input": { "command": "rm -rf build" } },
                "rules": [{
                    "id": "rule-1",
                    "kind": "command",
                    "pattern": "rm -rf",
                    "match_mode": "substring",
                    "action": "deny",
                    "title": "Dangerous command"
                }]
            }"#
            .into(),
        );
        assert!(
            result.ok,
            "evaluation failed: {:?}",
            result.error.map(|error| error.message)
        );
        let value: Value =
            serde_json::from_str(result.json.as_deref().expect("decision json")).expect("json");
        assert_eq!(value["outcome"], "deny");
        assert_eq!(value["reason_kind"], "restriction_rule");
        assert_eq!(value["matched_rule"]["id"], "rule-1");
        assert_eq!(value["matched_rule"]["title"], "Dangerous command");

        let invalid = module.evaluate_fs_operation("{not json".into());
        assert!(!invalid.ok);
        let error = invalid.error.expect("validation error");
        assert_eq!(error.code, "validation");
        assert_eq!(error.status, 400);
    }

    #[test]
    fn slot_status_returns_an_empty_queue_snapshot() {
        let module = CommandsModule::new();
        let result = module.slot_status(2);
        assert!(result.ok);
        let value: Value =
            serde_json::from_str(result.json.as_deref().expect("status json")).expect("json");
        assert_eq!(value["limit"], 2);
        assert_eq!(value["running"], serde_json::json!([]));
        assert_eq!(value["waiting"], serde_json::json!([]));
    }

    #[test]
    fn list_launch_commands_serializes_array_without_null_fields() {
        let directory = tempfile::tempdir().expect("temp directory");
        std::fs::write(
            directory.path().join("package.json"),
            r#"{"scripts":{"dev":"vite"}}"#,
        )
        .expect("write package.json");
        let root = directory.path().to_string_lossy().into_owned();

        let result = block_on(run_list_launch_commands(root, None));

        assert!(
            result.ok,
            "discovery failed: {:?}",
            result.error.map(|error| error.message)
        );
        assert!(result.error.is_none());
        let json = result.json.expect("commands json");
        let value: Value = serde_json::from_str(&json).expect("json");
        let commands = value.as_array().expect("command array");
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0]["id"], "package.json:.:dev");
        assert_eq!(commands[0]["name"], "dev");
        assert_eq!(commands[0]["command"], "npm run dev");
        assert_eq!(commands[0]["source"], "package.json");
        assert_eq!(commands[0]["description"], "vite");
        assert!(commands[0].get("cwd").is_none());
        assert!(commands[0]
            .as_object()
            .expect("command object")
            .values()
            .all(|value| !value.is_null()));
    }

    #[test]
    fn list_launch_commands_returns_empty_array_for_missing_root() {
        let directory = tempfile::tempdir().expect("temp directory");
        let missing = directory.path().join("missing");

        let result = block_on(run_list_launch_commands(
            missing.to_string_lossy().into_owned(),
            None,
        ));

        assert!(result.ok);
        assert!(result.error.is_none());
        assert_eq!(result.json.as_deref(), Some("[]"));
    }

    #[test]
    fn list_launch_commands_maps_blocking_failures_to_io_error() {
        let outcome = block_on(async {
            let handle =
                tokio::task::spawn(async { std::future::pending::<Vec<LaunchCommand>>().await });
            handle.abort();
            handle.await
        });

        let result = launch_commands_result(outcome);

        assert!(!result.ok);
        assert!(result.json.is_none());
        let error = result.error.expect("io error");
        assert_eq!(error.code, "io");
        assert_eq!(error.status, 500);
    }
}
