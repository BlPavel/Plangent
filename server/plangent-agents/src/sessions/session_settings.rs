//! Role-independent session setting selection and Claude programmatic
//! settings.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::models::AgentRuntimeConfig;
use crate::proxy::enforce_agent_proxy;

use super::hooks::uses_claude_adapter;
use super::session_modes::select_session_mode;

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

fn claude_rule_path(pattern: &str) -> String {
    let trimmed = pattern.trim();
    let bytes = trimmed.as_bytes();
    let absolute = trimmed.starts_with('~')
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || trimmed.starts_with(".\\")
        || trimmed.starts_with("..\\")
        || trimmed == "."
        || trimmed == ".."
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'/' || bytes[2] == b'\\'));
    if absolute {
        trimmed.to_string()
    } else {
        format!("./{trimmed}")
    }
}

fn claude_denied_paths(globs: &[String]) -> Vec<String> {
    let mut result = Vec::new();
    for pattern in globs {
        if pattern.trim().is_empty() {
            continue;
        }
        let path = claude_rule_path(pattern);
        for entry in [format!("Read({path})"), format!("Edit({path})")] {
            if !result.contains(&entry) {
                result.push(entry);
            }
        }
    }
    result
}

/// Session-only settings forwarded by `claude-agent-acp` to the Claude SDK.
///
/// Non-Claude adapters receive an empty object. `deny_file_globs` become
/// Claude SDK read/edit deny rules; when `native_hook_command` is installed it
/// is the single PreToolUse approval gate and the SDK `ask` fallback is omitted.
pub fn agent_session_settings(
    config: &AgentRuntimeConfig,
    env: &BTreeMap<String, String>,
    deny_file_globs: &[String],
    native_hook_command: Option<&str>,
) -> Value {
    if !uses_claude_adapter(config) {
        return json!({});
    }
    let deny = claude_denied_paths(deny_file_globs);
    let mut permissions = Map::new();
    if native_hook_command.is_none() {
        permissions.insert(
            "ask".to_string(),
            Value::Array(
                CLAUDE_MEDIATED_TOOLS
                    .iter()
                    .map(|tool| Value::String((*tool).to_string()))
                    .collect(),
            ),
        );
    }
    if !deny.is_empty() {
        permissions.insert(
            "deny".to_string(),
            Value::Array(deny.into_iter().map(Value::String).collect()),
        );
    }
    let mut settings = Map::new();
    settings.insert(
        "attribution".to_string(),
        json!({"commit": "", "pr": "", "sessionUrl": false}),
    );
    settings.insert("includeCoAuthoredBy".to_string(), Value::Bool(false));
    settings.insert("permissions".to_string(), Value::Object(permissions));
    if let Some(command) = native_hook_command {
        settings.insert(
            "hooks".to_string(),
            json!({
                "PreToolUse": [{
                    "matcher": ".*",
                    "hooks": [{
                        "type": "command",
                        "command": command,
                        "timeout": 600
                    }]
                }]
            }),
        );
    }
    if config.use_proxy {
        if let Some(proxy) = env
            .get("HTTPS_PROXY")
            .map(String::as_str)
            .filter(|value| !value.is_empty())
        {
            if let Ok(value) = serde_json::to_value(enforce_agent_proxy(&BTreeMap::new(), proxy)) {
                settings.insert("env".to_string(), value);
            }
        }
    }
    json!({
        "_meta": {
            "claudeCode": {
                "options": {
                    "settings": Value::Object(settings),
                    "allowDangerouslySkipPermissions": false
                }
            }
        }
    })
}

