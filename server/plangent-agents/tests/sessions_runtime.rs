//! Integration tests of the session runtime and `Agents` facade over real
//! SQLite, a real stdio mock ACP adapter, temporary filesystem and a mocked
//! host-callback boundary.

mod support;

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use plangent_agents::models::{
    AgentRuntimeConfig, AgentSessionRecord, AgentsError, CreateSessionInput, FsAuthDecision,
    FsAuthRequest, PermissionAuthRequest, PermissionAuthResponse, SessionEventRecord,
    SessionIdlePolicy, SessionPatch, TurnLaunchContext, TurnSignal,
};
use plangent_agents::repositories::sqlite::{init_sqlite_schema, SqliteAgentSessionsRepository};
use plangent_agents::repositories::{AgentSessionsRepository, SessionHostCallbacks};
use plangent_agents::test_support::MockReviewSessionCleaner;
use plangent_agents::{Agents, AgentsConfig};
use plangent_platform::db::sqlite::SqliteDatabase;
use serde_json::{json, Value};
use support::TestSettings;
use tokio::sync::{mpsc, Semaphore};

fn script_path() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("support")
        .join("mock_acp_agent.cjs")
        .to_string_lossy()
        .into_owned()
}

fn wall_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

struct DropFlag<'a>(&'a AtomicBool);

impl Drop for DropFlag<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct TestCallbacks {
    events: Mutex<Vec<(String, SessionEventRecord)>>,
    updates: Mutex<Vec<AgentSessionRecord>>,
    signals: Mutex<Vec<(String, TurnSignal)>>,
    stream_deltas: Mutex<Vec<(String, String, String)>>,
    queue_changes: Mutex<Vec<String>>,
    permission_entered: mpsc::UnboundedSender<(String, PermissionAuthRequest)>,
    permission_block: AtomicBool,
    permission_release: Semaphore,
    permission_response: Mutex<PermissionAuthResponse>,
    permission_dropped: AtomicBool,
    fs_requests: Mutex<Vec<(String, FsAuthRequest)>>,
    fs_decision: Mutex<FsAuthDecision>,
    fs_actions: Mutex<VecDeque<Box<dyn FnOnce() + Send>>>,
}

impl TestCallbacks {
    fn new(sender: mpsc::UnboundedSender<(String, PermissionAuthRequest)>) -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            updates: Mutex::new(Vec::new()),
            signals: Mutex::new(Vec::new()),
            stream_deltas: Mutex::new(Vec::new()),
            queue_changes: Mutex::new(Vec::new()),
            permission_entered: sender,
            permission_block: AtomicBool::new(false),
            permission_release: Semaphore::new(0),
            permission_response: Mutex::new(PermissionAuthResponse {
                outcome: json!({"outcome": "selected", "optionId": "yes"}),
                _meta: None,
            }),
            permission_dropped: AtomicBool::new(false),
            fs_requests: Mutex::new(Vec::new()),
            fs_decision: Mutex::new(FsAuthDecision::Allow),
            fs_actions: Mutex::new(VecDeque::new()),
        }
    }

    fn event_texts(&self, session_id: &str, event_type: &str) -> Vec<String> {
        self.events
            .lock()
            .expect("events mutex")
            .iter()
            .filter(|(id, event)| id == session_id && event.event_type == event_type)
            .filter_map(|(_, event)| event.payload.get("text").and_then(Value::as_str))
            .map(str::to_string)
            .collect()
    }

    fn signals_for(&self, session_id: &str) -> Vec<TurnSignal> {
        self.signals
            .lock()
            .expect("signals mutex")
            .iter()
            .filter(|(id, _)| id == session_id)
            .map(|(_, signal)| signal.clone())
            .collect()
    }

    fn push_fs_action(&self, action: impl FnOnce() + Send + 'static) {
        self.fs_actions
            .lock()
            .expect("fs actions mutex")
            .push_back(Box::new(action));
    }
}

#[async_trait::async_trait]
impl SessionHostCallbacks for TestCallbacks {
    fn on_session_event(&self, session_id: &str, event: &SessionEventRecord) {
        self.events
            .lock()
            .expect("events mutex")
            .push((session_id.to_string(), event.clone()));
    }

    fn on_session_updated(&self, session: &AgentSessionRecord) {
        self.updates
            .lock()
            .expect("updates mutex")
            .push(session.clone());
    }

    fn on_turn_signal(&self, session_id: &str, signal: TurnSignal) {
        self.signals
            .lock()
            .expect("signals mutex")
            .push((session_id.to_string(), signal));
    }

    fn on_stream_delta(&self, session_id: &str, kind: &str, text: &str) {
        self.stream_deltas
            .lock()
            .expect("stream deltas mutex")
            .push((session_id.to_string(), kind.to_string(), text.to_string()));
    }

    fn on_queue_changed(&self, session_id: &str) {
        self.queue_changes
            .lock()
            .expect("queue changes mutex")
            .push(session_id.to_string());
    }

