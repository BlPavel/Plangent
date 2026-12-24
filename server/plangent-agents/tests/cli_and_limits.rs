//! Integration tests of CLI status/update workflows and subscription limits
//! reads through resolved agent environments.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use plangent_agents::acp::launch::LaunchEnv;
use plangent_agents::cli::{agent_cli_path, is_command_available, CliService};
use plangent_agents::limits::{LimitsService, LimitsTiming};
use plangent_agents::models::{AgentRuntimeConfig, AgentsResult, UpstreamProxyConfig};
use plangent_agents::proxy::ProxyGateway;
use plangent_agents::repositories::sqlite::{init_sqlite_schema, SqliteAgentSessionsRepository};
use plangent_agents::repositories::{
    AgentConfigLookup, AgentSessionsRepository, ProcessTreeTerminator,
};
use plangent_agents::test_support::{MockAgentConfigLookup, MockProxyConfigLookup};
use plangent_platform::db::sqlite::SqliteDatabase;
use serde_json::{json, Value};

const MOCK_CLI_SCRIPT: &str = include_str!("support/mock_agent_cli.cjs");

fn current_env() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

fn prepend_path(env: &mut BTreeMap<String, String>, folder: &Path) {
    let path_key = env
        .keys()
        .find(|key| key.eq_ignore_ascii_case("PATH"))
        .cloned()
        .unwrap_or_else(|| "PATH".to_string());
    let current = env.get(&path_key).cloned().unwrap_or_default();
    let entries: Vec<PathBuf> = std::iter::once(folder.to_path_buf())
        .chain(std::env::split_paths(&current))
        .collect();
    let joined = std::env::join_paths(entries)
        .expect("join PATH")
        .to_string_lossy()
        .into_owned();
    env.insert(path_key, joined);
}

#[cfg(windows)]
fn write_executable_wrapper(fixture: &Path, name: &str, script_name: &str) {
    std::fs::write(
        fixture.join(format!("{name}.cmd")),
        format!("@echo off\r\nnode \"%~dp0{script_name}\" %*\r\n"),
    )
    .expect("cmd wrapper");
}

#[cfg(not(windows))]
fn write_executable_wrapper(fixture: &Path, name: &str, script_name: &str) {
    use std::os::unix::fs::PermissionsExt;
    let wrapper = fixture.join(name);
    std::fs::write(
        &wrapper,
        format!("#!/bin/sh\nexec node \"$(dirname \"$0\")/{script_name}\" \"$@\"\n"),
    )
    .expect("shell wrapper");
    let mut permissions = std::fs::metadata(&wrapper).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&wrapper, permissions).expect("chmod");
}

fn write_mock_cli_fixture(fixture: &Path) {
    std::fs::create_dir_all(fixture).expect("fixture dir");
    std::fs::write(fixture.join("mock_agent_cli.cjs"), MOCK_CLI_SCRIPT).expect("mock cli script");
    write_executable_wrapper(fixture, "mock-cli", "mock_agent_cli.cjs");
}

fn write_fake_npm(fixture: &Path) {
    std::fs::create_dir_all(fixture).expect("fixture dir");
    std::fs::write(
        fixture.join("fake-npm.cjs"),
        [
            "const fs = require('node:fs');",
            "const args = process.argv.slice(2);",
            "if (process.env.MOCK_NPM_LOG) fs.appendFileSync(process.env.MOCK_NPM_LOG, args.join(' ') + '\\n');",
            "if (args[0] === 'view') { process.stdout.write((process.env.MOCK_NPM_VERSION || '2.8.0') + '\\n'); process.exit(0); }",
            "process.exit(0);",
        ]
        .join("\n"),
    )
    .expect("fake npm script");
    write_executable_wrapper(fixture, "npm", "fake-npm.cjs");
}

