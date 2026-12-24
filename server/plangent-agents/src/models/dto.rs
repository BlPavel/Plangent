//! Cross-domain configuration, proxy and runtime request/result DTOs.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Agent configuration supplied to the runtime by the settings domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRuntimeConfig {
    /// Agent identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// ACP executable override; empty uses the preset command.
    pub acp_command: String,
    /// ACP arguments override.
    pub acp_args: Vec<String>,
    /// Agent-specific environment variables.
    pub env: BTreeMap<String, String>,
    /// Whether launches of this agent must use the global proxy.
    pub use_proxy: bool,
    /// Plain CLI command used for subscription limits.
    pub command: String,
    /// CLI update command.
    pub update_command: String,
    /// Default model reported by the adapter.
    pub model: String,
    /// Default reasoning effort reported by the adapter.
    pub reasoning_effort: String,
    /// Preset ACP command used when `acp_command` is empty.
    pub preset_acp_command: Option<String>,
    /// Preset ACP arguments used when `acp_command` is empty.
    pub preset_acp_args: Vec<String>,
}

/// Decrypted upstream proxy configuration kept inside the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamProxyConfig {
    /// Upstream proxy URL (`http`, `https`, `socks5` or `socks5h`).
    pub url: String,
    /// Optional proxy username.
    pub username: String,
    /// Optional proxy password.
    pub password: String,
    /// Optional additional PEM certificate authorities for an HTTPS proxy.
    pub ca_cert_pem: Option<String>,
}

/// Managed npm source of a missing agent CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInstallSpec {
    /// npm package spec (optionally with version).
    pub package: String,
    /// Command that was launched and is missing.
    pub command: String,
    /// Executable name provided by the package.
    pub bin: String,
}

/// Current availability of an agent CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCliStatus {
    /// Launch command.
    pub command: String,
    /// Executable name.
    pub bin: String,
    /// Whether the executable can be resolved.
    pub installed: bool,
    /// Whether Plangent knows a managed npm install source.
    pub installable: bool,
    /// Managed npm package spec, when installable.
    pub package: Option<String>,
    /// Installation state (`idle`, `installing`, `done`, `error`).
    pub state: String,
    /// Last installation failure, when any.
    pub error: Option<String>,
}

/// Result of updating an agent's CLI and pinned ACP adapter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentUpdateResult {
    /// CLI update result object, when an update command exists.
    pub cli: Option<Value>,
    /// Pinned adapter update result object, when an adapter is pinned.
    pub adapter: Option<Value>,
}

/// Subscription limits snapshot read from an agent CLI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentLimits {
    /// Agent identifier.
    pub agent_id: String,
    /// Timestamp of the cached value (milliseconds since Unix epoch).
    pub at: i64,
    /// Limit windows reported by the provider.
    pub windows: Vec<Value>,
    /// Read failure, when any.
    pub error: Option<String>,
}

/// Result of a proxy connectivity check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProxyCheck {
    /// Whether every target succeeded.
    pub ok: bool,
    /// Per-target results.
    pub results: Vec<ProxyCheckTarget>,
}

/// Result of checking one proxy target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyCheckTarget {
    /// Target host name.
    pub host: String,
    /// Whether the tunnel could be established.
    pub ok: bool,
    /// Failure message without credentials.
    pub error: Option<String>,
}

/// Cached ACP options reported by an adapter probe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcpOptionsRecord {
    /// Available commands.
    pub commands: Option<Vec<Value>>,
    /// Config options reported by `session/new`.
    pub config_options: Option<Value>,
    /// Modes reported by `session/new`.
    pub modes: Option<Value>,
    /// Models reported by `session/new`.
    pub models: Option<Value>,
    /// Agent info reported by `initialize`.
    pub agent: Option<Value>,
    /// Capabilities reported by `initialize`.
    pub capabilities: Option<Value>,
    /// Launch command that produced the options.
    pub launch: Option<String>,
    /// Timestamp (milliseconds since Unix epoch).
    pub at: i64,
}

/// Parameters of an isolated one-shot ACP launch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OneShotRequest {
    /// Agent to launch.
    pub agent_id: String,
    /// Working directory.
    pub cwd: PathBuf,
    /// Extra environment layers.
    pub extra_env: BTreeMap<String, String>,
    /// Prompt text.
    pub prompt: String,
    /// Optional model override.
    pub model: Option<String>,
    /// Optional effort override.
    pub effort: Option<String>,
    /// Optional timeout in milliseconds.
    pub timeout_ms: Option<u64>,
    /// Client version reported during ACP initialization.
    pub client_version: String,
}

/// Host-computed idle timing policy for a live session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionIdlePolicy {
    /// Idle timeout in milliseconds while no finished-work timestamp is present.
    pub idle_timeout_ms: i64,
    /// Idle timeout in milliseconds once `metadata.workFinishedAt` is recorded.
    pub work_finished_idle_timeout_ms: i64,
}

impl Default for SessionIdlePolicy {
    fn default() -> Self {
        Self {
            idle_timeout_ms: 5 * 60_000,
            work_finished_idle_timeout_ms: 5 * 60_000,
        }
    }
}

