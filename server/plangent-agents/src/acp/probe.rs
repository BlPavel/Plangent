//! Isolated ACP options probe: opens a throwaway adapter process and session
//! (without sending a prompt) to learn the models, modes, reasoning levels and
//! commands the agent offers, then caches them in `agent_acp_options`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::watch;
use tokio::time::timeout;

use crate::cli::install::resolve_adapter;
use crate::cli::{is_command_available, launch_command_for, missing_cli_error};
use crate::models::{AcpOptionsRecord, AgentRuntimeConfig, AgentsError, AgentsResult};
use crate::proxy::enforce_agent_proxy;
use crate::repositories::{AgentConfigLookup, AgentSessionsRepository, ProcessTreeTerminator};

use super::client::{connect_streams, CallbackFuture, ConnectionCallbacks};
use super::launch::{launch_signature_for, LaunchEnv};
use super::process::{executable_name, spawn_piped, spawn_stderr_collector, terminate_process};

const PROBE_TIMEOUT: Duration = Duration::from_secs(90);
const COMMANDS_WAIT: Duration = Duration::from_millis(1500);

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Deserialize)]
struct RawOptions {
    commands: Option<Vec<Value>>,
    #[serde(rename = "configOptions", alias = "config_options")]
    config_options: Option<Value>,
    modes: Option<Value>,
    models: Option<Value>,
    agent: Option<Value>,
    capabilities: Option<Value>,
    launch: Option<String>,
    at: Option<i64>,
}

fn decode_options(raw: &str) -> AgentsResult<AcpOptionsRecord> {
    let decoded: RawOptions = serde_json::from_str(raw)
        .map_err(|error| AgentsError::internal(format!("Invalid cached ACP options: {error}")))?;
    let clean = |value: Option<Value>| value.filter(|value| !value.is_null());
    Ok(AcpOptionsRecord {
        commands: decoded.commands,
        config_options: clean(decoded.config_options),
        modes: clean(decoded.modes),
        models: clean(decoded.models),
        agent: clean(decoded.agent),
        capabilities: clean(decoded.capabilities),
        launch: decoded.launch,
        at: decoded.at.unwrap_or(0),
    })
}

fn effective_acp_command(config: &AgentRuntimeConfig) -> &str {
    if !config.acp_command.trim().is_empty() {
        &config.acp_command
    } else {
        config.preset_acp_command.as_deref().unwrap_or("")
    }
}

fn uses_claude_adapter(config: &AgentRuntimeConfig) -> bool {
    if config.id == "agent-claude" {
        return true;
    }
    if executable_name(&config.command) == "claude" {
        return true;
    }
    let acp = effective_acp_command(config);
    if executable_name(acp) == "claude" {
        return true;
    }
    let joined = format!("{} {}", acp, config.acp_args.join(" "));
    joined.to_lowercase().contains("claude-agent-acp")
        || joined.to_lowercase().contains("claude-code-acp")
}

const CLAUDE_MEDIATED_TOOLS: [&str; 11] = [
    "Bash",
    "PowerShell",
    "Read",
    "Glob",
    "Grep",
    "LS",
    "Edit",
    "MultiEdit",
    "Write",
    "NotebookEdit",
    "NotebookRead",
];

/// Claude programmatic session settings (permissions fallback and proxy env
/// above user/project settings). Shared by the probe and one-shot launches.
pub(crate) fn claude_session_meta(
    config: &AgentRuntimeConfig,
    env: &BTreeMap<String, String>,
) -> Option<Value> {
    if !uses_claude_adapter(config) {
        return None;
    }
    let mut settings = json!({
        "attribution": {"commit": "", "pr": "", "sessionUrl": false},
        "includeCoAuthoredBy": false,
        "permissions": {"ask": CLAUDE_MEDIATED_TOOLS},
    });
    if config.use_proxy {
        if let Some(proxy) = env
            .get("HTTPS_PROXY")
            .map(String::as_str)
            .filter(|value| !value.is_empty())
        {
            settings["env"] = json!(enforce_agent_proxy(&BTreeMap::new(), proxy));
        }
    }
    Some(json!({
        "claudeCode": {
            "options": {
                "settings": settings,
                "allowDangerouslySkipPermissions": false,
            }
        }
    }))
}

/// Service of isolated ACP option probes with the `agent_acp_options` cache.
#[derive(Clone)]
pub struct ProbeService {
    configs: Arc<dyn AgentConfigLookup>,
    repository: Arc<dyn AgentSessionsRepository>,
    env: LaunchEnv,
    terminator: Arc<dyn ProcessTreeTerminator>,
}

