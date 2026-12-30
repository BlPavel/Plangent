//! Execution of the `run_command` and `command_output` tools inside an active
//! chat turn.
//!
//! Commands are bound to the turn cancellation token (and the caller's
//! request cancellation), wait for context preparation, validate the working
//! folder, pass the same pure policy check as native shells, strip developer
//! UI tokens and run through the shared `plangent-commands` queue.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use plangent_agents::models::AgentSessionRecord;
use plangent_agents::sessions::resolve_request_path;
use plangent_commands::policy::matcher::{is_inside, physical_path};
use plangent_commands::{
    CommandCancellation, CommandLogQuery, CommandLogSlice, CommandRequest, CommandResult,
    CommandsError,
};
use tokio_util::sync::CancellationToken;

use crate::api::ChatService;
use crate::models::{
    ChatError, ChatProfile, ChatResult, CommandExecutionContext, DynamicTurnContext,
    SessionCommandInput, SessionCommandOutcome,
};
use crate::policy;
use crate::recovery::ToolFailureKind;

const MAX_TIMEOUT_S: u64 = 3600;
const MIN_QUEUE_TIMEOUT_MS: u64 = 10 * 60_000;
const DEVELOPER_TOKEN_KEYS: [&str; 2] = ["PLANGENT_UI_TOKEN", "VITE_PLANGENT_UI_TOKEN"];

struct CombinedCancellation {
    first: CancellationToken,
    second: Option<CancellationToken>,
}

impl CombinedCancellation {
    fn new(first: CancellationToken, second: Option<CancellationToken>) -> Self {
        Self { first, second }
    }
}

impl CommandCancellation for CombinedCancellation {
    fn is_cancelled(&self) -> bool {
        self.first.is_cancelled()
            || self
                .second
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
    }

    fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let first = self.first.clone();
        let second = self.second.clone();
        Box::pin(async move {
            match second {
                Some(second) => {
                    tokio::select! {
                        _ = first.cancelled() => {}
                        _ = second.cancelled() => {}
                    }
                }
                None => first.cancelled().await,
            }
        })
    }
}

fn merged_token(
    turn: &CancellationToken,
    request: &CancellationToken,
) -> (CancellationToken, Option<tokio::task::JoinHandle<()>>) {
    let merged = CancellationToken::new();
    if turn.is_cancelled() || request.is_cancelled() {
        merged.cancel();
        return (merged, None);
    }
    let task_merged = merged.clone();
    let task_turn = turn.clone();
    let task_request = request.clone();
    let handle = tokio::spawn(async move {
        tokio::select! {
            _ = task_turn.cancelled() => {}
            _ = task_request.cancelled() => {}
        }
        task_merged.cancel();
    });
    (merged, Some(handle))
}

fn validate_timeout(timeout_seconds: u64) -> ChatResult<Duration> {
    if timeout_seconds < 1 {
        return Err(ChatError::validation("Invalid timeout_seconds"));
    }
    if timeout_seconds > MAX_TIMEOUT_S {
        return Err(ChatError::validation(format!(
            "timeout_seconds must be at most {MAX_TIMEOUT_S}"
        )));
    }
    Ok(Duration::from_secs(timeout_seconds))
}

fn dynamic_for_context(
    service: &ChatService,
    session_id: &str,
    context: &CommandExecutionContext,
) -> DynamicTurnContext {
    service
        .inner
        .dynamic_context(session_id)
        .unwrap_or_else(|| DynamicTurnContext {
            cwd: context.root.clone(),
            writable_roots: context.writable_roots.clone(),
            extra_read_only_roots: context.extra_read_only_roots.clone(),
            folder_scope_override: None,
            extra_env: context.extra_env.clone(),
            mcp_servers: Vec::new(),
            system_blocks: Vec::new(),
            reference_query_text: None,
            marks_briefed: false,
        })
}