fn default_turn_end_status() -> String {
    "ready".to_string()
}

/// Launch parameters prepared by the caller for a session turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnLaunchContext {
    /// Working directory for the adapter process.
    pub cwd: PathBuf,
    /// Extra environment variables layered above host and agent variables.
    pub extra_env: BTreeMap<String, String>,
    /// MCP servers passed to the ACP session.
    pub mcp_servers: Vec<Value>,
    /// Local native-tool hook endpoint URL.
    pub native_tool_hook_url: Option<String>,
    /// Bearer token for the native-tool hook endpoint.
    pub native_tool_bearer_token: Option<String>,
    /// File globs forwarded as deny rules.
    pub deny_file_globs: Vec<String>,
    /// Content blocks of the prompt (developer message persisted in the user event).
    pub content_blocks: Vec<Value>,
    /// Optional expanded prompt blocks sent to the adapter while the persisted
    /// user event keeps `content_blocks` (briefings and context wrappers).
    #[serde(default)]
    pub prompt_blocks: Option<Vec<Value>>,
    /// Whether Git actions are approved for this turn.
    pub git_for_turn: bool,
    /// Whether the turn runs in discussion mode (mapped to the adapter's
    /// plan/read-only mode without knowing the application role).
    #[serde(default)]
    pub discuss: bool,
    /// Whether inherited read-only/plan/discuss mode preferences must be
    /// ignored for editing permissions (computed by the caller from its
    /// policy, without role knowledge inside this crate).
    #[serde(default)]
    pub ignore_readonly_preferred_mode: bool,
    /// Whether the user event of this turn carried a hidden role briefing.
    #[serde(default)]
    pub briefing: bool,
    /// Idle timing policy computed by the caller for this session.
    #[serde(default)]
    pub idle_policy: SessionIdlePolicy,
    /// Status to persist when a turn ends while the session still reports
    /// `thinking`. Computed by the caller from its domain policy.
    #[serde(default = "default_turn_end_status")]
    pub turn_end_status: String,
    /// Reason paired with `turn_end_status`.
    #[serde(default)]
    pub turn_end_reason: String,
    /// Whether adapter `session_info_update` titles may rename this session.
    #[serde(default)]
    pub auto_title: bool,
    /// Client version reported during ACP initialization.
    pub client_version: String,
}

/// Summary of a live (or newly started) adapter session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveSessionInfo {
    /// OS process id of the adapter process.
    pub pid: u32,
    /// ACP session id reported by the adapter, when known.
    pub acp_session_id: Option<String>,
}

/// Result of a prompt attempt passed to the host follow-up planner.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowUpQuery {
    /// ACP stop reason of a successful prompt response.
    pub stop_reason: Option<String>,
    /// Error message of a failed prompt attempt.
    pub error: Option<String>,
}

