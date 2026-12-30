//! Native harness hook generation and adapter detection.
//!
//! Claude, Codex, Qwen, Antigravity and OpenCode launches get a session-local
//! PreToolUse gate (or an ask-all permission ruleset for OpenCode) pointing at
//! the Node-hosted `/mcp/native-tool` endpoint. Compatible Claude/Codex
//! sessions share one adapter process, so they use a shared process-wide hook
//! token and URL without the session suffix.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::acp::client::AdapterConnection;
use crate::acp::launch::launch_command_for;
use crate::acp::process::executable_name;
use crate::models::{AgentRuntimeConfig, AgentsError, AgentsResult};

const HOOK_FILE: &str = "codex-restriction-hook.cjs";
const NATIVE_MATCHER: &str = ".*";

fn process_token() -> &'static str {
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(|| {
        let first = Uuid::new_v4().simple().to_string();
        let second = Uuid::new_v4().simple().to_string();
        format!("{first}{second}")
    })
}

/// Default command string passed to harness hooks (`node <script>`).
pub fn native_tool_hook_command() -> String {
    if let Ok(configured) = std::env::var("PLANGENT_NATIVE_TOOL_HOOK_COMMAND") {
        if !configured.trim().is_empty() {
            return configured;
        }
    }
    let script = std::env::var("PLANGENT_NATIVE_TOOL_HOOK_SCRIPT").unwrap_or_else(|_| {
        let relative = Path::new("api").join("mcp").join(HOOK_FILE);
        relative.to_string_lossy().into_owned()
    });
    format!("node \"{}\"", script.replace('\\', "/"))
}

/// Settings used to generate a hook environment for one session.
#[derive(Debug, Clone)]
pub struct HookSettings {
    /// Base native-tool URL (`.../mcp/native-tool`).
    pub base_url: String,
    /// Bearer token sent by the harness hook.
    pub token: String,
    /// Command line executed by the harness hook.
    pub command: String,
    /// Home directory override for Antigravity configuration copying.
    pub home_dir: Option<PathBuf>,
    /// Temporary root override for hook scratch directories.
    pub temp_dir: Option<PathBuf>,
    /// Managed Plangent data directory for persistent harness state.
    pub data_dir: Option<PathBuf>,
}

impl HookSettings {
    /// Defaults from the process environment (`PLANGENT_URL`, process token,
    /// hook command) for unit tests and standalone launches.
    pub fn from_process_env() -> Self {
        let base = std::env::var("PLANGENT_URL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "http://127.0.0.1:3001".to_string());
        let base_url = format!("{}/mcp/native-tool", base.trim_end_matches('/'));
        Self {
            base_url,
            token: process_token().to_string(),
            command: native_tool_hook_command(),
            home_dir: None,
            temp_dir: None,
            data_dir: None,
        }
    }

    /// Settings derived from launch context values supplied by the Node host.
    pub fn from_launch(
        hook_url: Option<&str>,
        token: Option<&str>,
        command: Option<String>,
        data_dir: &Path,
    ) -> Self {
        let mut defaults = Self::from_process_env();
        defaults.data_dir = Some(data_dir.to_path_buf());
        if let Some(url) = hook_url.filter(|value| !value.trim().is_empty()) {
            let trimmed = url.trim().trim_end_matches('/').to_string();
            defaults.base_url = if trimmed.ends_with("/mcp/native-tool") {
                trimmed
            } else {
                format!("{trimmed}/mcp/native-tool")
            };
        }
        if let Some(token) = token.filter(|value| !value.trim().is_empty()) {
            defaults.token = token.to_string();
        }
        if let Some(command) = command.filter(|value| !value.trim().is_empty()) {
            defaults.command = command;
        }
        defaults
    }

    fn home(&self) -> PathBuf {
        self.home_dir.clone().unwrap_or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
        })
    }

    fn temp_root(&self) -> PathBuf {
        self.temp_dir.clone().unwrap_or_else(std::env::temp_dir)
    }

    fn state_root(&self) -> PathBuf {
        self.data_dir
            .clone()
            .unwrap_or_else(|| self.temp_root().join("plangent"))
    }
}

fn antigravity_session_dir(base: &Path, session_id: &str) -> PathBuf {
    base.join("antigravity").join(encode_component(session_id))
}