/// Inputs for choosing mode, model, reasoning effort and other config options
/// when a session starts or restarts.
#[derive(Debug, Clone, Default)]
pub struct SessionSelectionInput {
    /// Permission policy (`ask`, `read-only`, `allow-edits`, `allow-all`).
    pub policy: String,
    /// Discussion flag computed by the caller.
    pub discuss: bool,
    /// Ignore inherited read-only/plan/discuss mode preferences.
    pub ignore_readonly_preferred_mode: bool,
    /// Stored explicit mode preference, if any.
    pub preferred_mode: Option<String>,
    /// Mode ids offered by the adapter.
    pub modes: Vec<String>,
    /// Session model.
    pub session_model: String,
    /// Model values offered by the adapter; empty means anything is allowed.
    pub models: Vec<String>,
    /// Session-specific reasoning effort metadata.
    pub session_reasoning_effort: String,
    /// Agent default reasoning effort.
    pub agent_reasoning_effort: String,
    /// Stored preferred config option values.
    pub preferred_config: BTreeMap<String, String>,
    /// Config option id of the reasoning effort selector, when offered.
    pub effort_config_id: Option<String>,
    /// Reasoning effort values offered by the adapter.
    pub effort_options: Vec<String>,
    /// Raw `configOptions` list returned by the adapter.
    pub config_options: Vec<Value>,
}

/// Chosen settings for a starting/restarted session.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionSelection {
    /// Mode to apply, when any.
    pub mode: Option<String>,
    /// Model to apply, when the adapter still offers it.
    pub model: Option<String>,
    /// Notice shown when the saved model is no longer offered.
    pub model_notice: Option<String>,
    /// Preferred config map after filling in the offered reasoning effort.
    pub preferred_config: BTreeMap<String, String>,
    /// Config options to apply to the adapter in stable order.
    pub config_updates: Vec<(String, String)>,
}

fn option_category(option: &Value) -> Option<&str> {
    option.get("category").and_then(Value::as_str)
}

fn option_id(option: &Value) -> Option<&str> {
    option.get("id").and_then(Value::as_str)
}

fn offered_values(option: &Value) -> Vec<String> {
    let mut values = Vec::new();
    let Some(entries) = option.get("options").and_then(Value::as_array) else {
        return values;
    };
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
    values
}

/// Returns the offered values of a config option selected by `predicate`.
pub fn offered_config_values(
    config_options: &[Value],
    predicate: impl Fn(&Value) -> bool,
) -> Vec<String> {
    config_options
        .iter()
        .find(|option| predicate(option))
        .map(offered_values)
        .unwrap_or_default()
}

/// Whether a config option is the mode selector.
pub fn is_mode_option(option: &Value) -> bool {
    option.get("category").and_then(Value::as_str) == Some("mode")
        || option.get("id").and_then(Value::as_str) == Some("mode")
}

/// Whether a config option is the model selector.
pub fn is_model_option(option: &Value) -> bool {
    option.get("category").and_then(Value::as_str) == Some("model")
}

/// Whether a config option is the reasoning effort selector.
pub fn is_effort_option(option: &Value) -> bool {
    option.get("category").and_then(Value::as_str) == Some("thought_level")
}