/// Decision returned by the host after one prompt attempt inside a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum FollowUpDirective {
    /// Finish the turn with the current result.
    None,
    /// Send one internal follow-up prompt inside the same Plangent turn.
    Prompt {
        /// Content blocks of the internal follow-up prompt.
        content_blocks: Vec<Value>,
    },
    /// Finish the turn and append a notice event.
    Notice {
        /// Notice text.
        text: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn runtime_config_and_upstream_proxy_round_trip_through_json() {
        let config = AgentRuntimeConfig {
            id: "agent-codex".to_string(),
            name: "Codex".to_string(),
            acp_command: "npx".to_string(),
            acp_args: vec!["--yes".to_string(), "codex@1.0".to_string()],
            env: BTreeMap::from([("TOKEN".to_string(), "value".to_string())]),
            use_proxy: true,
            command: "codex".to_string(),
            update_command: "npm install -g @openai/codex@latest".to_string(),
            model: "gpt-5".to_string(),
            reasoning_effort: "high".to_string(),
            preset_acp_command: Some("npx".to_string()),
            preset_acp_args: vec!["--yes".to_string()],
        };
        let json = serde_json::to_string(&config).expect("serialize config");
        let restored: AgentRuntimeConfig = serde_json::from_str(&json).expect("deserialize config");
        assert_eq!(restored, config);

        let value = serde_json::to_value(&config).expect("value");
        assert_eq!(value["use_proxy"], json!(true));
        assert_eq!(value["acp_args"][1], json!("codex@1.0"));

        let proxy = UpstreamProxyConfig {
            url: "socks5h://proxy.company:1080".to_string(),
            username: "employee".to_string(),
            password: "private".to_string(),
            ca_cert_pem: Some("-----BEGIN CERTIFICATE-----\n...".to_string()),
        };
        let value = serde_json::to_value(&proxy).expect("proxy value");
        assert_eq!(value["url"], json!("socks5h://proxy.company:1080"));
        assert_eq!(
            value["ca_cert_pem"],
            json!("-----BEGIN CERTIFICATE-----\n...")
        );
        let restored: UpstreamProxyConfig =
            serde_json::from_value(value).expect("deserialize proxy");
        assert_eq!(restored, proxy);
    }

    #[test]
    fn proxy_check_and_cli_dtos_serialize_optional_fields() {
        let check = AgentProxyCheck {
            ok: false,
            results: vec![
                ProxyCheckTarget {
                    host: "api.openai.com".to_string(),
                    ok: true,
                    error: None,
                },
                ProxyCheckTarget {
                    host: "api.anthropic.com".to_string(),
                    ok: false,
                    error: Some("denied".to_string()),
                },
            ],
        };
        let value = serde_json::to_value(&check).expect("check value");
        assert_eq!(value["ok"], json!(false));
        assert_eq!(value["results"][0]["error"], Value::Null);
        assert_eq!(value["results"][1]["host"], json!("api.anthropic.com"));

        let status = AgentCliStatus {
            command: "codex".to_string(),
            bin: "codex".to_string(),
            installed: false,
            installable: true,
            package: Some("@openai/codex@latest".to_string()),
            state: "idle".to_string(),
            error: None,
        };
        let restored: AgentCliStatus =
            serde_json::from_str(&serde_json::to_string(&status).expect("serialize status"))
                .expect("deserialize status");
        assert_eq!(restored, status);
    }

    #[test]
    fn launch_and_one_shot_requests_serialize_paths_and_blocks() {
        let context = TurnLaunchContext {
            cwd: PathBuf::from("/tmp/workspace"),
            extra_env: BTreeMap::from([("PROJECT".to_string(), "1".to_string())]),
            mcp_servers: vec![json!({"name": "plangent"})],
            native_tool_hook_url: Some("http://127.0.0.1:9000/mcp/native-tool".to_string()),
            native_tool_bearer_token: Some("token".to_string()),
            deny_file_globs: vec!["**/.env".to_string()],
            content_blocks: vec![json!({"type": "text", "text": "hello"})],
            prompt_blocks: Some(vec![json!({"type": "text", "text": "expanded"})]),
            git_for_turn: true,
            discuss: false,
            ignore_readonly_preferred_mode: false,
            briefing: true,
            idle_policy: SessionIdlePolicy {
                idle_timeout_ms: 300_000,
                work_finished_idle_timeout_ms: 60_000,
            },
            turn_end_status: "waiting".to_string(),
            turn_end_reason: "Агент остановился без отчёта".to_string(),
            auto_title: true,
            client_version: "1.2.3".to_string(),
        };
        let value = serde_json::to_value(&context).expect("context value");
        assert_eq!(value["cwd"], json!(Path::new("/tmp/workspace")));
        assert_eq!(value["content_blocks"][0]["type"], json!("text"));
        assert_eq!(
            value["idle_policy"]["work_finished_idle_timeout_ms"],
            json!(60_000)
        );
        assert_eq!(value["turn_end_status"], json!("waiting"));
        assert_eq!(value["auto_title"], json!(true));
        let restored: TurnLaunchContext =
            serde_json::from_value(value).expect("deserialize context");
        assert_eq!(restored, context);

        let request = OneShotRequest {
            agent_id: "agent-claude".to_string(),
            cwd: PathBuf::from("/tmp"),
            extra_env: BTreeMap::new(),
            prompt: "Summarize".to_string(),
            model: Some("claude".to_string()),
            effort: None,
            timeout_ms: Some(5_000),
            client_version: "1.0.0".to_string(),
        };
        let restored: OneShotRequest =
            serde_json::from_value(serde_json::to_value(&request).expect("request value"))
                .expect("deserialize request");
        assert_eq!(restored, request);

        let options = AcpOptionsRecord {
            commands: Some(vec![json!({"name": "help", "description": "Help"})]),
            config_options: Some(json!([])),
            modes: Some(json!({"currentModeId": "ask"})),
            models: None,
            agent: Some(json!({"name": "Codex"})),
            capabilities: Some(json!({"loadSession": true})),
            launch: Some("npx --yes codex".to_string()),
            at: 42,
        };
        let restored: AcpOptionsRecord =
            serde_json::from_value(serde_json::to_value(&options).expect("options value"))
                .expect("deserialize options");
        assert_eq!(restored, options);
    }

    #[test]
    fn update_and_limits_dtos_keep_empty_results_nullable() {
        let updated = AgentUpdateResult {
            cli: Some(json!({"ok": true, "output": "done"})),
            adapter: None,
        };
        let value = serde_json::to_value(&updated).expect("update value");
        assert_eq!(value["cli"]["ok"], json!(true));
        assert_eq!(value["adapter"], Value::Null);

        let limits = AgentLimits {
            agent_id: "agent-claude".to_string(),
            at: 100,
            windows: vec![json!({"id": "session", "percent": 25})],
            error: Some("not authorized".to_string()),
        };
        let restored: AgentLimits =
            serde_json::from_str(&serde_json::to_string(&limits).expect("serialize limits"))
                .expect("deserialize limits");
        assert_eq!(restored, limits);
        let _ = AgentInstallSpec {
            package: "pkg@1.0.0".to_string(),
            command: "pkg".to_string(),
            bin: "pkg".to_string(),
        };
    }
}