/// Removes persistent Antigravity conversation state for a discarded session.
pub fn cleanup_antigravity_state(data_dir: &Path, session_id: &str) {
    let _ = std::fs::remove_dir_all(antigravity_session_dir(data_dir, session_id));
}

/// Generated native-tool hook description.
#[derive(Debug, Clone)]
pub struct NativeToolHook {
    /// Hook bearer token.
    pub token: String,
    /// Hook command line.
    pub command: String,
    /// Hook endpoint URL.
    pub url: String,
    /// Extra harness launch arguments (Antigravity `--gemini-dir`).
    pub args: Vec<String>,
    cleanup_dir: Option<PathBuf>,
    cleaned: Arc<AtomicBool>,
}

impl NativeToolHook {
    fn new(settings: &HookSettings, session_id: &str, shared: bool) -> Self {
        let url = if shared {
            settings.base_url.clone()
        } else {
            format!(
                "{}/{}",
                settings.base_url.trim_end_matches('/'),
                encode_component(session_id)
            )
        };
        Self {
            token: settings.token.clone(),
            command: settings.command.clone(),
            url,
            args: Vec::new(),
            cleanup_dir: None,
            cleaned: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Removes any session-local temporary configuration directory. Idempotent.
    pub fn cleanup(&self) {
        if self.cleaned.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(directory) = &self.cleanup_dir {
            let _ = std::fs::remove_dir_all(directory);
        }
    }
}

impl Drop for NativeToolHook {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn encode_component(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn configure_hook_environment(
    env: &mut BTreeMap<String, String>,
    session_id: &str,
    shared: bool,
    settings: &HookSettings,
) -> NativeToolHook {
    let hook = NativeToolHook::new(settings, session_id, shared);
    env.insert("PLANGENT_NATIVE_TOOL_URL".to_string(), hook.url.clone());
    env.insert("PLANGENT_NATIVE_TOOL_TOKEN".to_string(), hook.token.clone());
    hook
}

fn hook_executable_name(command: &str) -> String {
    let name = executable_name(command);
    name.strip_suffix(".ps1").unwrap_or(&name).to_string()
}

fn launch_text(config: &AgentRuntimeConfig) -> String {
    let (command, args) = launch_command_for(config);
    let mut parts = vec![command];
    parts.extend(args);
    parts.join(" ")
}

/// Whether an agent launches a Codex harness adapter.
pub fn uses_codex_adapter(config: &AgentRuntimeConfig) -> bool {
    if config.id == "agent-codex" {
        return true;
    }
    let (acp_command, _) = launch_command_for(config);
    let launch = launch_text(config).to_ascii_lowercase();
    if hook_executable_name(&config.command) == "codex"
        || hook_executable_name(&acp_command) == "codex"
    {
        return true;
    }
    let mut rest = launch.as_str();
    while let Some(index) = rest.find("codex-acp") {
        let before = rest[..index].chars().next_back();
        let after = rest[index + "codex-acp".len()..].chars().next();
        if before.is_none_or(|character| matches!(character, '/' | '\\'))
            && after.is_none_or(|character| matches!(character, '@' | '.' | '/' | '\\' | ' '))
        {
            return true;
        }
        rest = &rest[index + 1..];
    }
    false
}

/// Whether an agent launches a Claude harness adapter.
pub fn uses_claude_adapter(config: &AgentRuntimeConfig) -> bool {
    if config.id == "agent-claude" {
        return true;
    }
    let (acp_command, _) = launch_command_for(config);
    if hook_executable_name(&config.command) == "claude"
        || hook_executable_name(&acp_command) == "claude"
    {
        return true;
    }
    let launch = launch_text(config).to_ascii_lowercase();
    launch.contains("claude-agent-acp") || launch.contains("claude-code-acp")
}

/// Whether an agent launches a Qwen Code adapter.
pub fn uses_qwen_adapter(config: &AgentRuntimeConfig) -> bool {
    let (acp_command, _) = launch_command_for(config);
    let launch = launch_text(config).to_ascii_lowercase();
    hook_executable_name(&acp_command) == "qwen"
        || hook_executable_name(&config.command) == "qwen"
        || launch.contains("@qwen-code/qwen-code")
        || launch.contains("qwen-code")
}

/// Whether an agent launches an OpenCode adapter.
pub fn uses_opencode_adapter(config: &AgentRuntimeConfig) -> bool {
    let (acp_command, _) = launch_command_for(config);
    let launch = launch_text(config).to_ascii_lowercase();
    hook_executable_name(&acp_command) == "opencode"
        || hook_executable_name(&config.command) == "opencode"
        || launch.contains("@opencode/cli")
        || launch.contains("opencode-ai")
}

/// Whether an agent launches an Antigravity adapter.
pub fn uses_antigravity_adapter(config: &AgentRuntimeConfig) -> bool {
    let (acp_command, _) = launch_command_for(config);
    if hook_executable_name(&acp_command) == "agy" || hook_executable_name(&config.command) == "agy"
    {
        return true;
    }
    let launch = launch_text(config).to_ascii_lowercase();
    let mut rest = launch.as_str();
    while let Some(index) = rest.find("agy") {
        let before = rest[..index].chars().next_back();
        if before.is_none_or(|character| matches!(character, '/' | '\\')) {
            let after = &rest[index + 3..];
            let after = after.strip_prefix(".exe").unwrap_or(after);
            if after
                .chars()
                .next()
                .is_none_or(|character| character.is_whitespace())
            {
                return true;
            }
        }
        rest = &rest[index + 1..];
    }
    false
}

/// Whether the adapter supports Plangent's verified tool interception
/// (`PreToolUse` hook or ACP permission ruleset).
pub fn has_verified_tool_interception(config: &AgentRuntimeConfig) -> bool {
    uses_claude_adapter(config)
        || uses_codex_adapter(config)
        || uses_qwen_adapter(config)
        || uses_antigravity_adapter(config)
        || uses_opencode_adapter(config)
}

/// Adds a session-local PreToolUse gate to Codex and makes Plangent trust it.
pub fn configure_codex_hook(
    env: &mut BTreeMap<String, String>,
    session_id: &str,
    settings: &HookSettings,
) -> AgentsResult<NativeToolHook> {
    let hook = configure_hook_environment(env, session_id, true, settings);
    let mut config = match env
        .get("CODEX_CONFIG")
        .filter(|value| !value.trim().is_empty())
        .cloned()
    {
        Some(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => map,
            _ => {
                hook.cleanup();
                return Err(AgentsError::validation(
                    "CODEX_CONFIG должен быть JSON-объектом",
                ));
            }
        },
        None => Map::new(),
    };
    let mut features = match config.remove("features") {
        Some(Value::Object(map)) => map,
        Some(_) => {
            hook.cleanup();
            return Err(AgentsError::validation(
                "CODEX_CONFIG.features должен быть JSON-объектом",
            ));
        }
        None => Map::new(),
    };
    features.insert("hooks".to_string(), Value::Bool(true));
    config.insert("features".to_string(), Value::Object(features));
    let mut hooks = match config.get("hooks").cloned() {
        Some(Value::Object(map)) => map,
        Some(_) => {
            hook.cleanup();
            return Err(AgentsError::validation(
                "CODEX_CONFIG.hooks должен быть JSON-объектом",
            ));
        }
        None => Map::new(),
    };
    let mut pre = match hooks.remove("PreToolUse") {
        Some(Value::Array(items)) => items,
        Some(_) => {
            hook.cleanup();
            return Err(AgentsError::validation(
                "CODEX_CONFIG.hooks.PreToolUse должен быть массивом",
            ));
        }
        None => Vec::new(),
    };
    pre.push(json!({
        "matcher": NATIVE_MATCHER,
        "hooks": [{ "type": "command", "command": hook.command, "timeout": 600 }]
    }));
    hooks.insert("PreToolUse".to_string(), Value::Array(pre));
    config.insert("hooks".to_string(), Value::Object(hooks));
    let encoded = serde_json::to_string(&Value::Object(config))
        .map_err(|error| AgentsError::internal(error.to_string()))?;
    env.insert("CODEX_CONFIG".to_string(), encoded);
    Ok(hook)
}

/// Adds the same session-local PreToolUse gate to Claude Code settings.
pub fn configure_claude_hook(
    env: &mut BTreeMap<String, String>,
    session_id: &str,
    settings: &HookSettings,
) -> AgentsResult<NativeToolHook> {
    Ok(configure_hook_environment(env, session_id, true, settings))
}

fn qwen_system_settings_path(env: &BTreeMap<String, String>) -> String {
    if let Some(configured) = env
        .get("QWEN_CODE_SYSTEM_SETTINGS_PATH")
        .filter(|value| !value.trim().is_empty())
    {
        return configured.clone();
    }
    if let Ok(configured) = std::env::var("QWEN_CODE_SYSTEM_SETTINGS_PATH") {
        if !configured.trim().is_empty() {
            return configured;
        }
    }
    if cfg!(target_os = "macos") {
        "/Library/Application Support/QwenCode/settings.json".to_string()
    } else if cfg!(windows) {
        "C:\\ProgramData\\qwen-code\\settings.json".to_string()
    } else {
        "/etc/qwen-code/settings.json".to_string()
    }
}

/// Qwen Code loads hooks from `settings.json`; point its system-settings
/// override at a session-local file preserving any existing system settings.
pub fn configure_qwen_hook(
    env: &mut BTreeMap<String, String>,
    session_id: &str,
    settings: &HookSettings,
) -> AgentsResult<NativeToolHook> {
    let mut hook = configure_hook_environment(env, session_id, false, settings);
    let existing = std::fs::read_to_string(qwen_system_settings_path(env))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    let directory = settings
        .temp_root()
        .join(format!("plangent-qwen-hook-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&directory).map_err(|error| {
        AgentsError::internal(format!("Не удалось создать папку хука Qwen: {error}"))
    })?;
    hook.cleanup_dir = Some(directory.clone());
    let mut existing_hooks = existing
        .get("hooks")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut pre = existing_hooks
        .get("PreToolUse")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    pre.push(json!({
        "matcher": NATIVE_MATCHER,
        "hooks": [{
            "type": "command",
            "command": hook.command,
            "timeout": 600,
            "env": {
                "PLANGENT_NATIVE_TOOL_URL": hook.url,
                "PLANGENT_NATIVE_TOOL_TOKEN": hook.token
            }
        }]
    }));
    existing_hooks.insert("PreToolUse".to_string(), Value::Array(pre));
    let mut merged = existing;
    merged.insert("disableAllHooks".to_string(), Value::Bool(false));
    merged.insert("hooks".to_string(), Value::Object(existing_hooks));
    let file = directory.join("settings.json");
    let encoded = serde_json::to_string_pretty(&Value::Object(merged))
        .map_err(|error| AgentsError::internal(error.to_string()))?;
    if let Err(error) = std::fs::write(&file, encoded) {
        hook.cleanup();
        return Err(AgentsError::internal(format!(
            "Не удалось записать настройки хука Qwen: {error}"
        )));
    }
    env.insert(
        "QWEN_CODE_SYSTEM_SETTINGS_PATH".to_string(),
        file.to_string_lossy().into_owned(),
    );
    Ok(hook)
}

fn copy_dir_best_effort(from: &Path, to: &Path) {
    let Ok(entries) = std::fs::read_dir(from) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let target = to.join(entry.file_name());
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            if std::fs::create_dir_all(&target).is_ok() {
                copy_dir_best_effort(&path, &target);
            }
        } else if metadata.is_file() {
            let _ = std::fs::copy(&path, &target);
        }
    }
}

fn copy_file_best_effort(from: &Path, to: &Path) {
    if !from.is_file() {
        return;
    }
    if let Some(parent) = to.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::copy(from, to);
}

/// Antigravity reads lifecycle hooks from `<gemini-dir>/config/hooks.json`
/// and stores its conversations under `<gemini-dir>/antigravity-cli`. Launch
/// it against a persistent per-session copy of the Gemini configuration with
/// the PreToolUse gate merged in, so conversations survive process restarts.
pub fn configure_antigravity_hook(
    env: &mut BTreeMap<String, String>,
    session_id: &str,
    settings: &HookSettings,
) -> AgentsResult<NativeToolHook> {
    let mut hook = configure_hook_environment(env, session_id, false, settings);
    let gemini_dir = antigravity_session_dir(&settings.state_root(), session_id);
    let target_config = gemini_dir.join("config");
    if let Err(error) = std::fs::create_dir_all(&target_config) {
        return Err(AgentsError::internal(format!(
            "Не удалось создать папку настроек Antigravity: {error}"
        )));
    }
    let real_gemini = settings.home().join(".gemini");
    let source_config = real_gemini.join("config");
    if let Ok(entries) = std::fs::read_dir(&source_config) {
        for entry in entries.flatten() {
            if entry.file_name() == "hooks.json" {
                continue;
            }
            let path = entry.path();
            let target = target_config.join(entry.file_name());
            if path.is_dir() {
                if std::fs::create_dir_all(&target).is_ok() {
                    copy_dir_best_effort(&path, &target);
                }
            } else {
                copy_file_best_effort(&path, &target);
            }
        }
    }
    let existing_hooks = std::fs::read_to_string(source_config.join("hooks.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    let mut merged = existing_hooks;
    merged.insert(
        "plangent-restrictions".to_string(),
        json!({
            "enabled": true,
            "PreToolUse": [{
                "matcher": NATIVE_MATCHER,
                "hooks": [{ "type": "command", "command": hook.command, "timeout": 600 }]
            }]
        }),
    );
    let encoded = serde_json::to_string_pretty(&Value::Object(merged))
        .map_err(|error| AgentsError::internal(error.to_string()))?;
    std::fs::write(target_config.join("hooks.json"), encoded).map_err(|error| {
        AgentsError::internal(format!(
            "Не удалось записать hooks.json Antigravity: {error}"
        ))
    })?;
    copy_file_best_effort(
        &real_gemini.join("antigravity-cli").join("settings.json"),
        &gemini_dir.join("antigravity-cli").join("settings.json"),
    );
    copy_file_best_effort(
        &real_gemini.join("settings.json"),
        &gemini_dir.join("settings.json"),
    );
    hook.args = vec![
        "--gemini-dir".to_string(),
        gemini_dir.to_string_lossy().into_owned(),
    ];
    Ok(hook)
}

/// OpenCode has an ordered V2 permission ruleset instead of command hooks:
/// asking for every action routes native tools through ACP permission requests.
/// Plangent's own MCP tools are allowed after the catch-all ask rule: the MCP
/// server already checks the session role and policy, while Code Mode reports
/// their nested permission asks under the outer `execute` tool call, where the
/// ACP permission path cannot recognize them and would deny them in read-only
/// sessions.
pub fn configure_opencode_permissions(env: &mut BTreeMap<String, String>) -> AgentsResult<()> {
    let mut existing = match env.get("OPENCODE_CONFIG_CONTENT") {
        Some(text) if !text.trim().is_empty() => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map)) => map,
            _ => {
                return Err(AgentsError::validation(
                    "OPENCODE_CONFIG_CONTENT должен быть JSON-объектом",
                ));
            }
        },
        _ => Map::new(),
    };
    let ask_all = json!({"action": "*", "resource": "*", "effect": "ask"});
    let allow_plangent = json!({"action": "plangent_*", "resource": "*", "effect": "allow"});
    let mut permissions = existing
        .remove("permissions")
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    permissions.push(ask_all.clone());
    permissions.push(allow_plangent.clone());
    let mut agents = existing
        .remove("agents")
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    for id in [
        "build",
        "plan",
        "general",
        "explore",
        "title",
        "summary",
        "compaction",
    ] {
        let mut agent = agents
            .get(id)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut agent_permissions = agent
            .remove("permissions")
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default();
        agent_permissions.push(ask_all.clone());
        agent_permissions.push(allow_plangent.clone());
        agent.insert("permissions".to_string(), Value::Array(agent_permissions));
        agents.insert(id.to_string(), Value::Object(agent));
    }
    existing.insert("permissions".to_string(), Value::Array(permissions));
    existing.insert("agents".to_string(), Value::Object(agents));
    let encoded = serde_json::to_string(&Value::Object(existing))
        .map_err(|error| AgentsError::internal(error.to_string()))?;
    env.insert("OPENCODE_CONFIG_CONTENT".to_string(), encoded);
    Ok(())
}

/// Result of inspecting Codex's hook list.
#[derive(Debug, Clone, PartialEq)]
pub enum CodexHookAction {
    /// The Plangent hook is already trusted.
    Trusted,
    /// The hook exists and must be trusted with this `_codex/hooks/trust` item.
    Trust(Value),
}

/// Selects the Plangent hook from `_codex/hooks/list` output and determines
/// whether it still needs trusting.
pub fn codex_hook_action(listed: &Value, command: &str) -> AgentsResult<CodexHookAction> {
    let hooks = listed
        .get("hooks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let own = hooks.iter().find(|hook| {
        hook.get("command").and_then(Value::as_str) == Some(command)
            && hook.get("matcher").and_then(Value::as_str) == Some(NATIVE_MATCHER)
            && hook.get("eventName").and_then(Value::as_str) == Some("preToolUse")
            && hook.get("source").and_then(Value::as_str) == Some("sessionFlags")
            && hook.get("enabled").and_then(Value::as_bool) == Some(true)
    });
    let Some(own) = own else {
        return Err(AgentsError::acp(
            "Codex ACP не подтвердил проверку ограничений.",
        ));
    };
    if own.get("trustStatus").and_then(Value::as_str) == Some("trusted") {
        return Ok(CodexHookAction::Trusted);
    }
    let key = own.get("key").cloned().unwrap_or(Value::Null);
    let current_hash = own.get("currentHash").cloned().unwrap_or(Value::Null);
    Ok(CodexHookAction::Trust(
        json!({ "key": key, "currentHash": current_hash }),
    ))
}