fn config(
    id: &str,
    command: &str,
    acp_command: &str,
    acp_args: Vec<String>,
    env: BTreeMap<String, String>,
    use_proxy: bool,
    update_command: &str,
) -> AgentRuntimeConfig {
    AgentRuntimeConfig {
        id: id.to_string(),
        name: id.to_string(),
        acp_command: acp_command.to_string(),
        acp_args,
        env,
        use_proxy,
        command: command.to_string(),
        update_command: update_command.to_string(),
        model: String::new(),
        reasoning_effort: String::new(),
        preset_acp_command: None,
        preset_acp_args: Vec::new(),
    }
}

fn launch_env(
    base_env: BTreeMap<String, String>,
    data_dir: &Path,
    proxy_lookup: Arc<dyn plangent_agents::repositories::ProxyConfigLookup>,
) -> LaunchEnv {
    LaunchEnv::new(
        ProxyGateway::new(),
        proxy_lookup,
        base_env,
        data_dir.to_path_buf(),
    )
}

struct RealTerminator {
    pids: Mutex<Vec<u32>>,
}

impl RealTerminator {
    fn new() -> Self {
        Self {
            pids: Mutex::new(Vec::new()),
        }
    }

    fn pids(&self) -> Vec<u32> {
        self.pids.lock().expect("pids mutex").clone()
    }
}

#[async_trait::async_trait]
impl ProcessTreeTerminator for RealTerminator {
    async fn kill_process_tree(&self, pid: u32) -> AgentsResult<()> {
        self.pids.lock().expect("pids mutex").push(pid);
        #[cfg(windows)]
        {
            let _ = tokio::process::Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        }
        #[cfg(not(windows))]
        {
            let _ = tokio::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        }
        Ok(())
    }
}

fn log_lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).expect("log json"))
        .collect()
}

#[cfg(windows)]
fn write_fake_available_command(fixture: &Path) -> PathBuf {
    let path = fixture.join("plangent-fake.cmd");
    std::fs::write(&path, "@echo off\r\n").expect("fake cmd");
    path
}