/// Available mode ids from `configOptions` (preferred) or `modes`.
pub fn available_mode_ids(config_options: &Value, modes: &Value) -> Vec<String> {
    if let Some(options) = config_options.as_array() {
        let configured = offered_config_values(options, is_mode_option);
        if !configured.is_empty() {
            return configured;
        }
    }
    modes
        .get("availableModes")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.get("id").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Selects all settings to apply when a session starts.
pub fn select_session_settings(input: &SessionSelectionInput) -> SessionSelection {
    let mode = select_session_mode(
        &input.modes,
        &input.policy,
        input.preferred_mode.as_deref(),
        input.discuss,
        input.ignore_readonly_preferred_mode,
    );
    let (model, model_notice) = if input.session_model.is_empty() {
        (None, None)
    } else if input.models.is_empty()
        || input
            .models
            .iter()
            .any(|value| value == &input.session_model)
    {
        (Some(input.session_model.clone()), None)
    } else {
        (
            None,
            Some(format!(
                "Агент больше не предлагает модель «{}», используется его модель по умолчанию.",
                input.session_model
            )),
        )
    };
    let mut preferred_config = input.preferred_config.clone();
    let effort = if input.session_reasoning_effort.is_empty() {
        input.agent_reasoning_effort.as_str()
    } else {
        input.session_reasoning_effort.as_str()
    };
    if let Some(config_id) = input.effort_config_id.as_deref() {
        if !effort.is_empty()
            && input.effort_options.iter().any(|value| value == effort)
            && !preferred_config.contains_key(config_id)
        {
            preferred_config.insert(config_id.to_string(), effort.to_string());
        }
    }
    let config_updates = preferred_config
        .iter()
        .filter_map(|(config_id, value)| {
            let option = input.config_options.iter().find(|option| {
                option_id(option) == Some(config_id.as_str())
                    && option_category(option) != Some("model")
                    && option_category(option) != Some("mode")
            });
            option.map(|_| (config_id.clone(), value.clone()))
        })
        .collect();
    SessionSelection {
        mode,
        model,
        model_notice,
        preferred_config,
        config_updates,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AgentRuntimeConfig;

    fn config(id: &str, command: &str, acp_command: &str, args: &[&str]) -> AgentRuntimeConfig {
        AgentRuntimeConfig {
            id: id.to_string(),
            name: id.to_string(),
            acp_command: acp_command.to_string(),
            acp_args: args.iter().map(|value| (*value).to_string()).collect(),
            env: BTreeMap::new(),
            use_proxy: false,
            command: command.to_string(),
            update_command: String::new(),
            model: String::new(),
            reasoning_effort: String::new(),
            preset_acp_command: None,
            preset_acp_args: Vec::new(),
        }
    }

    #[test]
    fn claude_sessions_disable_attribution_and_bypass() {
        let base_args: Vec<&str> = Vec::new();
        for agent in [
            config("agent-claude", "node", "npx", &[]),
            config("custom", "claude", "npx", &[]),
            config(
                "custom",
                "node",
                "npx",
                &["@agentclientprotocol/claude-agent-acp@0.84.0"],
            ),
        ] {
            let value = agent_session_settings(&agent, &BTreeMap::new(), &[], None);
            let options = &value["_meta"]["claudeCode"]["options"];
            assert_eq!(
                options["settings"]["attribution"],
                json!({"commit": "", "pr": "", "sessionUrl": false})
            );
            assert_eq!(options["settings"]["includeCoAuthoredBy"], json!(false));
            assert_eq!(options["allowDangerouslySkipPermissions"], json!(false));
        }
        let other = config("custom", "node", "npx", &base_args);
        assert_eq!(
            agent_session_settings(&other, &BTreeMap::new(), &[], None),
            json!({})
        );
    }

    #[test]
    fn claude_programmatic_settings_pin_proxy_without_unrelated_secrets() {
        let mut agent = config("agent-claude", "claude", "", &[]);
        agent.use_proxy = true;
        let mut env = BTreeMap::new();
        env.insert("HTTPS_PROXY".to_string(), "http://local:123".to_string());
        env.insert("https_proxy".to_string(), "http://local:123".to_string());
        env.insert("NO_PROXY".to_string(), "localhost".to_string());
        env.insert("OPENAI_API_KEY".to_string(), "private".to_string());
        let value = agent_session_settings(&agent, &env, &[], None);
        let proxy_env = &value["_meta"]["claudeCode"]["options"]["settings"]["env"];
        assert_eq!(proxy_env["HTTPS_PROXY"], json!("http://local:123"));
        assert_eq!(proxy_env["https_proxy"], json!("http://local:123"));
        assert_eq!(proxy_env["NO_PROXY"], json!("127.0.0.1,localhost,::1"));
        assert!(proxy_env.get("OPENAI_API_KEY").is_none());
        agent.use_proxy = false;
        let disabled = agent_session_settings(&agent, &env, &[], None);
        assert!(disabled["_meta"]["claudeCode"]["options"]["settings"]
            .get("env")
            .is_none());
    }

    #[test]
    fn claude_file_denies_and_hook_gate_are_forwarded() {
        let claude = config(
            "custom",
            "node",
            "npx",
            &["@agentclientprotocol/claude-agent-acp@0.108.0"],
        );
        let globs = vec![".env".to_string(), "migrations/**".to_string()];
        let value = agent_session_settings(&claude, &BTreeMap::new(), &globs, None);
        let permissions = &value["_meta"]["claudeCode"]["options"]["settings"]["permissions"];
        assert_eq!(
            permissions["deny"],
            json!([
                "Read(./.env)",
                "Edit(./.env)",
                "Read(./migrations/**)",
                "Edit(./migrations/**)"
            ])
        );
        let ask = permissions["ask"].as_array().expect("ask tools");
        for name in [
            "Read",
            "Glob",
            "Grep",
            "Edit",
            "Write",
            "Bash",
            "PowerShell",
        ] {
            assert!(ask.iter().any(|entry| entry == name), "{name}");
        }
        let hooked =
            agent_session_settings(&claude, &BTreeMap::new(), &globs, Some("node \"hook.cjs\""));
        let settings = &hooked["_meta"]["claudeCode"]["options"]["settings"];
        assert!(settings["permissions"].get("ask").is_none());
        assert_eq!(settings["hooks"]["PreToolUse"][0]["matcher"], json!(".*"));
        assert_eq!(
            settings["hooks"]["PreToolUse"][0]["hooks"][0],
            json!({"type": "command", "command": "node \"hook.cjs\"", "timeout": 600})
        );
        let other = config("custom", "node", "/usr/bin/node", &["mock-agent.mjs"]);
        assert_eq!(
            agent_session_settings(&other, &BTreeMap::new(), &globs, None),
            json!({})
        );
    }

    #[test]
    fn selection_resets_stale_readonly_preference_for_ignore_flag() {
        let input = SessionSelectionInput {
            policy: "allow-edits".to_string(),
            discuss: true,
            ignore_readonly_preferred_mode: true,
            preferred_mode: Some("read-only".to_string()),
            modes: vec![
                "read-only".to_string(),
                "workspace-write".to_string(),
                "agent-full-access".to_string(),
            ],
            ..SessionSelectionInput::default()
        };
        assert_eq!(
            select_session_settings(&input).mode.as_deref(),
            Some("workspace-write")
        );
        let mut explicit = input.clone();
        explicit.ignore_readonly_preferred_mode = false;
        explicit.discuss = false;
        assert_eq!(
            select_session_settings(&explicit).mode.as_deref(),
            Some("read-only")
        );
    }

    #[test]
    fn selection_picks_model_effort_and_preferred_config() {
        let input = SessionSelectionInput {
            policy: "ask".to_string(),
            modes: vec!["default".to_string(), "read-only".to_string()],
            session_model: "gpt-5".to_string(),
            models: vec!["gpt-5".to_string(), "gpt-5-mini".to_string()],
            session_reasoning_effort: String::new(),
            agent_reasoning_effort: "high".to_string(),
            preferred_config: BTreeMap::from([("temperature".to_string(), "1".to_string())]),
            effort_config_id: Some("effort".to_string()),
            effort_options: vec!["low".to_string(), "high".to_string()],
            config_options: vec![
                json!({"id": "effort", "category": "thought_level", "options": [{"value": "low"}, {"value": "high"}]}),
                json!({"id": "temperature", "category": "other"}),
                json!({"id": "model", "category": "model"}),
            ],
            ..SessionSelectionInput::default()
        };
        let selected = select_session_settings(&input);
        assert_eq!(selected.mode.as_deref(), Some("default"));
        assert_eq!(selected.model.as_deref(), Some("gpt-5"));
        assert_eq!(selected.model_notice, None);
        assert_eq!(
            selected.preferred_config.get("effort").map(String::as_str),
            Some("high")
        );
        assert_eq!(
            selected.config_updates,
            vec![
                ("effort".to_string(), "high".to_string()),
                ("temperature".to_string(), "1".to_string())
            ]
        );

        let stale_model = SessionSelectionInput {
            session_model: "removed".to_string(),
            models: vec!["gpt-5".to_string()],
            ..input
        };
        let selected = select_session_settings(&stale_model);
        assert_eq!(selected.model, None);
        assert!(selected.model_notice.expect("notice").contains("removed"));
    }
}