/// Trusts the command Plangent supplied through the adapter connection.
pub async fn ensure_codex_hook(
    connection: &AdapterConnection,
    cwd: &str,
    command: &str,
) -> AgentsResult<()> {
    let listed = connection
        .list_codex_hooks(cwd)
        .await
        .map_err(|_| {
            AgentsError::acp(
                "Codex ACP не подключил проверку ограничений. Проверьте версию адаптера и настройки hooks.",
            )
        })?;
    match codex_hook_action(&listed, command).map_err(|_| {
        AgentsError::acp(
            "Codex ACP не подключил проверку ограничений. Проверьте версию адаптера и настройки hooks.",
        )
    })? {
        CodexHookAction::Trusted => Ok(()),
        CodexHookAction::Trust(item) => {
            let trusted = connection
                .trust_codex_hooks(cwd, vec![item])
                .await
                .map_err(|_| {
                    AgentsError::acp(
                        "Codex ACP не подключил проверку ограничений. Проверьте версию адаптера и настройки hooks.",
                    )
                })?;
            if trusted.get("trusted").and_then(Value::as_bool) == Some(true) {
                Ok(())
            } else {
                Err(AgentsError::acp(
                    "Codex ACP не подтвердил проверку ограничений.",
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn settings(temp: &Path) -> HookSettings {
        HookSettings {
            base_url: "http://127.0.0.1:9000/mcp/native-tool".to_string(),
            token: process_token().to_string(),
            command: format!("node snake hook \"{HOOK_FILE}\""),
            home_dir: Some(temp.join("home")),
            temp_dir: Some(temp.join("temp")),
            data_dir: Some(temp.join("data")),
        }
    }

    #[test]
    fn harness_detection_matches_adapter_families() {
        assert!(uses_claude_adapter(&config("a", "claude.cmd", "npx", &[])));
        assert!(uses_claude_adapter(&config(
            "a",
            "",
            "npx",
            &["--yes", "@agentclientprotocol/claude-agent-acp@0.108.0"]
        )));
        assert!(!uses_claude_adapter(&config("a", "codex", "npx", &[])));
        assert!(uses_codex_adapter(&config("a", "codex.ps1", "npx", &[])));
        assert!(uses_codex_adapter(&config(
            "a",
            "",
            "npx",
            &["--yes", "@agentclientprotocol/codex-acp@2.15.0"]
        )));
        assert!(uses_qwen_adapter(&config(
            "q",
            "qwen",
            "C:\\Program Files\\nodejs\\qwen.cmd",
            &["--acp"]
        )));
        assert!(uses_qwen_adapter(&config(
            "q",
            "",
            "node",
            &["@qwen-code/qwen-code/cli.js"]
        )));
        assert!(uses_opencode_adapter(&config(
            "o",
            "opencode",
            "opencode",
            &["acp"]
        )));
        assert!(uses_opencode_adapter(&config(
            "o",
            "npx",
            "npx",
            &["--yes", "@opencode/cli@2.5.1", "acp"]
        )));
        assert!(!uses_opencode_adapter(&config("c", "claude", "npx", &[])));
        assert!(uses_antigravity_adapter(&config(
            "a",
            "agy",
            "C:\\Users\\x\\agy.exe",
            &["acp", "--process-per-session"]
        )));
        assert!(!uses_antigravity_adapter(&config(
            "q",
            "qwen",
            "qwen",
            &["--acp"]
        )));
    }

    #[test]
    fn codex_and_claude_hooks_share_a_token_and_configure_pretooluse() {
        let temp = tempfile::tempdir().expect("temp dir");
        let settings = settings(temp.path());
        let mut codex_env = BTreeMap::from([(
            "CODEX_CONFIG".to_string(),
            json!({"model": "x", "features": {"other": true}}).to_string(),
        )]);
        let codex =
            configure_codex_hook(&mut codex_env, "session-1", &settings).expect("codex hook");
        assert_eq!(codex.token.len(), 64);
        assert!(codex
            .token
            .chars()
            .all(|character| character.is_ascii_hexdigit()));
        assert!(codex.command.contains(HOOK_FILE));
        assert_eq!(
            codex_env
                .get("PLANGENT_NATIVE_TOOL_URL")
                .map(String::as_str),
            Some("http://127.0.0.1:9000/mcp/native-tool")
        );
        assert_eq!(
            codex_env.get("PLANGENT_NATIVE_TOOL_TOKEN"),
            Some(&codex.token)
        );
        let parsed: Value =
            serde_json::from_str(codex_env.get("CODEX_CONFIG").expect("config")).expect("json");
        assert_eq!(parsed["features"]["other"], json!(true));
        assert_eq!(parsed["features"]["hooks"], json!(true));
        assert_eq!(parsed["hooks"]["PreToolUse"][0]["matcher"], json!(".*"));
        assert_eq!(
            parsed["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
            json!(codex.command)
        );

        let mut claude_env = BTreeMap::new();
        let claude =
            configure_claude_hook(&mut claude_env, "session-2", &settings).expect("claude hook");
        assert_eq!(claude.token, codex.token);
        assert_eq!(
            claude_env.get("PLANGENT_NATIVE_TOOL_TOKEN"),
            Some(&claude.token)
        );
        assert_eq!(
            claude_env
                .get("PLANGENT_NATIVE_TOOL_URL")
                .map(String::as_str),
            Some("http://127.0.0.1:9000/mcp/native-tool")
        );
    }

    #[test]
    fn qwen_and_opencode_configs_route_native_tools_through_the_policy() {
        let temp = tempfile::tempdir().expect("temp dir");
        let settings = settings(temp.path());
        let mut qwen_env = BTreeMap::from([(
            "QWEN_CODE_SYSTEM_SETTINGS_PATH".to_string(),
            temp.path()
                .join("missing-qwen-settings.json")
                .to_string_lossy()
                .into_owned(),
        )]);
        let qwen = configure_qwen_hook(&mut qwen_env, "session-q", &settings).expect("qwen");
        let path = qwen_env
            .get("QWEN_CODE_SYSTEM_SETTINGS_PATH")
            .expect("settings path")
            .clone();
        assert_ne!(
            path,
            temp.path()
                .join("missing-qwen-settings.json")
                .to_string_lossy()
                .into_owned()
        );
        let parsed: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read settings"))
                .expect("json");
        assert_eq!(parsed["disableAllHooks"], json!(false));
        assert_eq!(parsed["hooks"]["PreToolUse"][0]["matcher"], json!(".*"));
        assert_eq!(
            parsed["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
            json!(qwen.command)
        );
        assert_eq!(
            parsed["hooks"]["PreToolUse"][0]["hooks"][0]["env"]["PLANGENT_NATIVE_TOOL_TOKEN"],
            json!(qwen.token)
        );
        qwen.cleanup();
        assert!(!Path::new(&path).exists());

        let mut opencode_env = BTreeMap::from([(
            "OPENCODE_CONFIG_CONTENT".to_string(),
            json!({
                "model": "p/m",
                "permissions": [{"action": "read", "resource": "*.env", "effect": "deny"}],
                "agents": {"explore": {"description": "custom"}}
            })
            .to_string(),
        )]);
        configure_opencode_permissions(&mut opencode_env).expect("opencode");
        let parsed: Value = serde_json::from_str(
            opencode_env
                .get("OPENCODE_CONFIG_CONTENT")
                .expect("content"),
        )
        .expect("json");
        assert_eq!(parsed["model"], json!("p/m"));
        assert_eq!(
            parsed["permissions"][0],
            json!({"action": "read", "resource": "*.env", "effect": "deny"})
        );
        let ask_all = json!({"action": "*", "resource": "*", "effect": "ask"});
        let allow_plangent = json!({"action": "plangent_*", "resource": "*", "effect": "allow"});
        let expected_agent_permissions = json!([ask_all.clone(), allow_plangent.clone()]);
        assert_eq!(parsed["permissions"][1], ask_all);
        assert_eq!(parsed["permissions"][2], allow_plangent);
        assert_eq!(parsed["agents"]["explore"]["description"], json!("custom"));
        assert_eq!(
            parsed["agents"]["explore"]["permissions"],
            expected_agent_permissions
        );
        assert_eq!(
            parsed["agents"]["build"]["permissions"],
            expected_agent_permissions
        );
    }

    #[test]
    fn antigravity_hook_keeps_conversation_state_across_relaunches() {
        let temp = tempfile::tempdir().expect("temp dir");
        let mut settings = settings(temp.path());
        let data_dir = temp.path().join("data");
        settings.data_dir = Some(data_dir.clone());
        let gemini = temp.path().join("home").join(".gemini");
        let source_config = gemini.join("config");
        std::fs::create_dir_all(source_config.join("custom")).expect("config dir");
        std::fs::write(
            source_config.join("hooks.json"),
            json!({"existing": true}).to_string(),
        )
        .expect("write hooks");
        std::fs::write(source_config.join("custom").join("file.json"), "{}").expect("write custom");
        std::fs::write(gemini.join("settings.json"), "{}").expect("write settings");
        let mut env = BTreeMap::new();
        let hook = configure_antigravity_hook(&mut env, "session-agy", &settings).expect("agy");
        assert_eq!(hook.args.first().map(String::as_str), Some("--gemini-dir"));
        let root = PathBuf::from(&hook.args[1]);
        assert_eq!(root, data_dir.join("antigravity").join("session-agy"));
        let hooks: Value = serde_json::from_str(
            &std::fs::read_to_string(root.join("config").join("hooks.json")).expect("read hooks"),
        )
        .expect("json");
        assert_eq!(hooks["existing"], json!(true));
        assert_eq!(hooks["plangent-restrictions"]["enabled"], json!(true));
        assert_eq!(
            hooks["plangent-restrictions"]["PreToolUse"][0]["hooks"][0]["command"],
            json!(hook.command)
        );
        assert!(root
            .join("config")
            .join("custom")
            .join("file.json")
            .is_file());
        assert!(root.join("settings.json").is_file());
        let conversation = root
            .join("antigravity-cli")
            .join("conversations")
            .join("conversation.db");
        std::fs::create_dir_all(conversation.parent().expect("conversation parent"))
            .expect("conversation dir");
        std::fs::write(&conversation, "history").expect("write conversation");

        drop(hook);
        assert!(conversation.is_file());

        settings.token = "new-token".to_string();
        settings.command = "node new-hook.cjs".to_string();
        let relaunched =
            configure_antigravity_hook(&mut env, "session-agy", &settings).expect("relaunch");
        assert_eq!(PathBuf::from(&relaunched.args[1]), root);
        let updated: Value = serde_json::from_str(
            &std::fs::read_to_string(root.join("config").join("hooks.json")).expect("read hooks"),
        )
        .expect("json");
        assert_eq!(
            updated["plangent-restrictions"]["PreToolUse"][0]["hooks"][0]["command"],
            json!("node new-hook.cjs")
        );
        assert_eq!(
            env.get("PLANGENT_NATIVE_TOOL_TOKEN").map(String::as_str),
            Some("new-token")
        );
        assert_eq!(
            std::fs::read_to_string(&conversation).expect("conversation survives"),
            "history"
        );

        drop(relaunched);
        cleanup_antigravity_state(&data_dir, "session-agy");
        assert!(!root.exists());
    }

    #[test]
    fn codex_hook_action_trusts_only_the_plangent_hook() {
        let command = "node hook.cjs";
        let listed = json!({"hooks": [{
            "command": command,
            "matcher": ".*",
            "eventName": "preToolUse",
            "source": "sessionFlags",
            "enabled": true,
            "trustStatus": "untrusted",
            "key": "k",
            "currentHash": "h"
        }]});
        assert_eq!(
            codex_hook_action(&listed, command).expect("action"),
            CodexHookAction::Trust(json!({"key": "k", "currentHash": "h"}))
        );
        let trusted = json!({"hooks": [{
            "command": command,
            "matcher": ".*",
            "eventName": "preToolUse",
            "source": "sessionFlags",
            "enabled": true,
            "trustStatus": "trusted"
        }]});
        assert_eq!(
            codex_hook_action(&trusted, command).expect("trusted"),
            CodexHookAction::Trusted
        );
        assert!(codex_hook_action(&json!({"hooks": []}), command).is_err());
    }
}