    async fn authorize_permission(
        &self,
        session_id: &str,
        request: PermissionAuthRequest,
    ) -> plangent_agents::AgentsResult<PermissionAuthResponse> {
        let _ = self
            .permission_entered
            .send((session_id.to_string(), request));
        if self.permission_block.load(Ordering::SeqCst) {
            let _flag = DropFlag(&self.permission_dropped);
            self.permission_release
                .acquire()
                .await
                .map_err(|_| AgentsError::internal("permission gate closed"))?
                .forget();
        }
        Ok(self
            .permission_response
            .lock()
            .expect("permission response mutex")
            .clone())
    }

    async fn authorize_fs(
        &self,
        session_id: &str,
        request: FsAuthRequest,
    ) -> plangent_agents::AgentsResult<FsAuthDecision> {
        self.fs_requests
            .lock()
            .expect("fs requests mutex")
            .push((session_id.to_string(), request));
        if let Some(action) = self
            .fs_actions
            .lock()
            .expect("fs actions mutex")
            .pop_front()
        {
            action();
        }
        Ok(self.fs_decision.lock().expect("fs decision mutex").clone())
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    repo: Arc<SqliteAgentSessionsRepository>,
    agents: Arc<Agents>,
    settings: TestSettings,
    callbacks: Arc<TestCallbacks>,
    permission_rx: mpsc::UnboundedReceiver<(String, PermissionAuthRequest)>,
    cwd: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let db = SqliteDatabase::open_in_memory().expect("open database");
        init_sqlite_schema(&db).expect("schema fixture");
        let repo = Arc::new(SqliteAgentSessionsRepository::new(db));
        let settings = TestSettings::new();
        let (permission_tx, permission_rx) = mpsc::unbounded_channel();
        let callbacks = Arc::new(TestCallbacks::new(permission_tx));
        let cwd = temp.path().join("workspace");
        std::fs::create_dir_all(&cwd).expect("workspace dir");
        let data_dir = temp.path().join("data");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let agents = Arc::new(Agents::new(AgentsConfig {
            repository: repo.clone(),
            settings: settings.settings(),
            review_cleaner: Arc::new(MockReviewSessionCleaner::new()),
            callbacks: Some(callbacks.clone()),
            base_env: std::env::vars().collect(),
            data_dir,
        }));
        Self {
            _temp: temp,
            repo,
            agents,
            settings,
            callbacks,
            permission_rx,
            cwd,
        }
    }

    fn add_agent(&self, id: &str, name: &str, extra_args: &[&str], model: &str) {
        let mut args = vec![script_path()];
        args.extend(extra_args.iter().map(|value| (*value).to_string()));
        self.settings.insert_agent(&AgentRuntimeConfig {
            id: id.to_string(),
            name: name.to_string(),
            acp_command: "node".to_string(),
            acp_args: args,
            env: BTreeMap::new(),
            use_proxy: false,
            command: "node".to_string(),
            update_command: String::new(),
            model: model.to_string(),
            reasoning_effort: String::new(),
            preset_acp_command: None,
            preset_acp_args: Vec::new(),
        });
    }

    fn context(&self, text: &str) -> TurnLaunchContext {
        turn_context(&self.cwd, text)
    }

    fn create_session(
        &self,
        agent_id: &str,
        role: &str,
        policy: &str,
        metadata: Value,
    ) -> AgentSessionRecord {
        self.agents
            .create_session(CreateSessionInput {
                project_id: Some("project-1".to_string()),
                task_id: None,
                step_ids: Vec::new(),
                role: role.to_string(),
                agent_id: agent_id.to_string(),
                model: String::new(),
                title: None,
                policy: policy.to_string(),
                metadata,
            })
            .expect("create session")
    }
}

fn turn_context(cwd: &Path, text: &str) -> TurnLaunchContext {
    TurnLaunchContext {
        cwd: cwd.to_path_buf(),
        extra_env: BTreeMap::new(),
        mcp_servers: Vec::new(),
        native_tool_hook_url: None,
        native_tool_bearer_token: None,
        deny_file_globs: Vec::new(),
        content_blocks: vec![json!({"type": "text", "text": text})],
        prompt_blocks: None,
        git_for_turn: false,
        discuss: false,
        ignore_readonly_preferred_mode: false,
        briefing: false,
        idle_policy: SessionIdlePolicy::default(),
        turn_end_status: "ready".to_string(),
        turn_end_reason: String::new(),
        auto_title: true,
        client_version: "1.0.0".to_string(),
    }
}

