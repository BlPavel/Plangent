//! Direct reads and ACP argument updates through the settings facade.

use plangent_settings::models::SettingsError;
use plangent_settings::Settings;

use crate::models::{AgentRuntimeConfig, AgentsError, AgentsResult, UpstreamProxyConfig};

fn settings_error(error: SettingsError) -> AgentsError {
    match error {
        SettingsError::Validation { message } => AgentsError::Validation { message },
        SettingsError::NotFound { message } => AgentsError::NotFound { message },
        SettingsError::AgentNotConfigured { message } => AgentsError::Validation { message },
        SettingsError::Conflict { message } => AgentsError::Conflict { message },
        SettingsError::VaultUnavailable { message } => AgentsError::Proxy { message },
        SettingsError::Internal { message } => AgentsError::Internal { message },
    }
}

/// Reads the runtime configuration of a non-deleted agent from settings.
pub(crate) fn get_agent_config(
    settings: &Settings,
    agent_id: &str,
) -> AgentsResult<Option<AgentRuntimeConfig>> {
    let agent = settings.get_agent(agent_id).map_err(settings_error)?;
    Ok(agent.map(|agent| {
        let preset = Settings::preset_for_agent_id(&agent.id);
        AgentRuntimeConfig {
            id: agent.id,
            name: agent.name,
            acp_command: agent.acp_command,
            acp_args: agent.acp_args,
            env: agent.env,
            use_proxy: agent.use_proxy,
            command: agent.command,
            update_command: agent.update_command,
            model: agent.model,
            reasoning_effort: agent.reasoning_effort,
            preset_acp_command: preset.as_ref().map(|preset| preset.acp_command.clone()),
            preset_acp_args: preset.map(|preset| preset.acp_args).unwrap_or_default(),
        }
    }))
}

/// Persists updated ACP arguments after a pinned adapter update.
pub(crate) fn update_agent_acp_args(
    settings: &Settings,
    agent_id: &str,
    acp_args: Vec<String>,
) -> AgentsResult<()> {
    let updated = settings
        .persist_agent_acp_args(agent_id, acp_args)
        .map_err(settings_error)?;
    if updated.is_none() {
        return Err(AgentsError::not_found("Агент не найден"));
    }
    Ok(())
}

/// Reads the decrypted global upstream proxy configuration from settings.
pub(crate) fn get_proxy_connection(settings: &Settings) -> AgentsResult<UpstreamProxyConfig> {
    let connection = settings
        .agent_proxy_connection()
        .map_err(|error| match error {
            SettingsError::Validation { message } | SettingsError::VaultUnavailable { message } => {
                AgentsError::Proxy { message }
            }
            other => AgentsError::Internal {
                message: other.to_string(),
            },
        })?;
    Ok(UpstreamProxyConfig {
        url: connection.url,
        username: connection.username,
        password: connection.password,
        ca_cert_pem: connection.ca,
    })
}
