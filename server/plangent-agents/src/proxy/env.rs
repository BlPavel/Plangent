//! Agent environment resolution and proxy enforcement.
//!
//! The resolver layers host, agent and project/workspace variables, removes
//! developer-only UI tokens, prepends the managed `data/agent-cli` bins to
//! `PATH`, and — for proxied agents — replaces inherited proxy routes with the
//! temporary loopback gateway URL without mutating any caller-owned map.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::models::{AgentsError, AgentsResult};

const PROXY_KEYS: [&str; 11] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "WS_PROXY",
    "WSS_PROXY",
    "GLOBAL_AGENT_HTTP_PROXY",
    "GLOBAL_AGENT_HTTPS_PROXY",
    "CLAUDE_CODE_HTTP_PROXY",
    "CLAUDE_CODE_HTTPS_PROXY",
    "npm_config_proxy",
    "npm_config_https_proxy",
];

const NO_PROXY_KEYS: [&str; 3] = ["NO_PROXY", "GLOBAL_AGENT_NO_PROXY", "npm_config_noproxy"];

const PROXY_BYPASS: &str = "127.0.0.1,localhost,::1";

/// Merges environment layers in order, removes developer UI tokens and
/// ensures loopback hosts are present in both `NO_PROXY` and `no_proxy`.
pub fn agent_env(layers: &[&BTreeMap<String, String>]) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for layer in layers {
        for (key, value) in *layer {
            env.insert(key.clone(), value.clone());
        }
    }
    env.remove("PLANGENT_UI_TOKEN");
    env.remove("VITE_PLANGENT_UI_TOKEN");

    let mut entries: Vec<String> = Vec::new();
    for key in ["NO_PROXY", "no_proxy"] {
        if let Some(value) = env.get(key) {
            for part in value.split(',') {
                let trimmed = part.trim();
                if !trimmed.is_empty() && !entries.iter().any(|entry| entry == trimmed) {
                    entries.push(trimmed.to_string());
                }
            }
        }
    }
    for loopback in ["127.0.0.1", "localhost"] {
        if !entries.iter().any(|entry| entry == loopback) {
            entries.push(loopback.to_string());
        }
    }
    let no_proxy = entries.join(",");
    env.insert("NO_PROXY".to_string(), no_proxy.clone());
    env.insert("no_proxy".to_string(), no_proxy);
    env
}

/// Forces every proxy-related variable (all case variants) to the local
/// gateway URL and resets bypass lists to loopback only.
pub fn enforce_agent_proxy(
    env: &BTreeMap<String, String>,
    local_url: &str,
) -> BTreeMap<String, String> {
    let mut result = env.clone();
    for key in PROXY_KEYS {
        for variant in [key.to_string(), key.to_lowercase(), key.to_uppercase()] {
            result.insert(variant, local_url.to_string());
        }
    }
    for key in NO_PROXY_KEYS {
        for variant in [key.to_string(), key.to_lowercase(), key.to_uppercase()] {
            result.insert(variant, PROXY_BYPASS.to_string());
        }
    }
    for (key, value) in [
        ("NODE_USE_ENV_PROXY", "1"),
        ("CLAUDE_CODE_PROXY_RESOLVES_HOSTS", "1"),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
        ("DISABLE_TELEMETRY", "1"),
        ("DISABLE_ERROR_REPORTING", "1"),
    ] {
        result.insert(key.to_string(), value.to_string());
    }
    result
}

/// Rewrites Codex's session config so explicit proxy routing wins over
/// system-proxy/PAC opt-ins while preserving unrelated settings.
pub fn codex_proxy_config(value: Option<&str>) -> AgentsResult<String> {
    let mut settings = match value.filter(|text| !text.trim().is_empty()) {
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map)) => map,
            _ => {
                return Err(AgentsError::validation(
                    "CODEX_CONFIG должен быть JSON-объектом",
                ));
            }
        },
        None => Map::new(),
    };
    let mut features = match settings.remove("features") {
        Some(Value::Object(map)) => map,
        Some(_) => {
            return Err(AgentsError::validation(
                "CODEX_CONFIG.features должен быть JSON-объектом",
            ));
        }
        None => Map::new(),
    };
    features.insert("respect_system_proxy".to_string(), Value::Bool(false));
    features.insert("system_proxy_fallback".to_string(), Value::Bool(false));
    settings.insert("features".to_string(), Value::Object(features));
    settings.insert(
        "features.respect_system_proxy".to_string(),
        Value::Bool(false),
    );
    settings.insert(
        "features.system_proxy_fallback".to_string(),
        Value::Bool(false),
    );
    serde_json::to_string(&Value::Object(settings))
        .map_err(|error| AgentsError::internal(error.to_string()))
}

