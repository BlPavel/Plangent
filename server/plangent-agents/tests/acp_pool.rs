//! Integration tests of the ACP transport, adapter pool, options probe and
//! one-shot launches against a real stdio mock adapter.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use plangent_agents::acp::client::CallbackFuture;
use plangent_agents::acp::launch::LaunchEnv;
use plangent_agents::acp::one_shot::OneShotService;
use plangent_agents::acp::pool::{AdapterCallbacks, AdapterPool, Launch};
use plangent_agents::acp::probe::ProbeService;
use plangent_agents::models::{AgentsError, OneShotRequest};
use plangent_agents::proxy::ProxyGateway;
use plangent_agents::repositories::sqlite::{init_sqlite_schema, SqliteAgentSessionsRepository};
use plangent_agents::repositories::{
    AgentConfigLookup, AgentSessionsRepository, ProcessTreeTerminator,
};
use plangent_agents::test_support::{
    MockAgentConfigLookup, MockProcessTreeTerminator, MockProxyConfigLookup,
};
use plangent_platform::db::sqlite::SqliteDatabase;
use serde_json::{json, Value};

fn script_path() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("support")
        .join("mock_acp_agent.cjs")
        .to_string_lossy()
        .into_owned()
}

fn current_env() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

fn base_launch() -> Launch {
    Launch {
        command: "node".to_string(),
        args: vec![script_path()],
        env: current_env(),
        version: "1.0.0".to_string(),
        shared: true,
    }
}

#[derive(Clone)]
struct Observer {
    events: Arc<Mutex<Vec<Value>>>,
    permissions: Arc<Mutex<Vec<String>>>,
    failures: Arc<Mutex<Vec<String>>>,
    reads: Arc<Mutex<Vec<Value>>>,
    writes: Arc<Mutex<Vec<Value>>>,
}

impl Observer {
    fn new(fs: bool) -> Self {
        let observer = Self {
            events: Arc::new(Mutex::new(Vec::new())),
            permissions: Arc::new(Mutex::new(Vec::new())),
            failures: Arc::new(Mutex::new(Vec::new())),
            reads: Arc::new(Mutex::new(Vec::new())),
            writes: Arc::new(Mutex::new(Vec::new())),
        };
        if fs {
            // Callbacks are built on demand by callbacks(); this flag is only
            // kept through callbacks(true).
        }
        observer
    }

    fn callbacks(&self, fs: bool) -> AdapterCallbacks {
        let events = Arc::clone(&self.events);
        let update: Arc<dyn Fn(Value) + Send + Sync> = Arc::new(move |params| {
            events.lock().expect("events mutex").push(params);
        });
        let permissions = Arc::clone(&self.permissions);
        let permission: Arc<dyn Fn(Value) -> CallbackFuture<Value> + Send + Sync> =
            Arc::new(move |params| {
                let session_id = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                permissions
                    .lock()
                    .expect("permissions mutex")
                    .push(session_id);
                Box::pin(async {
                    Ok(json!({"outcome": {"outcome": "selected", "optionId": "yes"}}))
                })
            });
        let failures = Arc::clone(&self.failures);
        let failed: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |reason| {
            failures.lock().expect("failures mutex").push(reason);
        });
        let read_text_file = if fs {
            let reads = Arc::clone(&self.reads);
            let callback: Arc<dyn Fn(Value) -> CallbackFuture<Value> + Send + Sync> =
                Arc::new(move |params| {
                    reads.lock().expect("reads mutex").push(params.clone());
                    let path = params
                        .get("path")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    Box::pin(async move { Ok(json!({"content": format!("read:{path}")})) })
                });
            Some(callback)
        } else {
            None
        };
        let write_text_file = if fs {
            let writes = Arc::clone(&self.writes);
            let callback: Arc<dyn Fn(Value) -> CallbackFuture<Value> + Send + Sync> =
                Arc::new(move |params| {
                    writes.lock().expect("writes mutex").push(params.clone());
                    Box::pin(async { Ok(json!({})) })
                });
            Some(callback)
        } else {
            None
        };
        AdapterCallbacks {
            update,
            permission,
            read_text_file,
            write_text_file,
            failed,
        }
    }

    fn events(&self) -> Vec<Value> {
        self.events.lock().expect("events mutex").clone()
    }

    fn permissions(&self) -> Vec<String> {
        self.permissions.lock().expect("permissions mutex").clone()
    }

    fn failures(&self) -> Vec<String> {
        self.failures.lock().expect("failures mutex").clone()
    }

    fn reads(&self) -> Vec<Value> {
        self.reads.lock().expect("reads mutex").clone()
    }

    fn writes(&self) -> Vec<Value> {
        self.writes.lock().expect("writes mutex").clone()
    }
}