#[cfg(not(windows))]
fn write_fake_available_command(fixture: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = fixture.join("plangent-fake");
    std::fs::write(&path, "#!/bin/sh\n").expect("fake script");
    let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).expect("chmod");
    path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_status_and_command_availability_use_environment_path() {
    let fixture = tempfile::tempdir().expect("fixture");
    let explicit = write_fake_available_command(fixture.path());
    let mut synthetic = BTreeMap::new();
    synthetic.insert("PATH".to_string(), fixture.path().display().to_string());
    synthetic.insert("PATHEXT".to_string(), ".CMD".to_string());
    assert!(is_command_available("plangent-fake", &synthetic));
    assert!(!is_command_available("missing-command", &synthetic));
    assert!(is_command_available(
        &explicit.to_string_lossy(),
        &synthetic
    ));

    let data_dir = tempfile::tempdir().expect("data dir");
    let base = current_env();
    let path_from_cli = agent_cli_path("", data_dir.path());
    assert!(!path_from_cli.is_empty());
    assert_eq!(
        agent_cli_path(&path_from_cli, data_dir.path()),
        path_from_cli
    );

    let lookup = Arc::new(MockAgentConfigLookup::new());
    lookup.insert(config(
        "agent-installed",
        "node",
        "node",
        vec![],
        BTreeMap::new(),
        false,
        "",
    ));
    lookup.insert(config(
        "agent-missing",
        "missing-cli-xyz",
        "missing-cli-xyz",
        vec![],
        BTreeMap::new(),
        false,
        "npm install -g missing-cli-xyz@1.2.3",
    ));
    let repository: Arc<dyn AgentSessionsRepository> =
        Arc::new(plangent_agents::test_support::MemoryAgentSessionsRepository::new());
    let env = launch_env(
        base,
        data_dir.path(),
        Arc::new(MockProxyConfigLookup::new()),
    );
    let service = CliService::new(lookup, repository, env);

    let installed = service
        .cli_status("agent-installed")
        .await
        .expect("installed status");
    assert!(installed.installed);
    assert_eq!(installed.state, "done");
    assert!(!installed.installable);
    assert_eq!(installed.command, "node");
    assert_eq!(installed.bin, "node");
    assert_eq!(installed.package, None);

    let missing = service
        .cli_status("agent-missing")
        .await
        .expect("missing status");
    assert!(!missing.installed);
    assert!(missing.installable);
    assert_eq!(missing.state, "idle");
    assert_eq!(missing.command, "missing-cli-xyz");
    assert_eq!(missing.bin, "missing-cli-xyz");
    assert_eq!(missing.package.as_deref(), Some("missing-cli-xyz@1.2.3"));
    assert_eq!(missing.error, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_agent_cli_updates_pinned_adapter_and_clears_options() {
    let fixture = tempfile::tempdir().expect("fixture");
    write_fake_npm(fixture.path());
    let data_dir = tempfile::tempdir().expect("data dir");
    let log = data_dir.path().join("npm.log");
    let mut base_env = current_env();
    prepend_path(&mut base_env, fixture.path());
    base_env.insert(
        "MOCK_NPM_LOG".to_string(),
        log.to_string_lossy().into_owned(),
    );

    let db = SqliteDatabase::open_in_memory().expect("open database");
    init_sqlite_schema(&db).expect("schema fixture");
    let repository = Arc::new(SqliteAgentSessionsRepository::new(db));
    repository
        .write_agent_options("agent-update", "{}", 1)
        .expect("seed options cache");
    let repository_dyn: Arc<dyn AgentSessionsRepository> = repository.clone();
    let lookup = Arc::new(MockAgentConfigLookup::new());
    lookup.insert(config(
        "agent-update",
        "codex",
        "npx",
        vec![
            "--yes".to_string(),
            "@agentclientprotocol/codex-acp@2.7.0".to_string(),
        ],
        BTreeMap::new(),
        false,
        "npm install -g fake-codex@latest",
    ));
    let configs: Arc<dyn AgentConfigLookup> = lookup.clone();
    let env = launch_env(
        base_env,
        data_dir.path(),
        Arc::new(MockProxyConfigLookup::new()),
    );
    let service = CliService::new(configs, repository_dyn, env);
    let result = service
        .update_agent_cli("agent-update")
        .await
        .expect("update agent cli");
    assert_eq!(
        result.adapter,
        Some(json!({
            "ok": true,
            "package": "@agentclientprotocol/codex-acp",
            "from": "2.7.0",
            "to": "2.8.0",
        }))
    );
    assert_eq!(result.cli, Some(json!({"ok": true, "output": ""})));
    assert_eq!(
        lookup.updated_acp_args(),
        vec![(
            "agent-update".to_string(),
            vec![
                "--yes".to_string(),
                "@agentclientprotocol/codex-acp@2.8.0".to_string()
            ]
        )]
    );
    assert_eq!(
        repository
            .read_agent_options("agent-update")
            .expect("options cleared"),
        None
    );
    let text = std::fs::read_to_string(&log).expect("npm log");
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines.contains(&"view @agentclientprotocol/codex-acp version"),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|line| {
            line.starts_with("install --global --prefix ") && line.ends_with("fake-codex@latest")
        }),
        "{lines:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn limits_read_through_resolved_env_with_cache_min_gap_ttl_and_timeout() {
    let fixture = tempfile::tempdir().expect("fixture");
    write_mock_cli_fixture(fixture.path());
    let data_dir = tempfile::tempdir().expect("data dir");
    let log = data_dir.path().join("limits.log");
    let mut base_env = current_env();
    prepend_path(&mut base_env, fixture.path());
    base_env.insert(
        "MOCK_CLI_LOG".to_string(),
        log.to_string_lossy().into_owned(),
    );
    base_env.insert("PLANGENT_UI_TOKEN".to_string(), "secret".to_string());

    let proxy_lookup = Arc::new(MockProxyConfigLookup::with_connection(
        UpstreamProxyConfig {
            url: "http://127.0.0.1:9".to_string(),
            username: String::new(),
            password: String::new(),
            ca_cert_pem: None,
        },
    ));
    let lookup = Arc::new(MockAgentConfigLookup::new());
    lookup.insert(config(
        "agent-claude",
        "mock-cli",
        "mock-cli",
        vec![],
        BTreeMap::from([("MOCK_EXPECT_PROXY".to_string(), "1".to_string())]),
        true,
        "",
    ));
    lookup.insert(config(
        "agent-hang-claude",
        "mock-cli",
        "mock-cli",
        vec![],
        BTreeMap::from([("MOCK_CLI_HANG".to_string(), "1".to_string())]),
        false,
        "",
    ));
    let configs: Arc<dyn AgentConfigLookup> = lookup.clone();
    let terminator = Arc::new(RealTerminator::new());
    let terminator_dyn: Arc<dyn ProcessTreeTerminator> = terminator.clone();
    let env = launch_env(base_env, data_dir.path(), proxy_lookup);

    let timing = LimitsTiming {
        ttl: Duration::from_millis(2500),
        min_gap: Duration::from_millis(1000),
        timeout: Duration::from_millis(2000),
    };
    let service =
        LimitsService::with_timing(configs.clone(), env.clone(), terminator_dyn.clone(), timing);
    let first = service
        .agent_limits("agent-claude", false, "1.0.0")
        .await
        .expect("first limits");
    assert_eq!(first.error, None);
    assert_eq!(first.windows.len(), 1);
    assert_eq!(first.windows[0]["id"], json!("session"));
    assert_eq!(first.windows[0]["label"], json!("5 часов"));
    assert_eq!(first.windows[0]["percent"], json!(25));
    assert_eq!(first.windows[0]["resetsAt"], json!(1_796_398_450_000_i64));
    let lines = log_lines(&log);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["hasProxy"], json!(true));
    assert_eq!(lines[0]["noProxy"], json!("127.0.0.1,localhost,::1"));
    assert_eq!(lines[0]["marker"], json!("1"));
    assert_eq!(lines[0]["uiToken"], Value::Null);
    assert_eq!(lines[0]["args"][0], json!("--output-format"));

    // Fresh cache hit without a new CLI launch.
    let cached = service
        .agent_limits("agent-claude", false, "1.0.0")
        .await
        .expect("cached limits");
    assert_eq!(cached.at, first.at);
    assert_eq!(log_lines(&log).len(), 1);

    // `force` still respects MIN_GAP.
    let forced_too_soon = service
        .agent_limits("agent-claude", true, "1.0.0")
        .await
        .expect("force within min gap");
    assert_eq!(forced_too_soon.at, first.at);
    assert_eq!(log_lines(&log).len(), 1);

    // After MIN_GAP: non-forced still uses TTL, forced refreshes.
    tokio::time::sleep(Duration::from_millis(800)).await;
    let still_cached = service
        .agent_limits("agent-claude", false, "1.0.0")
        .await
        .expect("still cached");
    assert_eq!(still_cached.at, first.at);
    assert_eq!(log_lines(&log).len(), 1);
    let forced = service
        .agent_limits("agent-claude", true, "1.0.0")
        .await
        .expect("forced refresh");
    assert_eq!(forced.error, None);
    assert_eq!(forced.windows[0]["id"], json!("session"));
    assert_eq!(log_lines(&log).len(), 2);

    // After TTL: a normal call refreshes again.
    tokio::time::sleep(Duration::from_millis(2350)).await;
    let expired = service
        .agent_limits("agent-claude", false, "1.0.0")
        .await
        .expect("expired refresh");
    assert_eq!(expired.error, None);
    assert_eq!(log_lines(&log).len(), 3);
    let pids_before_timeout = terminator.pids().len();
    assert!(pids_before_timeout >= 3);

    // A hanging CLI is terminated at TIMEOUT and reported as an error result.
    let fast_timing = LimitsTiming {
        ttl: Duration::from_secs(5),
        min_gap: Duration::from_secs(1),
        timeout: Duration::from_millis(200),
    };
    let timeout_service = LimitsService::with_timing(configs, env, terminator_dyn, fast_timing);
    let timed_out = timeout_service
        .agent_limits("agent-hang-claude", false, "1.0.0")
        .await
        .expect("limits timeout result");
    assert!(timed_out.windows.is_empty());
    assert!(timed_out
        .error
        .as_deref()
        .unwrap_or("")
        .contains("CLI не ответил вовремя"));
    assert!(terminator.pids().len() > pids_before_timeout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_antigravity_and_opencode_limits_read_through_cli() {
    let fixture = tempfile::tempdir().expect("fixture");
    write_mock_cli_fixture(fixture.path());
    let data_dir = tempfile::tempdir().expect("data dir");
    let log = data_dir.path().join("limits.log");
    let mut base_env = current_env();
    prepend_path(&mut base_env, fixture.path());
    base_env.insert(
        "MOCK_CLI_LOG".to_string(),
        log.to_string_lossy().into_owned(),
    );

    let lookup = Arc::new(MockAgentConfigLookup::new());
    lookup.insert(config(
        "agent-codex",
        "mock-cli",
        "mock-cli",
        vec![],
        BTreeMap::new(),
        false,
        "",
    ));
    lookup.insert(config(
        "agent-agy",
        "mock-cli",
        "agy",
        vec![],
        BTreeMap::new(),
        false,
        "",
    ));
    lookup.insert(config(
        "agent-opencode",
        "mock-cli",
        "opencode",
        vec![],
        BTreeMap::new(),
        false,
        "",
    ));
    let configs: Arc<dyn AgentConfigLookup> = lookup.clone();
    let terminator = Arc::new(RealTerminator::new());
    let terminator_dyn: Arc<dyn ProcessTreeTerminator> = terminator.clone();
    let env = launch_env(
        base_env,
        data_dir.path(),
        Arc::new(MockProxyConfigLookup::new()),
    );
    let service = LimitsService::new(configs, env, terminator_dyn);

    let codex = service
        .agent_limits("agent-codex", false, "1.0.0")
        .await
        .expect("codex limits");
    assert_eq!(codex.error, None);
    assert_eq!(codex.windows.len(), 2);
    assert_eq!(codex.windows[0]["id"], json!("codex:primary"));
    assert_eq!(codex.windows[0]["label"], json!("Codex · 5 часов"));
    assert_eq!(codex.windows[0]["percent"], json!(12));
    assert_eq!(codex.windows[1]["resetsAt"], Value::Null);

    let antigravity = service
        .agent_limits("agent-agy", false, "1.0.0")
        .await
        .expect("antigravity limits");
    assert_eq!(antigravity.error, None);
    assert_eq!(antigravity.windows.len(), 1);
    assert_eq!(antigravity.windows[0]["id"], json!("gemini-5h"));
    assert_eq!(antigravity.windows[0]["label"], json!("Gemini · 5 часов"));
    assert_eq!(antigravity.windows[0]["percent"], json!(25));
    assert_eq!(antigravity.windows[0]["modelGroup"], json!("gemini"));

    let opencode = service
        .agent_limits("agent-opencode", false, "1.0.0")
        .await
        .expect("opencode limits");
    assert_eq!(opencode.error, None);
    assert_eq!(opencode.windows.len(), 3);
    assert_eq!(opencode.windows[0]["id"], json!("go:rolling"));
    assert_eq!(opencode.windows[0]["percent"], json!(11));
    assert_eq!(opencode.windows[1]["percent"], json!(100));
    assert_eq!(opencode.windows[2]["label"], json!("Месяц"));
    assert_eq!(log_lines(&log).len(), 3);
}