/// Computes managed CLI bin directories for a platform (`win32` uses the
/// npm prefix directly plus its `bin` folder; POSIX uses `bin`).
pub fn cli_bin_dirs(base: &Path, windows: bool) -> Vec<PathBuf> {
    if windows {
        vec![base.to_path_buf(), base.join("bin")]
    } else {
        vec![base.join("bin")]
    }
}

/// Prepends the managed `data/agent-cli` directories to a PATH string,
/// removing duplicates while preserving the order of existing entries.
pub fn agent_cli_path(current: &str, data_dir: &Path) -> String {
    let base = data_dir.join("agent-cli");
    let mut paths = cli_bin_dirs(&base, cfg!(windows));
    for path in std::env::split_paths(current) {
        if !path.as_os_str().is_empty() && !paths.contains(&path) {
            paths.push(path);
        }
    }
    std::env::join_paths(&paths)
        .map(|joined| joined.to_string_lossy().into_owned())
        .unwrap_or_else(|_| current.to_string())
}

fn apply_agent_cli_path(env: &mut BTreeMap<String, String>, data_dir: &Path) {
    let keys: Vec<String> = env
        .keys()
        .filter(|key| key.eq_ignore_ascii_case("PATH"))
        .cloned()
        .collect();
    if keys.is_empty() {
        env.insert("PATH".to_string(), agent_cli_path("", data_dir));
        return;
    }
    for key in keys {
        let current = env.get(&key).cloned().unwrap_or_default();
        let next = agent_cli_path(&current, data_dir);
        env.insert(key, next);
    }
}

fn contains_codex_hint(
    agent_id: &str,
    command: &str,
    acp_command: &str,
    acp_args: &[String],
) -> bool {
    let mut parts = vec![agent_id, command, acp_command];
    parts.extend(acp_args.iter().map(String::as_str));
    parts.join(" ").to_lowercase().contains("codex")
}

/// Inputs required to resolve an agent's environment.
pub struct ResolvedAgentEnvRequest<'a> {
    /// Host process environment layer.
    pub base: &'a BTreeMap<String, String>,
    /// Agent identifier (used only for Codex proxy config detection).
    pub agent_id: &'a str,
    /// Agent-specific environment variables.
    pub agent_env: &'a BTreeMap<String, String>,
    /// Whether the agent is configured to use the global proxy.
    pub use_proxy: bool,
    /// Plain CLI command.
    pub command: &'a str,
    /// ACP launch command.
    pub acp_command: &'a str,
    /// ACP launch arguments.
    pub acp_args: &'a [String],
    /// Project/workspace environment overrides.
    pub extra_env: &'a BTreeMap<String, String>,
    /// Temporary local gateway URL, required when `use_proxy` is true.
    pub local_proxy_url: Option<&'a str>,
    /// Data directory containing the managed `agent-cli` installation.
    pub data_dir: Option<&'a Path>,
}