fn event_text(event: &Value) -> String {
    event
        .pointer("/update/content/text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn prompt_params(session_id: &str, text: &str) -> Value {
    json!({
        "sessionId": session_id,
        "prompt": [{"type": "text", "text": text}],
    })
}

fn session_id(response: &Value) -> String {
    response
        .get("sessionId")
        .and_then(Value::as_str)
        .expect("sessionId in response")
        .to_string()
}

fn stop_reason(response: &Value) -> &str {
    response
        .get("stopReason")
        .and_then(Value::as_str)
        .unwrap_or("")
}

async fn wait_until<F: Fn() -> bool>(predicate: F, label: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if predicate() {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out waiting for {label}");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn terminator_dyn(mock: &Arc<MockProcessTreeTerminator>) -> Arc<dyn ProcessTreeTerminator> {
    mock.clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_process_serves_two_sessions_and_last_owner_terminates_it() {
    let terminator = Arc::new(MockProcessTreeTerminator::new());
    let pool = AdapterPool::new(terminator_dyn(&terminator));
    let launch = base_launch();
    let a = Observer::new(false);
    let b = Observer::new(false);
    let (lease_a, lease_b) = tokio::join!(
        pool.acquire(launch.clone(), a.callbacks(false)),
        pool.acquire(launch.clone(), b.callbacks(false))
    );
    let lease_a = lease_a.expect("lease a");
    let lease_b = lease_b.expect("lease b");
    assert_eq!(lease_a.pid(), lease_b.pid());
    assert_eq!(
        lease_a.initialize().expect("initialized")["protocolVersion"],
        json!(1)
    );

    let (one, two) = tokio::join!(
        lease_a.new_session(json!({"cwd": "one", "mcpServers": []})),
        lease_b.new_session(json!({"cwd": "two", "mcpServers": []}))
    );
    let one_id = session_id(&one.expect("session one"));
    let two_id = session_id(&two.expect("session two"));
    assert_ne!(one_id, two_id);

    // Early updates before session/new's response were buffered and delivered
    // only to the responding session.
    let events_a = a.events();
    let events_b = b.events();
    assert_eq!(events_a.len(), 1, "early update count for a: {events_a:?}");
    assert_eq!(events_b.len(), 1, "early update count for b: {events_b:?}");
    assert_eq!(events_a[0]["sessionId"], json!(one_id));
    assert_eq!(events_b[0]["sessionId"], json!(two_id));
    assert_eq!(event_text(&events_a[0]), format!("early:{one_id}"));
    assert_eq!(event_text(&events_b[0]), format!("early:{two_id}"));

    // Permission requests are routed to the owning session.
    let (permission_a, permission_b) = tokio::join!(
        lease_a.prompt(prompt_params(&one_id, "permission")),
        lease_b.prompt(prompt_params(&two_id, "permission"))
    );
    assert_eq!(
        stop_reason(&permission_a.expect("permission a")),
        "end_turn"
    );
    assert_eq!(
        stop_reason(&permission_b.expect("permission b")),
        "end_turn"
    );
    assert_eq!(a.permissions(), vec![one_id.clone()]);
    assert_eq!(b.permissions(), vec![two_id.clone()]);
    assert!(a
        .events()
        .iter()
        .all(|event| event["sessionId"] == json!(one_id)));
    assert!(b
        .events()
        .iter()
        .all(|event| event["sessionId"] == json!(two_id)));

    // A held prompt in one chat does not block the sibling; cancel releases it.
    let held = lease_a.prompt(prompt_params(&one_id, "hold"));
    let sibling_and_cancel = async {
        let sibling = lease_b
            .prompt(prompt_params(&two_id, "still responsive"))
            .await
            .expect("sibling prompt");
        lease_a
            .cancel(json!({"sessionId": one_id}))
            .await
            .expect("cancel");
        sibling
    };
    let (held, sibling) = tokio::join!(held, sibling_and_cancel);
    assert_eq!(stop_reason(&held.expect("held prompt")), "cancelled");
    assert_eq!(stop_reason(&sibling), "end_turn");

    // Releasing one chat closes only its session; the next lease reuses the
    // same process and can load the closed session.
    lease_a.release().await.expect("release a");
    assert!(terminator.killed_pids().is_empty());
    assert_eq!(
        stop_reason(
            &lease_b
                .prompt(prompt_params(&two_id, "survived close"))
                .await
                .expect("survived")
        ),
        "end_turn"
    );
    assert!(b.failures().is_empty());

    let resumed = pool
        .acquire(launch.clone(), a.callbacks(false))
        .await
        .expect("resumed lease");
    assert_eq!(resumed.pid(), lease_b.pid());
    resumed
        .load_session(json!({"sessionId": one_id, "cwd": "one", "mcpServers": []}))
        .await
        .expect("load session");
    let last_a = a.events().last().cloned().expect("replay event");
    assert_eq!(last_a["sessionId"], json!(one_id));
    assert_eq!(event_text(&last_a), format!("replay:{one_id}"));
    // Idempotent release.
    lease_a.release().await.expect("release a twice");

    resumed.release().await.expect("release resumed");
    assert!(terminator.killed_pids().is_empty());
    lease_b.release().await.expect("release last");
    let killed = terminator.killed_pids();
    assert_eq!(killed, vec![lease_b.pid()]);
    assert!(a.failures().is_empty());
    assert!(b.failures().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn environment_and_parallel_isolated_acquisitions_get_distinct_processes() {
    let terminator = Arc::new(MockProcessTreeTerminator::new());
    let pool = AdapterPool::new(terminator_dyn(&terminator));
    let launch_a = base_launch();
    let mut env_b = current_env();
    env_b.insert("MOCK_ACCOUNT".to_string(), "different".to_string());
    let launch_b = Launch {
        env: env_b,
        ..launch_a.clone()
    };
    let mut isolated = launch_a.clone();
    isolated.shared = false;
    let lease_a = pool
        .acquire(launch_a.clone(), Observer::new(false).callbacks(false))
        .await
        .expect("lease a");
    let lease_b = pool
        .acquire(launch_b, Observer::new(false).callbacks(false))
        .await
        .expect("lease b");
    let lease_isolated = pool
        .acquire(isolated, Observer::new(false).callbacks(false))
        .await
        .expect("isolated lease");
    assert_ne!(lease_a.pid(), lease_b.pid());
    assert_ne!(lease_a.pid(), lease_isolated.pid());
    assert_ne!(lease_b.pid(), lease_isolated.pid());
    lease_a.release().await.expect("release a");
    lease_b.release().await.expect("release b");
    lease_isolated.release().await.expect("release isolated");
    assert_eq!(terminator.killed_pids().len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_and_released_session_ids_are_denied() {
    let terminator = Arc::new(MockProcessTreeTerminator::new());
    let pool = AdapterPool::new(terminator_dyn(&terminator));
    let launch = base_launch();
    let a = Observer::new(true);
    let b = Observer::new(true);
    let (lease_a, lease_b) = tokio::join!(
        pool.acquire(launch.clone(), a.callbacks(true)),
        pool.acquire(launch.clone(), b.callbacks(true))
    );
    let lease_a = lease_a.expect("lease a");
    let lease_b = lease_b.expect("lease b");
    assert_eq!(lease_a.pid(), lease_b.pid());
    let one_id = session_id(
        &lease_a
            .new_session(json!({"cwd": "one", "mcpServers": []}))
            .await
            .expect("session one"),
    );
    let two_id = session_id(
        &lease_b
            .new_session(json!({"cwd": "two", "mcpServers": []}))
            .await
            .expect("session two"),
    );

    // Filesystem capabilities are advertised and requests route to the owner.
    lease_a
        .prompt(prompt_params(&one_id, "capabilities"))
        .await
        .expect("capabilities");
    let capabilities: Value =
        serde_json::from_str(&event_text(&a.events().last().cloned().expect("event")))
            .expect("capabilities json");
    assert_eq!(
        capabilities["clientCapabilities"]["fs"],
        json!({"readTextFile": true, "writeTextFile": true})
    );

    lease_a
        .prompt(prompt_params(&one_id, "fs:read:{\"path\":\"/one.txt\"}"))
        .await
        .expect("fs read");
    assert_eq!(
        a.reads()
            .last()
            .and_then(|request| request["path"].as_str()),
        Some("/one.txt")
    );
    let answer: Value =
        serde_json::from_str(&event_text(&a.events().last().cloned().expect("event")))
            .expect("fs answer");
    assert_eq!(
        answer,
        json!({"ok": true, "result": {"content": "read:/one.txt"}})
    );
    lease_a
        .prompt(prompt_params(
            &one_id,
            "fs:write:{\"path\":\"/one.txt\",\"content\":\"updated\"}",
        ))
        .await
        .expect("fs write");
    assert_eq!(
        a.writes()
            .last()
            .and_then(|request| request["content"].as_str()),
        Some("updated")
    );

    lease_b
        .prompt(prompt_params(
            &two_id,
            "fs:read:{\"sessionId\":\"unknown\",\"path\":\"/missing.txt\"}",
        ))
        .await
        .expect("unknown fs read");
    let denied: Value =
        serde_json::from_str(&event_text(&b.events().last().cloned().expect("event")))
            .expect("denied answer");
    assert_eq!(denied["ok"], json!(false));
    assert!(denied["error"]
        .as_str()
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("access denied"));

    // A released session's route is gone: siblings can no longer use it.
    lease_a.release().await.expect("release a");
    lease_b
        .prompt(prompt_params(
            &two_id,
            &format!("fs:read:{{\"sessionId\":\"{one_id}\",\"path\":\"/one.txt\"}}"),
        ))
        .await
        .expect("released fs read");
    let closed: Value =
        serde_json::from_str(&event_text(&b.events().last().cloned().expect("event")))
            .expect("closed answer");
    assert_eq!(closed["ok"], json!(false));
    assert!(closed["error"]
        .as_str()
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("access denied"));

    // Unknown permission session ids are cancelled without touching an owner.
    lease_b
        .prompt(prompt_params(&two_id, "permission:unknown"))
        .await
        .expect("unknown permission");
    let cancelled: Value =
        serde_json::from_str(&event_text(&b.events().last().cloned().expect("event")))
            .expect("cancelled answer");
    assert_eq!(cancelled, json!({"outcome": {"outcome": "cancelled"}}));
    assert!(!b.permissions().contains(&"unknown".to_string()));

    lease_b
        .prompt(prompt_params(&two_id, "permission"))
        .await
        .expect("known permission");
    assert_eq!(b.permissions(), vec![two_id.clone()]);

    lease_b.release().await.expect("release b");
    assert_eq!(terminator.killed_pids(), vec![lease_b.pid()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_close_drains_process_without_killing_sibling() {
    let terminator = Arc::new(MockProcessTreeTerminator::new());
    let pool = AdapterPool::new(terminator_dyn(&terminator));
    let mut env = current_env();
    env.insert("MOCK_FAIL_CLOSE".to_string(), "1".to_string());
    let launch = Launch {
        env,
        ..base_launch()
    };
    let a = Observer::new(false);
    let b = Observer::new(false);
    let (lease_a, lease_b) = tokio::join!(
        pool.acquire(launch.clone(), a.callbacks(false)),
        pool.acquire(launch.clone(), b.callbacks(false))
    );
    let lease_a = lease_a.expect("lease a");
    let lease_b = lease_b.expect("lease b");
    assert_eq!(lease_a.pid(), lease_b.pid());
    lease_a
        .new_session(json!({"cwd": "one", "mcpServers": []}))
        .await
        .expect("session one");
    let two_id = session_id(
        &lease_b
            .new_session(json!({"cwd": "two", "mcpServers": []}))
            .await
            .expect("session two"),
    );
    lease_a
        .release()
        .await
        .expect("release a with failed close");
    // The sibling keeps working on the drained process.
    assert_eq!(
        stop_reason(
            &lease_b
                .prompt(prompt_params(&two_id, "survived"))
                .await
                .expect("survived")
        ),
        "end_turn"
    );
    // New chats do not enter the drained process.
    let third = pool
        .acquire(launch.clone(), Observer::new(false).callbacks(false))
        .await
        .expect("third lease");
    assert_ne!(third.pid(), lease_b.pid());
    third.release().await.expect("release third");
    lease_b.release().await.expect("release b");
    assert!(a.failures().is_empty());
    assert!(b.failures().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transport_failure_fails_every_bound_owner_and_rejects_pending_requests() {
    let terminator = Arc::new(MockProcessTreeTerminator::new());
    let pool = AdapterPool::new(terminator_dyn(&terminator));
    let launch = base_launch();
    let a = Observer::new(false);
    let b = Observer::new(false);
    let (lease_a, lease_b) = tokio::join!(
        pool.acquire(launch.clone(), a.callbacks(false)),
        pool.acquire(launch.clone(), b.callbacks(false))
    );
    let lease_a = lease_a.expect("lease a");
    let lease_b = lease_b.expect("lease b");
    let old_pid = lease_a.pid();
    let one_id = session_id(
        &lease_a
            .new_session(json!({"cwd": "one", "mcpServers": []}))
            .await
            .expect("session one"),
    );
    let two_id = session_id(
        &lease_b
            .new_session(json!({"cwd": "two", "mcpServers": []}))
            .await
            .expect("session two"),
    );

    let crash = lease_a.prompt(prompt_params(&one_id, "crash"));
    let held = lease_b.prompt(prompt_params(&two_id, "hold"));
    let (crash_result, held_result) = tokio::join!(crash, held);
    let crash_error = crash_result.expect_err("crash must fail");
    assert_eq!(crash_error.code(), "acp");
    let held_error = held_result.expect_err("held prompt must fail");
    assert_eq!(held_error.code(), "acp");

    wait_until(
        || !a.failures().is_empty() && !b.failures().is_empty(),
        "failure callbacks",
    )
    .await;
    assert_eq!(a.failures().len(), 1);
    assert_eq!(b.failures().len(), 1);
    assert!(!a.failures()[0].is_empty());
    wait_until(
        || terminator.killed_pids().contains(&old_pid),
        "terminator called",
    )
    .await;

    // Next acquire starts a fresh process.
    let replacement_observer = Observer::new(false);
    let replacement = pool
        .acquire(launch.clone(), replacement_observer.callbacks(false))
        .await
        .expect("replacement lease");
    assert_ne!(replacement.pid(), old_pid);
    replacement.release().await.expect("release replacement");
    assert!(replacement_observer.failures().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn isolated_probe_caches_options_and_one_shot_returns_assistant_text() {
    let db = SqliteDatabase::open_in_memory().expect("open database");
    init_sqlite_schema(&db).expect("schema fixture");
    let repository = Arc::new(SqliteAgentSessionsRepository::new(db));
    let repository_dyn: Arc<dyn AgentSessionsRepository> = repository.clone();
    let lookup = Arc::new(MockAgentConfigLookup::new());
    let config = plangent_agents::models::AgentRuntimeConfig {
        id: "agent-probe".to_string(),
        name: "Probe".to_string(),
        acp_command: "node".to_string(),
        acp_args: vec![script_path(), "--commands".to_string()],
        env: BTreeMap::new(),
        use_proxy: false,
        command: "node".to_string(),
        update_command: String::new(),
        model: String::new(),
        reasoning_effort: String::new(),
        preset_acp_command: None,
        preset_acp_args: Vec::new(),
    };
    let mut one_shot_config = config.clone();
    one_shot_config.id = "agent-one-shot".to_string();
    one_shot_config.acp_args = vec![script_path(), "--no-early".to_string()];
    lookup.insert(config);
    lookup.insert(one_shot_config);
    let configs: Arc<dyn AgentConfigLookup> = lookup.clone();
    let data_dir = tempfile::tempdir().expect("data dir");
    let env = LaunchEnv::new(
        ProxyGateway::new(),
        Arc::new(MockProxyConfigLookup::new()),
        current_env(),
        data_dir.path().to_path_buf(),
    );
    let terminator = Arc::new(MockProcessTreeTerminator::new());
    let terminator_dyn = terminator_dyn(&terminator);
    let probe = ProbeService::new(
        configs.clone(),
        repository_dyn.clone(),
        env.clone(),
        terminator_dyn.clone(),
    );
    assert!(probe
        .cached_agent_options("agent-probe")
        .expect("cached empty")
        .is_none());

    let first = probe
        .probe_agent_options("agent-probe", false, "1.0.0")
        .await
        .expect("first probe");
    let commands = first.commands.clone().expect("commands captured");
    assert!(commands
        .iter()
        .any(|command| command["name"] == json!("help")));
    assert_eq!(
        first.capabilities,
        Some(json!({"loadSession": true, "mcpHttp": true}))
    );
    let launch = first.launch.clone().expect("launch signature");
    assert!(launch.contains("node"));
    assert!(first.at > 0);
    let raw: Value = serde_json::from_str(
        &repository
            .read_agent_options("agent-probe")
            .expect("raw")
            .expect("stored"),
    )
    .expect("cached json");
    assert_eq!(raw["launch"], json!(launch));
    assert_eq!(raw["commands"][0]["name"], json!("help"));
    assert_eq!(terminator.killed_pids().len(), 1);

    let cached = probe
        .cached_agent_options("agent-probe")
        .expect("cached")
        .expect("cached options");
    assert_eq!(cached.launch, first.launch);
    assert_eq!(cached.commands, first.commands);
    let second = probe
        .probe_agent_options("agent-probe", false, "1.0.0")
        .await
        .expect("cached probe");
    assert_eq!(second.at, first.at);
    assert_eq!(
        terminator.killed_pids().len(),
        1,
        "cache hit must not spawn"
    );

    let refreshed = probe
        .probe_agent_options("agent-probe", true, "1.0.0")
        .await
        .expect("refresh probe");
    assert_eq!(refreshed.launch, first.launch);
    assert_eq!(refreshed.commands, first.commands);
    assert_eq!(terminator.killed_pids().len(), 2);

    let one_shot = OneShotService::new(configs.clone(), env.clone(), terminator_dyn.clone());
    let workspace = tempfile::tempdir().expect("workspace");
    let result = one_shot
        .run_one_shot(OneShotRequest {
            agent_id: "agent-one-shot".to_string(),
            cwd: workspace.path().to_path_buf(),
            extra_env: BTreeMap::new(),
            prompt: "say hi".to_string(),
            model: None,
            effort: None,
            timeout_ms: Some(5_000),
            client_version: "1.0.0".to_string(),
        })
        .await
        .expect("one shot");
    assert_eq!(result, "hello world");
    assert_eq!(terminator.killed_pids().len(), 3);

    // Missing launch command maps to agent_cli_missing with the install plan.
    let missing = plangent_agents::models::AgentRuntimeConfig {
        id: "agent-missing".to_string(),
        name: "Missing".to_string(),
        acp_command: "definitely-missing-acp-cli".to_string(),
        acp_args: Vec::new(),
        env: BTreeMap::new(),
        use_proxy: false,
        command: "definitely-missing-acp-cli".to_string(),
        update_command: "npm install -g missing-acp-cli@1.2.3".to_string(),
        model: String::new(),
        reasoning_effort: String::new(),
        preset_acp_command: None,
        preset_acp_args: Vec::new(),
    };
    lookup.insert(missing);
    let error = probe
        .probe_agent_options("agent-missing", false, "1.0.0")
        .await
        .expect_err("missing cli");
    match error {
        AgentsError::CliMissing {
            command,
            install: Some(install),
            ..
        } => {
            assert_eq!(command, "definitely-missing-acp-cli");
            assert_eq!(install.package, "missing-acp-cli@1.2.3");
            assert_eq!(install.bin, "definitely-missing-acp-cli");
        }
        other => panic!("unexpected error: {other:?}"),
    }
}
