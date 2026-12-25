//! Agent launch command resolution and effective environment building.
//!
//! `LaunchEnv` is the shared entry point for probes, one-shot launches, CLI
//! management and subscription limits: it validates the configured proxy,
//! starts/reads the loopback gateway URL and applies the full environment
//! resolver from the proxy domain.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use plangent_settings::Settings;
use serde::Serialize;

use crate::models::{AgentRuntimeConfig, AgentsResult};
use crate::proxy::{resolved_agent_env, ProxyGateway, ResolvedAgentEnvRequest};
use crate::settings::get_proxy_connection;

/// Returns the command and arguments an agent launches with.
///
/// Seeded agents have an empty `acp_command` and fall back to the preset
/// command and arguments carried in their runtime configuration.
pub fn launch_command_for(config: &AgentRuntimeConfig) -> (String, Vec<String>) {
    if !config.acp_command.is_empty() {
        (config.acp_command.clone(), config.acp_args.clone())
    } else {
        (
            config.preset_acp_command.clone().unwrap_or_default(),
            config.preset_acp_args.clone(),
        )
    }
}

#[derive(Serialize)]
struct LaunchSignature<'a> {
    command: &'a str,
    args: &'a [String],
}

/// Stable signature of an effective launched command; cached ACP options are
/// only valid while this signature matches. The shape matches the Node.js
/// `JSON.stringify({ command, args })` cache marker.
pub fn launch_signature(command: &str, args: &[String]) -> String {
    serde_json::to_string(&LaunchSignature { command, args }).unwrap_or_default()
}

/// Signature of the configured (not yet adapter-resolved) launch command.
pub fn launch_signature_for(config: &AgentRuntimeConfig) -> String {
    let (command, args) = launch_command_for(config);
    launch_signature(&command, &args)
}

/// Shared environment resolver for agent processes.
#[derive(Clone)]
pub struct LaunchEnv {
    gateway: ProxyGateway,
    settings: Arc<Settings>,
    base_env: BTreeMap<String, String>,
    data_dir: PathBuf,
}

impl LaunchEnv {
    /// Creates a resolver over the host environment map and data directory.
    pub fn new(
        gateway: ProxyGateway,
        settings: Arc<Settings>,
        base_env: BTreeMap<String, String>,
        data_dir: PathBuf,
    ) -> Self {
        Self {
            gateway,
            settings,
            base_env,
            data_dir,
        }
    }

    /// Host environment used as the first layer.
    pub fn base_env(&self) -> &BTreeMap<String, String> {
        &self.base_env
    }

    /// Plangent data directory (contains `agent-cli/`, `adapters/` and `antigravity/`).
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Proxy gateway shared with the agents facade.
    pub fn gateway(&self) -> &ProxyGateway {
        &self.gateway
    }

    /// Resolves the complete effective environment for one agent launch.
    ///
    /// When `use_proxy` is active the upstream proxy configuration is fetched
    /// through `plangent-settings` first so a missing/unreadable secret blocks
    /// the launch instead of connecting directly. The gateway receives that
    /// saved configuration before the local URL is used, so a proxy persisted
    /// before an application restart does not stay empty.
    pub async fn resolve(
        &self,
        config: &AgentRuntimeConfig,
        extra_env: &BTreeMap<String, String>,
    ) -> AgentsResult<BTreeMap<String, String>> {
        let (acp_command, acp_args) = launch_command_for(config);
        let local_proxy_url = if config.use_proxy {
            let connection = get_proxy_connection(self.settings.as_ref())?;
            self.gateway.ensure_configured(connection);
            Some(self.gateway.local_proxy_url().await?)
        } else {
            None
        };
        let request = ResolvedAgentEnvRequest {
            base: &self.base_env,
            agent_id: &config.id,
            agent_env: &config.env,
            use_proxy: config.use_proxy,
            command: &config.command,
            acp_command: &acp_command,
            acp_args: &acp_args,
            extra_env,
            local_proxy_url: local_proxy_url.as_deref(),
            data_dir: Some(&self.data_dir),
        };
        resolved_agent_env(&request)
    }
}