/// Resolves the complete environment for an agent launch, probe or limits read.
pub fn resolved_agent_env(
    request: &ResolvedAgentEnvRequest<'_>,
) -> AgentsResult<BTreeMap<String, String>> {
    let layers = [request.base, request.agent_env, request.extra_env];
    let mut env = agent_env(&layers);
    if let Some(data_dir) = request.data_dir {
        apply_agent_cli_path(&mut env, data_dir);
    }
    if !request.use_proxy {
        return Ok(env);
    }
    let Some(local_url) = request.local_proxy_url else {
        return Err(AgentsError::proxy("Прокси не настроен"));
    };
    let mut result = enforce_agent_proxy(&env, local_url);
    if contains_codex_hint(
        request.agent_id,
        request.command,
        request.acp_command,
        request.acp_args,
    ) {
        let rewritten = codex_proxy_config(result.get("CODEX_CONFIG").map(String::as_str))?;
        result.insert("CODEX_CONFIG".to_string(), rewritten);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect()
    }

    #[test]
    fn agent_env_merges_layers_adds_loopback_and_strips_ui_tokens() {
        let base = map(&[
            ("HTTPS_PROXY", "http://proxy:1"),
            ("PLANGENT_UI_TOKEN", "secret"),
        ]);
        let agent = map(&[("A", "1"), ("VITE_PLANGENT_UI_TOKEN", "secret-vite")]);
        let env = agent_env(&[&base, &agent]);
        assert_eq!(
            env.get("HTTPS_PROXY").map(String::as_str),
            Some("http://proxy:1")
        );
        assert_eq!(env.get("A").map(String::as_str), Some("1"));
        assert!(!env.contains_key("PLANGENT_UI_TOKEN"));
        assert!(!env.contains_key("VITE_PLANGENT_UI_TOKEN"));
        assert_eq!(
            env.get("NO_PROXY").map(String::as_str),
            Some("127.0.0.1,localhost")
        );
        assert_eq!(
            env.get("no_proxy").map(String::as_str),
            Some("127.0.0.1,localhost")
        );
        assert_eq!(
            base.get("HTTPS_PROXY").map(String::as_str),
            Some("http://proxy:1")
        );
    }

    #[test]
    fn agent_env_preserves_existing_no_proxy_entries_without_duplicates() {
        let base = map(&[("NO_PROXY", "corp.local, localhost")]);
        let extra = map(&[("no_proxy", "intra")]);
        let env = agent_env(&[&base, &extra]);
        assert_eq!(
            env.get("NO_PROXY").map(String::as_str),
            Some("corp.local,localhost,intra,127.0.0.1")
        );
        assert_eq!(env.get("no_proxy"), env.get("NO_PROXY"));
    }

    #[test]
    fn enforce_agent_proxy_replaces_all_case_variants_without_mutation() {
        let source = map(&[
            ("HTTPS_PROXY", "http://old:1"),
            ("https_proxy", "http://other:2"),
            ("ALL_PROXY", "socks5://old:3"),
            ("NO_PROXY", "*"),
            ("no_proxy", "api.openai.com,api.anthropic.com"),
            ("GLOBAL_AGENT_NO_PROXY", "*"),
            ("A", "keep"),
        ]);
        let local = "http://plangent:temporary@127.0.0.1:1234";
        let merged = agent_env(&[&source, &map(&[("HTTPS_PROXY", "http://project:4")])]);
        let result = enforce_agent_proxy(&merged, local);
        for key in [
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "http_proxy",
            "ALL_PROXY",
            "all_proxy",
            "WS_PROXY",
            "WSS_PROXY",
            "npm_config_proxy",
            "NPM_CONFIG_PROXY",
            "NPM_CONFIG_HTTPS_PROXY",
        ] {
            assert_eq!(
                result.get(key).map(String::as_str),
                Some(local),
                "key {key}"
            );
        }
        for key in [
            "NO_PROXY",
            "no_proxy",
            "GLOBAL_AGENT_NO_PROXY",
            "global_agent_no_proxy",
            "NPM_CONFIG_NOPROXY",
            "npm_config_noproxy",
        ] {
            assert_eq!(
                result.get(key).map(String::as_str),
                Some("127.0.0.1,localhost,::1"),
                "key {key}"
            );
        }
        assert_eq!(
            result
                .get("CLAUDE_CODE_PROXY_RESOLVES_HOSTS")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            result.get("NODE_USE_ENV_PROXY").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            result
                .get("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            result.get("DISABLE_TELEMETRY").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            result.get("DISABLE_ERROR_REPORTING").map(String::as_str),
            Some("1")
        );
        assert_eq!(result.get("A").map(String::as_str), Some("keep"));
        assert_eq!(source.get("NO_PROXY").map(String::as_str), Some("*"));
        assert_eq!(
            source.get("https_proxy").map(String::as_str),
            Some("http://other:2")
        );
    }

    #[test]
    fn codex_proxy_config_merges_features_and_preserves_other_settings() {
        let value = codex_proxy_config(Some(
            r#"{"model_provider":"company","features":{"other":true,"respect_system_proxy":true},"features.system_proxy_fallback":true}"#,
        ))
        .expect("config");
        let parsed: Value = serde_json::from_str(&value).expect("json");
        assert_eq!(parsed["model_provider"], json!("company"));
        assert_eq!(parsed["features"]["other"], json!(true));
        assert_eq!(parsed["features"]["respect_system_proxy"], json!(false));
        assert_eq!(parsed["features"]["system_proxy_fallback"], json!(false));
        assert_eq!(parsed["features.system_proxy_fallback"], json!(false));
        assert_eq!(parsed["features.respect_system_proxy"], json!(false));

        let empty: Value =
            serde_json::from_str(&codex_proxy_config(None).expect("empty")).expect("json");
        assert_eq!(
            empty["features"],
            json!({"respect_system_proxy": false, "system_proxy_fallback": false})
        );
        assert!(codex_proxy_config(Some("[]")).is_err());
        let error = codex_proxy_config(Some(r#"{"features":"invalid"}"#)).expect_err("features");
        assert!(error.to_string().contains("CODEX_CONFIG.features"));
    }

    #[test]
    fn resolved_agent_env_prepends_agent_cli_path_and_keeps_inputs_intact() {
        let base = map(&[("PATH", "/existing/bin")]);
        let agent = map(&[("AGENT", "1")]);
        let extra = map(&[("PROJECT", "2")]);
        let data_dir = PathBuf::from("/plangent-data");
        let args = vec!["acp".to_string()];
        let request = ResolvedAgentEnvRequest {
            base: &base,
            agent_id: "agent-claude",
            agent_env: &agent,
            use_proxy: false,
            command: "claude",
            acp_command: "claude",
            acp_args: &args,
            extra_env: &extra,
            local_proxy_url: None,
            data_dir: Some(&data_dir),
        };
        let env = resolved_agent_env(&request).expect("env");
        assert_eq!(env.get("AGENT"), Some(&"1".to_string()));
        assert_eq!(env.get("PROJECT"), Some(&"2".to_string()));
        let path_value = env.get("PATH").expect("path");
        let parts: Vec<PathBuf> = std::env::split_paths(path_value).collect();
        let expected_bins = cli_bin_dirs(&data_dir.join("agent-cli"), cfg!(windows));
        assert_eq!(&parts[..expected_bins.len()], expected_bins.as_slice());
        assert_eq!(parts.last(), Some(&PathBuf::from("/existing/bin")));
        assert_eq!(base.get("PATH").map(String::as_str), Some("/existing/bin"));
        assert!(!base.contains_key("NO_PROXY"));
    }

    #[test]
    fn resolved_agent_env_requires_proxy_url_and_rewrites_codex_config_only_for_codex() {
        let base = map(&[
            ("PLANGENT_UI_TOKEN", "secret"),
            ("HTTPS_PROXY", "http://wrong"),
        ]);
        let agent = map(&[("CODEX_CONFIG", r#"{"model_provider":"company"}"#)]);
        let extra = BTreeMap::new();
        let args = vec![
            "--yes".to_string(),
            "@agentclientprotocol/codex-acp@2.7.0".to_string(),
        ];
        let mut request = ResolvedAgentEnvRequest {
            base: &base,
            agent_id: "agent-codex",
            agent_env: &agent,
            use_proxy: true,
            command: "codex",
            acp_command: "npx",
            acp_args: &args,
            extra_env: &extra,
            local_proxy_url: None,
            data_dir: None,
        };
        let error = resolved_agent_env(&request).expect_err("missing proxy");
        assert!(error.to_string().to_lowercase().contains("прокси"));
        assert_eq!(error.code(), "proxy");

        request.local_proxy_url = Some("http://plangent:token@127.0.0.1:4321");
        let env = resolved_agent_env(&request).expect("proxied env");
        assert_eq!(
            env.get("HTTPS_PROXY").map(String::as_str),
            Some("http://plangent:token@127.0.0.1:4321")
        );
        assert_eq!(
            env.get("https_proxy").map(String::as_str),
            Some("http://plangent:token@127.0.0.1:4321")
        );
        assert_eq!(
            env.get("NO_PROXY").map(String::as_str),
            Some("127.0.0.1,localhost,::1")
        );
        assert!(!env.contains_key("PLANGENT_UI_TOKEN"));
        let config: Value =
            serde_json::from_str(env.get("CODEX_CONFIG").expect("codex config")).expect("json");
        assert_eq!(config["model_provider"], json!("company"));
        assert_eq!(config["features"]["respect_system_proxy"], json!(false));

        let claude_args = vec!["--acp".to_string()];
        let claude_agent = map(&[("CODEX_CONFIG", r#"{"model_provider":"company"}"#)]);
        let claude_request = ResolvedAgentEnvRequest {
            agent_id: "agent-claude",
            agent_env: &claude_agent,
            command: "claude",
            acp_command: "claude",
            acp_args: &claude_args,
            ..request
        };
        let claude_env = resolved_agent_env(&claude_request).expect("claude env");
        assert_eq!(
            claude_env.get("CODEX_CONFIG").map(String::as_str),
            Some(r#"{"model_provider":"company"}"#)
        );
    }

    #[test]
    fn agent_cli_path_uses_platform_layout_and_deduplicates_existing_entries() {
        let base = Path::new("/data/agent-cli");
        assert_eq!(
            cli_bin_dirs(base, true),
            vec![base.to_path_buf(), base.join("bin")]
        );
        assert_eq!(cli_bin_dirs(base, false), vec![base.join("bin")]);
        let data_dir = Path::new("/data");
        let first = agent_cli_path("", data_dir);
        let second = agent_cli_path(&first, data_dir);
        assert_eq!(first, second);
        let entries: Vec<PathBuf> = std::env::split_paths(&second).collect();
        let expected = cli_bin_dirs(&data_dir.join("agent-cli"), cfg!(windows));
        assert_eq!(entries.len(), expected.len());
    }
}