fn validate_command_cwd(
    context: &CommandExecutionContext,
    requested: Option<&str>,
) -> ChatResult<std::path::PathBuf> {
    let requested = requested
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(".");
    let cwd = resolve_request_path(&context.root, requested);
    if !cwd.exists() || !cwd.is_dir() {
        return Err(ChatError::validation(format!(
            "cwd is not a folder: {}",
            cwd.display()
        )));
    }
    let physical_cwd = physical_path(&cwd);
    let allowed = std::iter::once(&context.root)
        .chain(context.writable_roots.iter())
        .any(|root| {
            !root.as_os_str().is_empty()
                && root.exists()
                && root.is_dir()
                && is_inside(&physical_path(root), &physical_cwd)
        });
    if !allowed {
        return Err(ChatError::validation(
            "cwd is outside the folders of this session",
        ));
    }
    Ok(cwd)
}

fn command_environment(
    extra_env: &std::collections::BTreeMap<String, String>,
) -> HashMap<String, String> {
    let mut env: HashMap<String, String> = extra_env
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    for key in DEVELOPER_TOKEN_KEYS {
        env.remove(key);
        if std::env::var_os(key).is_some() {
            env.insert(key.to_string(), String::new());
        }
    }
    env
}

fn command_slot_limit(service: &ChatService) -> ChatResult<usize> {
    let setting = service.inner.settings.read_setting("command_slots")?;
    Ok(setting.value.trim().parse::<usize>().unwrap_or(0))
}

/// Runs one command through the shared command runner inside the active turn.
pub(crate) async fn run_session_command(
    service: &ChatService,
    session_id: &str,
    input: SessionCommandInput,
    cancel: CancellationToken,
) -> ChatResult<SessionCommandOutcome> {
    let command = input.command.trim();
    if command.is_empty() {
        return Err(ChatError::validation("Invalid command"));
    }
    let timeout = validate_timeout(input.timeout_seconds)?;
    if !service.inner.turn_states.is_active(session_id)
        || service.inner.turn_states.is_cancelled(session_id)
    {
        return Err(ChatError::conflict("The turn has ended"));
    }
    let Some(turn_token) = service.inner.turn_states.cancel_token(session_id) else {
        return Err(ChatError::conflict("The turn has ended"));
    };
    let session: AgentSessionRecord = service.inner.agents.get_session(session_id)?;
    let context = service.inner.context_for_session(&session)?;
    let profile: ChatProfile = context.profile(&session)?;
    if !profile.allow_shell_commands {
        return Err(ChatError::forbidden(
            "Commands are not available in this session",
        ));
    }
    service
        .inner
        .turn_states
        .note_routing_tool_use(session_id, ToolFailureKind::ShellRouting);
    if cancel.is_cancelled() || turn_token.is_cancelled() {
        return Err(ChatError::conflict("The command request was cancelled"));
    }
    let (prepared_token, watcher) = merged_token(&turn_token, &cancel);
    let prepared = context
        .prepare_command(&session, prepared_token.clone())
        .await;
    if let Some(watcher) = watcher {
        watcher.abort();
    }
    let command_context = prepared?;
    if cancel.is_cancelled() || turn_token.is_cancelled() {
        return Err(ChatError::conflict("The command request was cancelled"));
    }
    let cwd = validate_command_cwd(&command_context, input.cwd.as_deref())?;
    let dynamic = dynamic_for_context(service, session_id, &command_context);
    let (authorization_token, authorization_watcher) = merged_token(&turn_token, &cancel);
    let authorization = policy::authorize_session_command(
        service,
        &session,
        &profile,
        &dynamic,
        command,
        &cwd,
        &authorization_token,
    )
    .await;
    if let Some(watcher) = authorization_watcher {
        watcher.abort();
    }
    authorization?;
    let env = command_environment(&command_context.extra_env);
    let slot_limit = command_slot_limit(service)?;
    let timeout_ms = timeout.as_millis().min(u128::from(u64::MAX)) as u64;
    let request = CommandRequest {
        owner: session_id.to_string(),
        command: command.to_string(),
        cwd: cwd.to_string_lossy().into_owned(),
        env,
        heavy: input.heavy,
        timeout_ms,
        queue_timeout_ms: Some(MIN_QUEUE_TIMEOUT_MS.max(timeout_ms)),
        max_chars: None,
        slot_limit,
    };
    let cancellation: Arc<dyn CommandCancellation> =
        Arc::new(CombinedCancellation::new(turn_token, Some(cancel)));
    let result: CommandResult = service
        .inner
        .commands
        .run_command(request, cancellation)
        .await?;
    Ok(result)
}

