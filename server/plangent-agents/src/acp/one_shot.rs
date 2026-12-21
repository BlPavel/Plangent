//! Isolated one-shot ACP launch: starts a dedicated adapter process, opens a
//! fresh session, optionally applies model/effort, sends one prompt and returns
//! the concatenated assistant text.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::time::timeout;

use crate::cli::install::resolve_adapter;
use crate::cli::{is_command_available, launch_command_for, missing_cli_error};
use crate::models::{AgentRuntimeConfig, AgentsError, AgentsResult, OneShotRequest};
use crate::repositories::{AgentConfigLookup, ProcessTreeTerminator};

use super::client::{connect_streams, CallbackFuture, ConnectionCallbacks};
use super::launch::LaunchEnv;
use super::probe::claude_session_meta;
use super::process::{spawn_piped, spawn_stderr_collector, terminate_process};

fn offered_values(option: &Value) -> Vec<String> {
    let mut values = Vec::new();
    if let Some(entries) = option.get("options").and_then(Value::as_array) {
        for entry in entries {
            if let Some(value) = entry.get("value").and_then(Value::as_str) {
                values.push(value.to_string());
            }
            if let Some(nested) = entry.get("options").and_then(Value::as_array) {
                for item in nested {
                    if let Some(value) = item.get("value").and_then(Value::as_str) {
                        values.push(value.to_string());
                    }
                }
            }
        }
    }
    values
}

async fn apply_model_and_effort(
    connection: &super::client::AdapterConnection,
    response: &Value,
    session_id: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> AgentsResult<()> {
    let config_options = response
        .get("configOptions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(model) = model.map(str::trim).filter(|value| !value.is_empty()) {
        if let Some(option) = config_options
            .iter()
            .find(|option| option.get("category").and_then(Value::as_str) == Some("model"))
        {
            if let Some(config_id) = option.get("id").and_then(Value::as_str) {
                connection
                    .set_config(json!({
                        "sessionId": session_id,
                        "configId": config_id,
                        "value": model,
                    }))
                    .await?;
            } else {
                connection
                    .set_model(json!({"sessionId": session_id, "modelId": model}))
                    .await?;
            }
        } else {
            connection
                .set_model(json!({"sessionId": session_id, "modelId": model}))
                .await?;
        }
    }
    if let Some(effort) = effort.map(str::trim).filter(|value| !value.is_empty()) {
        if let Some(option) = config_options
            .iter()
            .find(|option| option.get("category").and_then(Value::as_str) == Some("thought_level"))
        {
            let offered = offered_values(option);
            if offered.iter().any(|value| value == effort) {
                if let Some(config_id) = option.get("id").and_then(Value::as_str) {
                    connection
                        .set_config(json!({
                            "sessionId": session_id,
                            "configId": config_id,
                            "value": effort,
                        }))
                        .await?;
                }
            }
        }
    }
    Ok(())
}

/// Service of isolated one-shot ACP turns.
#[derive(Clone)]
pub struct OneShotService {
    configs: Arc<dyn AgentConfigLookup>,
    env: LaunchEnv,
    terminator: Arc<dyn ProcessTreeTerminator>,
}

impl OneShotService {
    /// Creates a one-shot service over configuration lookup, environment and
    /// process-tree terminator.
    pub fn new(
        configs: Arc<dyn AgentConfigLookup>,
        env: LaunchEnv,
        terminator: Arc<dyn ProcessTreeTerminator>,
    ) -> Self {
        Self {
            configs,
            env,
            terminator,
        }
    }

    async fn run(
        &self,
        config: &AgentRuntimeConfig,
        env: &BTreeMap<String, String>,
        request: &OneShotRequest,
    ) -> AgentsResult<String> {
        let (command, args) = launch_command_for(config);
        let (resolved_command, resolved_args) =
            resolve_adapter(&command, &args, env, self.env.data_dir()).await;
        if !is_command_available(&resolved_command, env) {
            return Err(missing_cli_error(config, &resolved_command));
        }
        let mut child = spawn_piped(
            &resolved_command,
            &resolved_args,
            env,
            Some(&std::env::temp_dir()),
        )?;
        let pid = child
            .id()
            .ok_or_else(|| AgentsError::acp("ACP adapter does not have a process id"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| AgentsError::acp("ACP adapter stdin is not piped"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AgentsError::acp("ACP adapter stdout is not piped"))?;
        let stderr_stream = child
            .stderr
            .take()
            .ok_or_else(|| AgentsError::acp("ACP adapter stderr is not piped"))?;
        let (_stderr_buffer, stderr_task) = spawn_stderr_collector(stderr_stream, 4000);

        let text = Arc::new(Mutex::new(String::new()));
        let text_for_update = Arc::clone(&text);
        let update = Arc::new(move |params: Value| {
            if params
                .pointer("/update/sessionUpdate")
                .and_then(Value::as_str)
                == Some("agent_message_chunk")
            {
                if let Some(chunk) = params
                    .pointer("/update/content/text")
                    .and_then(Value::as_str)
                {
                    text_for_update
                        .lock()
                        .expect("assistant text mutex")
                        .push_str(chunk);
                }
            }
        });
        let permission: Arc<dyn Fn(Value) -> CallbackFuture<Value> + Send + Sync> =
            Arc::new(|_| Box::pin(async { Ok(json!({"outcome": {"outcome": "cancelled"}})) }));
        let (connection, _closed) = connect_streams(
            stdout,
            stdin,
            ConnectionCallbacks {
                update,
                permission,
                read_text_file: None,
                write_text_file: None,
            },
        );
        let meta = claude_session_meta(config, env);
        let run = async {
            connection.initialize(&request.client_version).await?;
            let mut params = json!({
                "cwd": request.cwd,
                "mcpServers": [],
            });
            if let Some(meta) = &meta {
                params["_meta"] = meta.clone();
            }
            let response = connection.new_session(params).await?;
            let Some(session_id) = response.get("sessionId").and_then(Value::as_str) else {
                return Err(AgentsError::acp(
                    "ACP session/new response did not include sessionId",
                ));
            };
            apply_model_and_effort(
                &connection,
                &response,
                session_id,
                request.model.as_deref(),
                request.effort.as_deref(),
            )
            .await?;
            let result = connection
                .prompt(json!({
                    "sessionId": session_id,
                    "prompt": [{"type": "text", "text": request.prompt}],
                }))
                .await?;
            let stop_reason = result
                .get("stopReason")
                .and_then(Value::as_str)
                .unwrap_or("");
            if stop_reason == "cancelled" {
                return Err(AgentsError::Cancelled);
            }
            let text = text.lock().expect("assistant text mutex").clone();
            Ok::<_, AgentsError>(text)
        };
        let outcome = match request.timeout_ms {
            Some(milliseconds) => match timeout(Duration::from_millis(milliseconds), run).await {
                Ok(result) => result,
                Err(_) => Err(AgentsError::acp("Агент не ответил вовремя")),
            },
            None => run.await,
        };
        connection.close();
        let _ = terminate_process(pid, &mut child, &self.terminator).await;
        let _ = stderr_task.await;
        outcome
    }

    /// Runs one bounded isolated ACP prompt and returns the assistant text.
    pub async fn run_one_shot(&self, request: OneShotRequest) -> AgentsResult<String> {
        let config = self
            .configs
            .get_agent_config(&request.agent_id)?
            .ok_or_else(|| AgentsError::not_found("Агент не найден"))?;
        let env = self.env.resolve(&config, &request.extra_env).await?;
        self.run(&config, &env, &request).await
    }
}