async fn wait_for<F: Fn() -> bool>(predicate: F, label: &str) {
    for _ in 0..2000 {
        if predicate() {
            return;
        }
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    panic!("timed out waiting for {label}");
}

async fn wait_for_paused<F: Fn() -> bool>(predicate: F, label: &str) {
    for _ in 0..20000 {
        if predicate() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("timed out waiting for {label}");
}

fn assistant_texts(agents: &Agents, session_id: &str) -> String {
    agents
        .history(session_id)
        .expect("history")
        .into_iter()
        .filter(|event| event.event_type == "assistant")
        .filter_map(|event| {
            event
                .payload
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect::<Vec<_>>()
        .join("")
}

#[tokio::test]
async fn full_turn_cycle_persists_events_streams_text_and_resolves_acp_session() {
    let fixture = Fixture::new();
    fixture.add_agent("agent-a", "Agent A", &[], "model-a");
    let session = fixture.create_session("agent-a", "chat", "ask", Value::Null);

    let outcome = fixture
        .agents
        .run_turn(&session.id, fixture.context("echo:hello"))
        .await
        .expect("turn outcome");
    assert_eq!(outcome.stop_reason, "end_turn");
    assert!(!fixture.agents.session_turn_active(&session.id));

    let stored = fixture.agents.get_session(&session.id).expect("stored");
    assert_eq!(stored.status, "ready");
    assert_eq!(stored.title, "echo:hello");
    assert_eq!(stored.acp_session_id.as_deref(), Some("session-1"));
    assert_eq!(
        fixture
            .agents
            .resolve_session_by_acp_id("session-1")
            .as_deref(),
        Some(session.id.as_str())
    );
    let history = fixture.agents.history(&session.id).expect("history");
    assert_eq!(
        history
            .iter()
            .filter(|event| event.event_type == "user")
            .count(),
        1
    );
    assert!(history
        .iter()
        .any(|event| event.event_type == "turn_end"
            && event.payload["stopReason"] == json!("end_turn")));
    assert!(assistant_texts(&fixture.agents, &session.id).contains("hello"));
    let callback_texts = fixture.callbacks.event_texts(&session.id, "assistant");
    assert!(callback_texts.iter().any(|text| text.contains("hello")));
    assert!(fixture
        .callbacks
        .stream_deltas
        .lock()
        .expect("stream deltas mutex")
        .iter()
        .any(|(id, kind, text)| id == &session.id && kind == "assistant" && text == "hello"));
    assert!(fixture
        .callbacks
        .signals_for(&session.id)
        .contains(&TurnSignal::TurnEnd));
    assert!(fixture
        .callbacks
        .updates
        .lock()
        .expect("updates mutex")
        .iter()
        .any(|updated| updated.id == session.id && updated.status == "ready"));

    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn concurrent_prompts_are_serialized_through_agent_prompt_queue() {
    let mut fixture = Fixture::new();
    fixture.add_agent("agent-a", "Agent A", &[], "model-a");
    fixture
        .callbacks
        .permission_block
        .store(true, Ordering::SeqCst);
    let session = fixture.create_session("agent-a", "chat", "ask", Value::Null);

    let first_handle = {
        let agents = fixture.agents.clone();
        let session_id = session.id.clone();
        let context = fixture.context("permission");
        tokio::spawn(async move { agents.run_turn(&session_id, context).await })
    };
    let (_, request) = fixture
        .permission_rx
        .recv()
        .await
        .expect("permission request");
    assert_eq!(request.tool_call["toolCallId"], json!("session-1"));
    assert!(fixture.agents.session_turn_active(&session.id));

    let second_handle = {
        let agents = fixture.agents.clone();
        let session_id = session.id.clone();
        let context = fixture.context("echo:queued");
        tokio::spawn(async move { agents.run_turn(&session_id, context).await })
    };
    wait_for(
        || {
            fixture
                .agents
                .queued_prompts(&session.id)
                .map(|queue| queue.len() == 1)
                .unwrap_or(false)
        },
        "queued prompt",
    )
    .await;
    assert!(!second_handle.is_finished());
    let queued = fixture.agents.queued_prompts(&session.id).expect("queue");
    fixture
        .agents
        .edit_queued_prompt(
            &session.id,
            &queued[0].id,
            Some(r#"{"content":[{"type":"text","text":"echo:edited"}],"gitForTurn":true}"#),
        )
        .expect("edit queued prompt");

    fixture.callbacks.permission_release.add_permits(1);
    let first_outcome = first_handle.await.expect("first join").expect("first turn");
    assert_eq!(first_outcome.stop_reason, "end_turn");
    let second_outcome = second_handle
        .await
        .expect("second join")
        .expect("second turn");
    assert_eq!(second_outcome.stop_reason, "end_turn");
    assert!(fixture
        .agents
        .queued_prompts(&session.id)
        .expect("queue")
        .is_empty());
    let user_texts: Vec<String> = fixture
        .agents
        .history(&session.id)
        .expect("history")
        .into_iter()
        .filter(|event| event.event_type == "user")
        .filter_map(|event| {
            event
                .payload
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();
    assert_eq!(user_texts, vec!["permission", "echo:edited"]);
    assert!(assistant_texts(&fixture.agents, &session.id).contains("edited"));
    assert!(fixture
        .callbacks
        .signals_for(&session.id)
        .contains(&TurnSignal::TurnStart {
            text: "echo:edited".to_string(),
            git_for_turn: true,
        }));

    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn cancel_session_interrupts_pending_permission_authorization() {
    let mut fixture = Fixture::new();
    fixture.add_agent("agent-a", "Agent A", &[], "model-a");
    fixture
        .callbacks
        .permission_block
        .store(true, Ordering::SeqCst);
    let session = fixture.create_session("agent-a", "chat", "ask", Value::Null);

    let handle = {
        let agents = fixture.agents.clone();
        let session_id = session.id.clone();
        let context = fixture.context("permission");
        tokio::spawn(async move { agents.run_turn(&session_id, context).await })
    };
    let _ = fixture
        .permission_rx
        .recv()
        .await
        .expect("permission request");
    assert!(!fixture.callbacks.permission_dropped.load(Ordering::SeqCst));

    fixture
        .agents
        .cancel_session(&session.id)
        .await
        .expect("cancel session");
    wait_for(
        || fixture.callbacks.permission_dropped.load(Ordering::SeqCst),
        "authorization future dropped",
    )
    .await;
    let outcome = handle
        .await
        .expect("join")
        .expect("turn completed after cancel");
    assert!(!outcome.stop_reason.is_empty());
    wait_for(
        || {
            fixture
                .agents
                .get_session(&session.id)
                .map(|stored| stored.status == "ready")
                .unwrap_or(false)
        },
        "ready after cancel",
    )
    .await;

    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn switch_agent_closes_process_updates_record_and_preserves_history() {
    let fixture = Fixture::new();
    fixture.add_agent("agent-a", "Agent A", &[], "model-a");
    fixture.add_agent("agent-b", "Agent B", &[], "model-b");
    let session = fixture.create_session(
        "agent-a",
        "chat",
        "ask",
        json!({
            "configOptions": [{"id": "mode", "category": "mode", "currentValue": "plan"}],
            "modes": {"currentModeId": "plan"},
            "preferredMode": "plan",
            "keep": "me"
        }),
    );
    fixture
        .agents
        .run_turn(&session.id, fixture.context("echo:first"))
        .await
        .expect("first turn");
    assert!(assistant_texts(&fixture.agents, &session.id).contains("first"));

    let switched = fixture
        .agents
        .switch_agent(&session.id, "agent-b")
        .await
        .expect("switch agent");
    assert_eq!(switched.agent_id, "agent-b");
    assert_eq!(switched.model, "model-b");
    assert_eq!(switched.acp_session_id, None);
    assert_eq!(switched.status, "ready");
    assert_eq!(switched.metadata["needsContext"], json!(true));
    assert_eq!(switched.metadata["briefed"], json!(false));
    assert_eq!(switched.metadata["keep"], json!("me"));
    assert!(switched.metadata.get("configOptions").is_none());
    assert!(switched.metadata.get("modes").is_none());
    assert!(switched.metadata.get("preferredMode").is_none());
    let notice = fixture
        .agents
        .history(&session.id)
        .expect("history")
        .into_iter()
        .find(|event| {
            event.event_type == "notice"
                && event.payload["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("Agent B"))
        });
    assert!(notice.is_some());

    fixture
        .agents
        .run_turn(&session.id, fixture.context("echo:second"))
        .await
        .expect("second turn");
    assert!(assistant_texts(&fixture.agents, &session.id).contains("second"));
    let stored = fixture.agents.get_session(&session.id).expect("stored");
    assert_eq!(stored.agent_id, "agent-b");
    assert_ne!(stored.acp_session_id, None);

    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn missing_conversation_starts_fresh_and_requests_context_replay() {
    let fixture = Fixture::new();
    fixture.add_agent("agent-a", "Agent A", &[], "model-a");
    let session = fixture.create_session("agent-a", "chat", "ask", Value::Null);
    fixture
        .agents
        .add_event(&session.id, "user", json!({"text": "before"}))
        .expect("user event");
    fixture
        .agents
        .add_event(&session.id, "assistant", json!({"text": "answer"}))
        .expect("assistant event");
    fixture
        .agents
        .update_session(
            &session.id,
            SessionPatch {
                acp_session_id: Some("missing-session".to_string()),
                ..SessionPatch::default()
            },
            false,
        )
        .expect("preset acp id");

    let started = fixture
        .agents
        .start_session(&session.id, fixture.context("echo:after"))
        .await
        .expect("session starts afresh");
    assert_eq!(started.acp_session_id.as_deref(), Some("session-1"));
    let stored = fixture.agents.get_session(&session.id).expect("stored");
    assert_eq!(stored.status, "ready");
    assert_eq!(stored.acp_session_id.as_deref(), Some("session-1"));
    assert_eq!(stored.metadata["needsContext"], json!(true));
    let notices: Vec<String> = fixture
        .agents
        .history(&session.id)
        .expect("history")
        .into_iter()
        .filter(|event| event.event_type == "notice")
        .filter_map(|event| {
            event
                .payload
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();
    assert!(
        notices
            .iter()
            .any(|text| text.contains("не нашёл прежнюю сессию")),
        "notices: {notices:?}"
    );

    fixture
        .agents
        .run_turn(&session.id, fixture.context("echo:after"))
        .await
        .expect("fresh turn");
    assert!(assistant_texts(&fixture.agents, &session.id).contains("after"));
    let stored = fixture
        .agents
        .get_session(&session.id)
        .expect("stored after turn");
    assert_eq!(stored.metadata["needsContext"], json!(false));

    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn deleting_a_session_removes_antigravity_state() {
    let fixture = Fixture::new();
    fixture.add_agent("agent-a", "Agent A", &[], "model-a");
    let session = fixture.create_session("agent-a", "chat", "ask", Value::Null);
    let state = fixture
        ._temp
        .path()
        .join("data")
        .join("antigravity")
        .join(&session.id);
    std::fs::create_dir_all(&state).expect("state dir");
    std::fs::write(state.join("conversation.db"), "history").expect("state file");

    fixture
        .agents
        .delete_session(&session.id)
        .await
        .expect("delete session");
    assert!(!state.exists());
    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn process_crash_marks_error_requests_needs_context_and_recovers() {
    let fixture = Fixture::new();
    fixture.add_agent("agent-a", "Agent A", &[], "model-a");
    let session = fixture.create_session("agent-a", "chat", "ask", Value::Null);
    fixture
        .agents
        .run_turn(&session.id, fixture.context("echo:before"))
        .await
        .expect("first turn");
    assert!(assistant_texts(&fixture.agents, &session.id).contains("before"));

    let crashed = fixture
        .agents
        .run_turn(&session.id, fixture.context("crash"))
        .await;
    assert!(crashed.is_err(), "crash must fail the turn");
    let failed = fixture
        .agents
        .get_session(&session.id)
        .expect("failed session");
    assert_eq!(failed.status, "error");
    assert!(!failed.reason.is_empty());
    assert_eq!(failed.metadata["needsContext"], json!(true));
    assert!(fixture
        .callbacks
        .signals_for(&session.id)
        .iter()
        .any(|signal| matches!(signal, TurnSignal::ErrorState { .. })));
    wait_for(
        || !fixture.agents.session_live(&session.id),
        "crashed process stopped",
    )
    .await;

    fixture
        .agents
        .run_turn(&session.id, fixture.context("echo:after"))
        .await
        .expect("recovered turn");
    let recovered = fixture.agents.get_session(&session.id).expect("recovered");
    assert_eq!(recovered.status, "ready");
    assert_eq!(recovered.metadata["needsContext"], json!(false));
    assert!(assistant_texts(&fixture.agents, &session.id).contains("after"));
    let turn_ends = fixture
        .agents
        .history(&session.id)
        .expect("history")
        .into_iter()
        .filter(|event| event.event_type == "turn_end")
        .count();
    assert_eq!(turn_ends, 2);

    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn idle_timers_release_finished_work_after_60s_and_chat_after_300s() {
    let fixture = Fixture::new();
    fixture.add_agent("agent-a", "Agent A", &[], "model-a");
    let finished_at = wall_now_ms();
    let executor = fixture.create_session(
        "agent-a",
        "executor",
        "ask",
        json!({"workFinishedAt": finished_at}),
    );
    let chat = fixture.create_session("agent-a", "chat", "ask", Value::Null);
    let mut executor_context = fixture.context("echo:executor");
    executor_context.idle_policy = SessionIdlePolicy {
        idle_timeout_ms: 300_000,
        work_finished_idle_timeout_ms: 60_000,
    };
    fixture
        .agents
        .run_turn(&executor.id, executor_context)
        .await
        .expect("executor turn");
    fixture
        .agents
        .run_turn(&chat.id, fixture.context("echo:chat"))
        .await
        .expect("chat turn");

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(59)).await;
    wait_for_paused(
        || fixture.agents.session_live(&executor.id) && fixture.agents.session_live(&chat.id),
        "no release before 60s",
    )
    .await;
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert!(fixture.agents.session_live(&executor.id));
    assert!(fixture.agents.session_live(&chat.id));

    tokio::time::advance(Duration::from_secs(2)).await;
    wait_for_paused(
        || !fixture.agents.session_live(&executor.id),
        "executor released after 60s",
    )
    .await;

    tokio::time::advance(Duration::from_secs(220)).await;
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert!(
        fixture.agents.session_live(&chat.id),
        "chat lives past its earlier deadline"
    );
    tokio::time::advance(Duration::from_secs(30)).await;
    wait_for_paused(
        || !fixture.agents.session_live(&chat.id),
        "chat released after 300s",
    )
    .await;

    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn pending_permission_holds_idle_release_until_turn_finishes() {
    let mut fixture = Fixture::new();
    fixture.add_agent("agent-a", "Agent A", &[], "model-a");
    fixture
        .callbacks
        .permission_block
        .store(true, Ordering::SeqCst);
    let session = fixture.create_session("agent-a", "chat", "ask", Value::Null);
    let handle = {
        let agents = fixture.agents.clone();
        let session_id = session.id.clone();
        let context = fixture.context("permission");
        tokio::spawn(async move { agents.run_turn(&session_id, context).await })
    };
    let _ = fixture
        .permission_rx
        .recv()
        .await
        .expect("permission request");

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(400)).await;
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
    assert!(
        fixture.agents.session_live(&session.id),
        "pending permission must hold idle release"
    );
    fixture.callbacks.permission_release.add_permits(1);
    let outcome = handle.await.expect("join").expect("turn");
    assert_eq!(outcome.stop_reason, "end_turn");
    tokio::time::advance(Duration::from_secs(310)).await;
    wait_for_paused(
        || !fixture.agents.session_live(&session.id),
        "released after permission resolved",
    )
    .await;

    fixture.agents.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
fn try_symlink_file(target: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

#[cfg(windows)]
fn try_symlink_file(target: &Path, link: &Path) -> bool {
    std::os::windows::fs::symlink_file(target, link).is_ok()
}

#[cfg(not(any(unix, windows)))]
fn try_symlink_file(_target: &Path, _link: &Path) -> bool {
    false
}

#[tokio::test]
async fn fs_authorization_resolves_physical_path_once_and_blocks_symlink_swap() {
    let fixture = Fixture::new();
    fixture.add_agent("agent-a", "Agent A", &[], "model-a");
    let session = fixture.create_session("agent-a", "chat", "ask", Value::Null);
    let real_dir = fixture.cwd.join("real");
    let other_dir = fixture.cwd.join("other");
    std::fs::create_dir_all(&real_dir).expect("real dir");
    std::fs::create_dir_all(&other_dir).expect("other dir");
    let real_file = real_dir.join("data.txt");
    let other_file = other_dir.join("data.txt");
    std::fs::write(&real_file, "ORIGINAL").expect("real file");
    std::fs::write(&other_file, "OTHER").expect("other file");
    let read_link = fixture.cwd.join("read-link.txt");
    if !try_symlink_file(&real_file, &read_link) {
        fixture.agents.shutdown().await.expect("shutdown");
        return;
    }
    let swap_read = {
        let link = read_link.clone();
        let to = other_file.clone();
        move || {
            let _ = std::fs::remove_file(&link);
            let _ = try_symlink_file(&to, &link);
        }
    };
    fixture.callbacks.push_fs_action(swap_read);
    fixture
        .agents
        .run_turn(
            &session.id,
            fixture.context(&format!("fs:read:{}", json!({"path": "read-link.txt"}))),
        )
        .await
        .expect("fs read turn");
    {
        let read_requests = fixture.callbacks.fs_requests.lock().expect("fs requests");
        let (_, request) = read_requests.first().expect("fs request");
        assert_eq!(
            request.path,
            std::fs::canonicalize(&real_file).expect("canonical real file")
        );
    }
    let transcript = assistant_texts(&fixture.agents, &session.id);
    let last_json = transcript
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|value| value.get("ok").is_some())
        .expect("fs response payload");
    assert_eq!(last_json["ok"], json!(true));
    assert_eq!(last_json["result"]["content"], json!("ORIGINAL"));

    let write_real = fixture.cwd.join("real").join("write-target.txt");
    let write_other = fixture.cwd.join("other").join("write-target.txt");
    std::fs::write(&write_real, "A").expect("write A");
    std::fs::write(&write_other, "B").expect("write B");
    let write_link = fixture.cwd.join("write-link.txt");
    if try_symlink_file(&write_real, &write_link) {
        let swap_write = {
            let link = write_link.clone();
            let to = write_other.clone();
            move || {
                let _ = std::fs::remove_file(&link);
                let _ = try_symlink_file(&to, &link);
            }
        };
        fixture.callbacks.push_fs_action(swap_write);
        fixture
            .agents
            .run_turn(
                &session.id,
                fixture.context(&format!(
                    "fs:write:{}",
                    json!({"path": "write-link.txt", "content": "NEW"})
                )),
            )
            .await
            .expect("fs write turn");
        assert_eq!(std::fs::read_to_string(&write_real).expect("read A"), "NEW");
        assert_eq!(std::fs::read_to_string(&write_other).expect("read B"), "B");
    }

    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn mutation_guard_rejects_active_work_and_closes_idle_sessions() {
    let mut fixture = Fixture::new();
    fixture.add_agent("agent-a", "Agent A", &[], "model-a");
    fixture
        .callbacks
        .permission_block
        .store(true, Ordering::SeqCst);
    let session = fixture.create_session("agent-a", "chat", "ask", Value::Null);
    let handle = {
        let agents = fixture.agents.clone();
        let session_id = session.id.clone();
        let context = fixture.context("permission");
        tokio::spawn(async move { agents.run_turn(&session_id, context).await })
    };
    let _ = fixture
        .permission_rx
        .recv()
        .await
        .expect("permission request");
    assert!(fixture.agents.session_turn_active(&session.id));
    let conflict = fixture
        .agents
        .acquire_agent_mutation_guard("agent-a")
        .await
        .expect_err("active turn blocks mutation");
    assert_eq!(conflict.code(), "conflict");
    assert_eq!(conflict.status(), 409);

    fixture
        .agents
        .cancel_session(&session.id)
        .await
        .expect("cancel");
    let _outcome = handle.await.expect("join").expect("cancelled turn");
    wait_for(
        || {
            fixture
                .agents
                .get_session(&session.id)
                .map(|stored| stored.status == "ready")
                .unwrap_or(false)
        },
        "ready before guard",
    )
    .await;

    let guard = fixture
        .agents
        .acquire_agent_mutation_guard("agent-a")
        .await
        .expect("idle agent guard");
    assert_eq!(guard.agent_id(), "agent-a");
    wait_for(
        || !fixture.agents.session_live(&session.id),
        "idle session closed",
    )
    .await;
    let blocked = fixture
        .agents
        .run_turn(&session.id, fixture.context("echo:blocked"))
        .await
        .expect_err("launch locked by guard");
    assert_eq!(blocked.code(), "conflict");
    drop(guard);

    fixture
        .agents
        .run_turn(&session.id, fixture.context("echo:allowed"))
        .await
        .expect("launch allowed after guard");
    assert!(assistant_texts(&fixture.agents, &session.id).contains("allowed"));

    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn agent_delete_and_update_hooks_clear_caches_and_record_history() {
    let fixture = Fixture::new();
    fixture.add_agent("agent-a", "Agent A", &[], "model-a");
    let session = fixture.create_session("agent-a", "chat", "ask", Value::Null);
    fixture
        .agents
        .run_turn(&session.id, fixture.context("echo:kept"))
        .await
        .expect("turn");

    fixture
        .repo
        .write_agent_options("agent-a", "{\"cached\":true}", 1)
        .expect("write options");
    fixture
        .agents
        .handle_agent_updated("agent-a", false, false)
        .expect("update unrelated");
    assert!(fixture
        .repo
        .read_agent_options("agent-a")
        .expect("read options")
        .is_some());
    fixture
        .agents
        .handle_agent_updated("agent-a", true, false)
        .expect("update connection");
    assert!(fixture
        .repo
        .read_agent_options("agent-a")
        .expect("read options")
        .is_none());

    fixture
        .repo
        .write_agent_options("agent-a", "{\"cached\":true}", 2)
        .expect("write options again");
    fixture
        .agents
        .handle_agent_deleted("agent-a", "Agent A")
        .expect("handle deleted");
    assert!(fixture
        .repo
        .read_agent_options("agent-a")
        .expect("read options")
        .is_none());
    let stored = fixture.agents.get_session(&session.id).expect("stored");
    assert_eq!(stored.metadata["deletedAgentName"], json!("Agent A"));
    assert!(assistant_texts(&fixture.agents, &session.id).contains("kept"));
    assert!(fixture
        .callbacks
        .updates
        .lock()
        .expect("updates mutex")
        .iter()
        .any(|updated| updated.id == session.id
            && updated.metadata["deletedAgentName"] == json!("Agent A")));

    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn shutdown_cancels_active_turns_and_stops_processes() {
    let mut fixture = Fixture::new();
    fixture.add_agent("agent-a", "Agent A", &[], "model-a");
    fixture
        .callbacks
        .permission_block
        .store(true, Ordering::SeqCst);
    let session = fixture.create_session("agent-a", "chat", "ask", Value::Null);
    let handle = {
        let agents = fixture.agents.clone();
        let session_id = session.id.clone();
        let context = fixture.context("permission");
        tokio::spawn(async move { agents.run_turn(&session_id, context).await })
    };
    let _ = fixture
        .permission_rx
        .recv()
        .await
        .expect("permission request");
    assert!(fixture.agents.session_turn_active(&session.id));
    fixture.agents.shutdown().await.expect("shutdown");
    let _ = handle.await.expect("join");
    assert!(!fixture.agents.session_turn_active(&session.id));
    wait_for(
        || !fixture.agents.session_live(&session.id),
        "process stopped by shutdown",
    )
    .await;
    fixture.agents.shutdown().await.expect("second shutdown");

    let after = fixture
        .agents
        .run_turn(&session.id, fixture.context("echo:after-shutdown"))
        .await;
    assert!(after.is_err());
}

#[tokio::test]
async fn missing_and_deleted_agents_cannot_launch_and_proxy_reads_current_settings() {
    let fixture = Fixture::new();
    let missing = fixture
        .agents
        .create_session(CreateSessionInput {
            project_id: Some("project-1".to_string()),
            task_id: None,
            step_ids: Vec::new(),
            role: "chat".to_string(),
            agent_id: "missing".to_string(),
            model: String::new(),
            title: None,
            policy: "ask".to_string(),
            metadata: Value::Null,
        })
        .expect_err("missing agent cannot create a session");
    assert_eq!(missing.code(), "validation");

    fixture.settings.insert_agent(&AgentRuntimeConfig {
        id: "agent-proxy".to_string(),
        name: "Proxy".to_string(),
        acp_command: "node".to_string(),
        acp_args: vec![script_path()],
        env: BTreeMap::new(),
        use_proxy: true,
        command: "node".to_string(),
        update_command: String::new(),
        model: String::new(),
        reasoning_effort: String::new(),
        preset_acp_command: None,
        preset_acp_args: Vec::new(),
    });
    fixture.settings.save_proxy_url("http://127.0.0.1:9");
    let resolved = fixture
        .agents
        .resolved_agent_env("agent-proxy", &BTreeMap::new())
        .await
        .expect("resolved proxy environment");
    let proxy = resolved
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("HTTPS_PROXY"))
        .map(|(_, value)| value.as_str())
        .expect("proxy environment variable");
    assert!(proxy.starts_with("http://plangent:"), "{proxy}");

    fixture.settings.save_proxy_url("");
    let unavailable = fixture
        .agents
        .resolved_agent_env("agent-proxy", &BTreeMap::new())
        .await
        .expect_err("cleared proxy blocks launches");
    assert_eq!(unavailable.code(), "proxy");

    fixture.settings.insert_agent(&AgentRuntimeConfig {
        id: "agent-deleted".to_string(),
        name: "Deleted".to_string(),
        acp_command: "node".to_string(),
        acp_args: vec![script_path()],
        env: BTreeMap::new(),
        use_proxy: false,
        command: "node".to_string(),
        update_command: String::new(),
        model: String::new(),
        reasoning_effort: String::new(),
        preset_acp_command: None,
        preset_acp_args: Vec::new(),
    });
    let session = fixture.create_session("agent-deleted", "chat", "ask", Value::Null);
    fixture.settings.soft_delete_agent("agent-deleted");
    fixture.settings.finish_agent_deletion("agent-deleted");
    let deleted = fixture
        .agents
        .start_session(&session.id, fixture.context("echo:deleted"))
        .await
        .expect_err("deleted agent cannot launch");
    assert_eq!(deleted.code(), "validation");
}

#[test]
fn nullable_project_and_role_listing_through_the_agents_facade() {
    let fixture = Fixture::new();
    fixture.add_agent("agent-chat", "Chat", &[], "");
    let global = fixture
        .agents
        .create_session(CreateSessionInput {
            project_id: None,
            task_id: None,
            step_ids: Vec::new(),
            role: "assistant".to_string(),
            agent_id: "agent-chat".to_string(),
            model: String::new(),
            title: None,
            policy: "read-only".to_string(),
            metadata: Value::Null,
        })
        .expect("global session");
    assert_eq!(global.project_id, None);
    assert_eq!(
        fixture
            .agents
            .get_session(&global.id)
            .expect("read global session")
            .project_id,
        None
    );

    let project_session = fixture.create_session("agent-chat", "chat", "ask", Value::Null);
    assert_eq!(project_session.project_id.as_deref(), Some("project-1"));

    let assistants = fixture
        .agents
        .list_sessions_by_role("assistant")
        .expect("assistant sessions");
    assert_eq!(
        assistants
            .iter()
            .map(|session| session.id.as_str())
            .collect::<Vec<_>>(),
        vec![global.id.as_str()]
    );
    assert_eq!(assistants[0].project_id, None);
    let chats = fixture
        .agents
        .list_sessions_by_role("chat")
        .expect("chat sessions");
    assert_eq!(
        chats
            .iter()
            .map(|session| session.id.as_str())
            .collect::<Vec<_>>(),
        vec![project_session.id.as_str()]
    );
    assert!(fixture
        .agents
        .list_sessions_by_role("missing")
        .expect("missing role")
        .is_empty());

    let all = fixture.agents.list_sessions(None).expect("all sessions");
    assert_eq!(all.len(), 2);
    let project_only = fixture
        .agents
        .list_sessions(Some("project-1"))
        .expect("project sessions");
    assert_eq!(
        project_only
            .iter()
            .map(|session| session.id.as_str())
            .collect::<Vec<_>>(),
        vec![project_session.id.as_str()]
    );
}

#[test]
fn verified_tool_interception_covers_supported_adapters_and_rejects_custom_agents() {
    let fixture = Fixture::new();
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
    let supported = [
        config(
            "claude-family",
            "",
            "npx",
            &["--yes", "@agentclientprotocol/claude-agent-acp@0.108.0"],
        ),
        config(
            "codex-family",
            "",
            "npx",
            &["--yes", "@agentclientprotocol/codex-acp@2.15.0"],
        ),
        config("qwen-family", "", "qwen", &["--acp"]),
        config("antigravity-family", "agy", "agy", &["acp"]),
        config("opencode-family", "opencode", "opencode", &["acp"]),
    ];
    for config in &supported {
        fixture.settings.insert_agent(config);
        assert!(
            fixture
                .agents
                .has_verified_tool_interception(&config.id)
                .expect("interception check"),
            "{} must be verified",
            config.id
        );
    }
    let custom = config("custom-agent", "my-agent", "my-agent", &["--stdio"]);
    fixture.settings.insert_agent(&custom);
    assert!(!fixture
        .agents
        .has_verified_tool_interception(&custom.id)
        .expect("custom interception check"));
    assert!(!fixture
        .agents
        .has_verified_tool_interception("missing")
        .expect("missing interception check"));
}