/// Reads a slice of a finished command log owned by the session.
pub(crate) fn read_session_command_output(
    service: &ChatService,
    session_id: &str,
    query: CommandLogQuery,
) -> ChatResult<CommandLogSlice> {
    if query.from == Some(0) || query.count == Some(0) {
        return Err(ChatError::validation(
            "from and count must be positive integers",
        ));
    }
    let normalized = CommandLogQuery {
        owner: session_id.to_string(),
        command_id: query.command_id,
        grep: query.grep.filter(|value| !value.is_empty()),
        from: query.from,
        count: query.count,
        max_chars: query.max_chars,
    };
    let slice = service
        .inner
        .commands
        .read_command_log(&normalized)
        .map_err(|error| match error {
            CommandsError::Validation { message } => ChatError::validation(message),
            CommandsError::NotFound { message } => ChatError::not_found(message),
            CommandsError::Io { message } => ChatError::internal(message),
        })?;
    Ok(slice)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(root: &std::path::Path) -> CommandExecutionContext {
        CommandExecutionContext {
            root: root.to_path_buf(),
            writable_roots: vec![root.to_path_buf()],
            extra_read_only_roots: Vec::new(),
            extra_env: Default::default(),
        }
    }

    #[test]
    fn timeout_and_working_folder_validation_reject_invalid_values() {
        assert!(validate_timeout(0).is_err());
        assert!(validate_timeout(MAX_TIMEOUT_S + 1).is_err());
        assert!(validate_timeout(1).is_ok());

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().join("workspace");
        let outside = directory.path().join("outside");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(&outside).expect("outside");
        let ctx = context(&root);
        assert!(validate_command_cwd(&ctx, None).is_ok());
        assert!(validate_command_cwd(&ctx, Some("missing")).is_err());
        assert!(validate_command_cwd(&ctx, Some(&outside.to_string_lossy())).is_err());
    }

    #[test]
    fn command_environment_strips_developer_tokens_and_keeps_other_values() {
        let mut extra = std::collections::BTreeMap::new();
        extra.insert("PLANGENT_UI_TOKEN".to_string(), "secret".to_string());
        extra.insert("VITE_PLANGENT_UI_TOKEN".to_string(), "secret".to_string());
        extra.insert("KEEP_ME".to_string(), "value".to_string());
        let env = command_environment(&extra);
        assert_eq!(env.get("KEEP_ME").map(String::as_str), Some("value"));
        assert!(env
            .get("PLANGENT_UI_TOKEN")
            .is_none_or(|value| value.is_empty()));
        assert!(env
            .get("VITE_PLANGENT_UI_TOKEN")
            .is_none_or(|value| value.is_empty()));
    }

    #[tokio::test]
    async fn combined_cancellation_reacts_to_either_token() {
        let first = CancellationToken::new();
        let second = CancellationToken::new();
        let combined = CombinedCancellation::new(first.clone(), Some(second.clone()));
        assert!(!combined.is_cancelled());
        let wait = combined.cancelled();
        second.cancel();
        wait.await;
        assert!(combined.is_cancelled());

        let (merged, watcher) = merged_token(&first, &second);
        assert!(merged.is_cancelled());
        assert!(watcher.is_none());

        let third = CancellationToken::new();
        let fourth = CancellationToken::new();
        let (merged, watcher) = merged_token(&third, &fourth);
        assert!(!merged.is_cancelled());
        third.cancel();
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        assert!(merged.is_cancelled());
        if let Some(watcher) = watcher {
            watcher.abort();
        }
    }
}