impl ProbeService {
    /// Creates a probe service over the shared configuration, repository,
    /// environment and process-tree terminator.
    pub fn new(
        configs: Arc<dyn AgentConfigLookup>,
        repository: Arc<dyn AgentSessionsRepository>,
        env: LaunchEnv,
        terminator: Arc<dyn ProcessTreeTerminator>,
    ) -> Self {
        Self {
            configs,
            repository,
            env,
            terminator,
        }
    }

    /// Reads cached ACP options, only when they were produced by the current
    /// effective launch command of the agent.
    pub fn cached_agent_options(&self, agent_id: &str) -> AgentsResult<Option<AcpOptionsRecord>> {
        let Some(config) = self.configs.get_agent_config(agent_id)? else {
            return Ok(None);
        };
        let Some(raw) = self.repository.read_agent_options(agent_id)? else {
            return Ok(None);
        };
        let cached = decode_options(&raw)?;
        if cached.launch.as_deref() != Some(launch_signature_for(&config).as_str()) {
            return Ok(None);
        }
        Ok(Some(cached))
    }

    async fn run_probe(
        &self,
        config: &AgentRuntimeConfig,
        client_version: &str,
    ) -> AgentsResult<AcpOptionsRecord> {
        let env = self.env.resolve(config, &BTreeMap::new()).await?;
        let (command, args) = launch_command_for(config);
        let (resolved_command, resolved_args) =
            resolve_adapter(&command, &args, &env, self.env.data_dir()).await;
        if !is_command_available(&resolved_command, &env) {
            return Err(missing_cli_error(config, &resolved_command));
        }
        let mut child = spawn_piped(
            &resolved_command,
            &resolved_args,
            &env,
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

        let (commands_tx, mut commands_rx) = watch::channel::<Option<Vec<Value>>>(None);
        let update = Arc::new(move |params: Value| {
            if params
                .pointer("/update/sessionUpdate")
                .and_then(Value::as_str)
                == Some("available_commands_update")
            {
                if let Some(commands) = params
                    .pointer("/update/availableCommands")
                    .and_then(Value::as_array)
                {
                    commands_tx.send_replace(Some(commands.clone()));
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
        let meta = claude_session_meta(config, &env);
        let outcome = timeout(PROBE_TIMEOUT, async {
            let initialized = connection.initialize(client_version).await?;
            let mut params = json!({
                "cwd": std::env::temp_dir(),
                "mcpServers": [],
            });
            if let Some(meta) = &meta {
                params["_meta"] = meta.clone();
            }
            let response = connection.new_session(params).await?;
            if commands_rx.borrow().is_none() {
                let _ = timeout(COMMANDS_WAIT, async {
                    loop {
                        if commands_rx.borrow().is_some() {
                            break;
                        }
                        if commands_rx.changed().await.is_err() {
                            break;
                        }
                    }
                })
                .await;
            }
            let commands = commands_rx.borrow().clone().unwrap_or_default();
            Ok::<_, AgentsError>((initialized, response, commands))
        })
        .await;
        connection.close();
        let _ = terminate_process(pid, &mut child, &self.terminator).await;
        let _ = stderr_task.await;
        let (initialized, response, commands) = match outcome {
            Ok(result) => result?,
            Err(_) => return Err(AgentsError::acp("Агент не ответил за 90 секунд")),
        };
        let agent = initialized
            .get("agentInfo")
            .filter(|value| !value.is_null())
            .cloned();
        let load_session = initialized
            .pointer("/agentCapabilities/loadSession")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mcp_http = initialized
            .pointer("/agentCapabilities/mcpCapabilities/http")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let non_null = |key: &str| response.get(key).filter(|value| !value.is_null()).cloned();
        let options = AcpOptionsRecord {
            commands: Some(commands),
            config_options: non_null("configOptions"),
            modes: non_null("modes"),
            models: non_null("models"),
            agent,
            capabilities: Some(json!({
                "loadSession": load_session,
                "mcpHttp": mcp_http,
            })),
            launch: Some(launch_signature_for(config)),
            at: now_ms(),
        };
        let encoded = serde_json::to_string(&options)
            .map_err(|error| AgentsError::internal(error.to_string()))?;
        self.repository
            .write_agent_options(&config.id, &encoded, options.at)?;
        Ok(options)
    }

    /// Returns cached options when available and fresh; otherwise (or when
    /// `refresh` is true) runs an isolated probe and stores its result.
    pub async fn probe_agent_options(
        &self,
        agent_id: &str,
        refresh: bool,
        client_version: &str,
    ) -> AgentsResult<AcpOptionsRecord> {
        let config = self
            .configs
            .get_agent_config(agent_id)?
            .ok_or_else(|| AgentsError::not_found("Агент не найден"))?;
        if let Some(cached) = self.cached_agent_options(agent_id)? {
            if !refresh && cached.commands.is_some() {
                return Ok(cached);
            }
        }
        self.run_probe(&config, client_version).await
    }
}
