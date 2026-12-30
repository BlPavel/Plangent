//! Session runtime: live ACP sessions, turn execution, prompt queue
//! serialization, cancellation, idle release, filesystem guard and
//! mutation guards.
//!
//! The runtime is independent of Plangent application roles and briefings;
//! the thin Node host prepares the launch context and handles authorization
//! callbacks through [`SessionHostCallbacks`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use plangent_settings::Settings;
use serde_json::{json, Map, Value};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;

use crate::acp::launch::{launch_command_for, launch_signature_for, LaunchEnv};
use crate::acp::one_shot::OneShotService;
use crate::acp::pool::{
    supports_shared_process, AdapterCallbacks, AdapterLease, AdapterPool, Launch,
};
use crate::acp::probe::ProbeService;
use crate::cli::install::resolve_adapter;
use crate::cli::{is_command_available, missing_cli_error, CliService};
use crate::limits::LimitsService;
use crate::models::{
    AcpOptionsRecord, AgentCliStatus, AgentLimits, AgentProxyCheck, AgentRuntimeConfig,
    AgentSessionRecord, AgentUpdateResult, AgentsError, AgentsResult, CreateSessionInput,
    FollowUpDirective, FollowUpQuery, FsAuthDecision, FsAuthRequest, FsOperation, LiveSessionInfo,
    OneShotRequest, PermissionAuthRequest, QueuedPromptRecord, SessionEventRecord,
    SessionIdlePolicy, SessionPatch, StreamingSnapshot, TurnLaunchContext, TurnOutcome, TurnSignal,
    UpstreamProxyConfig,
};
use crate::proxy::{check_agent_proxy as proxy_check, ProxyGateway, DEFAULT_PROXY_CHECK_TARGETS};
use crate::repositories::{AgentSessionsRepository, ReviewSessionCleaner, SessionHostCallbacks};
use crate::settings::{get_agent_config, get_proxy_connection};

use super::fs_guard::{resolve_physical_target, resolve_request_path};
use super::guard::{
    validate_agent_mutation, AgentMutationGuard, AgentMutationGuardState, MutationBlockers,
    ProbeGuard,
};
use super::hooks::{
    cleanup_antigravity_state, codex_hook_action, configure_antigravity_hook,
    configure_claude_hook, configure_codex_hook, configure_opencode_permissions,
    configure_qwen_hook, has_verified_tool_interception, native_tool_hook_command,
    uses_antigravity_adapter, uses_claude_adapter, uses_codex_adapter, uses_opencode_adapter,
    uses_qwen_adapter, CodexHookAction, HookSettings, NativeToolHook,
};
use super::idle::{should_release_idle, IdleBlockers};
use super::session_modes::is_bypass_mode;
use super::session_settings::{
    agent_session_settings, available_mode_ids, is_effort_option, is_model_option,
    offered_config_values, select_session_settings, SessionSelectionInput,
};
use super::tool_call_updates::is_terminal_output_delta;

const AGENT_OWN_METADATA: [&str; 11] = [
    "configOptions",
    "modes",
    "models",
    "preferredMode",
    "preferredConfig",
    "reasoningEffort",
    "agentCapabilities",
    "authMethods",
    "agentInfo",
    "protocolVersion",
    "deletedAgentName",
];

struct Clock {
    epoch_ms: i64,
    started: Instant,
}

struct StreamingState {
    text: String,
    text_type: String,
}

struct LiveSession {
    agent_id: String,
    lease: AdapterLease,
    busy: AtomicBool,
    loading: AtomicBool,
    stopping: AtomicBool,
    cancelled: AtomicBool,
    git_for_turn: AtomicBool,
    pending_permissions: AtomicUsize,
    cancel_tx: watch::Sender<bool>,
    acp_session_id: Mutex<Option<String>>,
    idle_since_ms: AtomicI64,
    streaming: Mutex<StreamingState>,
    cwd: Mutex<PathBuf>,
    last_context: Mutex<Option<TurnLaunchContext>>,
    turn_id: Mutex<String>,
    hook: Mutex<Option<NativeToolHook>>,
}

struct QueueWaiter {
    context: TurnLaunchContext,
    sender: oneshot::Sender<AgentsResult<TurnOutcome>>,
}

struct RuntimeInner {
    repository: Arc<dyn AgentSessionsRepository>,
    settings: Arc<Settings>,
    review_cleaner: Arc<dyn ReviewSessionCleaner>,
    callbacks: Mutex<Option<Arc<dyn SessionHostCallbacks>>>,
    gateway: ProxyGateway,
    launch_env: LaunchEnv,
    pool: Arc<AdapterPool>,
    probes: ProbeService,
    one_shot: OneShotService,
    cli: CliService,
    limits: LimitsService,
    guard_state: Arc<AgentMutationGuardState>,
    live: Mutex<HashMap<String, Arc<LiveSession>>>,
    starting: Mutex<HashSet<String>>,
    lifecycle_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    stop_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    acp_session_ids: Mutex<HashMap<String, String>>,
    queue_waiters: Mutex<HashMap<String, QueueWaiter>>,
    background: Mutex<Vec<JoinHandle<()>>>,
    pending_stops: Mutex<Vec<JoinHandle<()>>>,
    clock: OnceLock<Clock>,
    idle_task_started: AtomicBool,
    idle_task: Mutex<Option<JoinHandle<()>>>,
    shutting_down: AtomicBool,
}

/// Cloneable handle to the session runtime and services.
#[derive(Clone)]
pub(crate) struct SessionsRuntime {
    inner: Arc<RuntimeInner>,
}

struct PendingAuthGuard {
    session: Arc<LiveSession>,
}

impl PendingAuthGuard {
    fn new(session: &Arc<LiveSession>) -> Self {
        session.pending_permissions.fetch_add(1, Ordering::SeqCst);
        Self {
            session: Arc::clone(session),
        }
    }
}

impl Drop for PendingAuthGuard {
    fn drop(&mut self) {
        self.session
            .pending_permissions
            .fetch_sub(1, Ordering::SeqCst);
    }
}

fn cancelled_permission_response() -> Value {
    json!({"outcome": {"outcome": "cancelled"}})
}

async fn wait_for_cancel(mut receiver: watch::Receiver<bool>) {
    loop {
        if *receiver.borrow_and_update() {
            return;
        }
        if receiver.changed().await.is_err() {
            return;
        }
    }
}

fn object_or_empty(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn merge_object(base: &mut Map<String, Value>, update: &Value) {
    if let Some(update) = update.as_object() {
        for (key, value) in update {
            base.insert(key.clone(), value.clone());
        }
    }
}

fn text_from_blocks(blocks: &[Value]) -> String {
    blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

fn serialize_prompt(context: &TurnLaunchContext) -> String {
    if context.git_for_turn {
        json!({"content": context.content_blocks, "gitForTurn": true}).to_string()
    } else {
        Value::Array(context.content_blocks.clone()).to_string()
    }
}

fn parse_queued_prompt(content: &str) -> (Vec<Value>, bool) {
    match serde_json::from_str::<Value>(content) {
        Ok(Value::Array(blocks)) => (blocks, false),
        Ok(Value::Object(mut map)) => {
            let git = map
                .get("gitForTurn")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let blocks = map
                .remove("content")
                .and_then(|value| value.as_array().cloned())
                .unwrap_or_default();
            (blocks, git)
        }
        _ => (Vec::new(), false),
    }
}

fn default_client_version() -> String {
    std::env::var("PLANGENT_VERSION")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

fn default_context() -> TurnLaunchContext {
    TurnLaunchContext {
        cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        extra_env: BTreeMap::new(),
        mcp_servers: Vec::new(),
        native_tool_hook_url: None,
        native_tool_bearer_token: None,
        deny_file_globs: Vec::new(),
        content_blocks: Vec::new(),
        prompt_blocks: None,
        git_for_turn: false,
        discuss: false,
        ignore_readonly_preferred_mode: false,
        briefing: false,
        idle_policy: SessionIdlePolicy::default(),
        turn_end_status: "ready".to_string(),
        turn_end_reason: String::new(),
        auto_title: false,
        client_version: default_client_version(),
    }
}

fn conversation_lost(error: &AgentsError) -> bool {
    let text = error.to_string().to_lowercase();
    text.contains("resource not found")
        || text.contains("no rollout found")
        || text.contains("session not found")
}

fn agent_failure(error: &AgentsError, stderr: &str) -> String {
    let tail = stderr
        .trim()
        .lines()
        .rev()
        .take(20)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");
    let mut parts = vec![error.to_string()];
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts.join("\n")
}

fn cleanup_hook(state: &LiveSession) {
    if let Some(hook) = state.hook.lock().expect("hook mutex").take() {
        hook.cleanup();
    }
}

fn normalize_title(title: &str) -> String {
    let normalized = title.split_whitespace().collect::<Vec<_>>().join(" ");
    normalized.chars().take(120).collect()
}

fn title_for_prompt(text: &str) -> String {
    let trimmed: String = text.chars().take(60).collect();
    if trimmed.is_empty() {
        "Вложение".to_string()
    } else {
        trimmed
    }
}

impl SessionsRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        repository: Arc<dyn AgentSessionsRepository>,
        settings: Arc<Settings>,
        review_cleaner: Arc<dyn ReviewSessionCleaner>,
        callbacks: Option<Arc<dyn SessionHostCallbacks>>,
        base_env: BTreeMap<String, String>,
        data_dir: PathBuf,
    ) -> Self {
        let gateway = ProxyGateway::new();
        let launch_env = LaunchEnv::new(
            gateway.clone(),
            settings.clone(),
            base_env,
            data_dir.clone(),
        );
        let pool = Arc::new(AdapterPool::new());
        let probes = ProbeService::new(settings.clone(), repository.clone(), launch_env.clone());
        let one_shot = OneShotService::new(settings.clone(), launch_env.clone());
        let cli = CliService::new(settings.clone(), repository.clone(), launch_env.clone());
        let limits = LimitsService::new(settings.clone(), launch_env.clone());
        Self {
            inner: Arc::new(RuntimeInner {
                repository,
                settings,
                review_cleaner,
                callbacks: Mutex::new(callbacks),
                gateway,
                launch_env,
                pool,
                probes,
                one_shot,
                cli,
                limits,
                guard_state: Arc::new(AgentMutationGuardState::new()),
                live: Mutex::new(HashMap::new()),
                starting: Mutex::new(HashSet::new()),
                lifecycle_locks: Mutex::new(HashMap::new()),
                stop_locks: Mutex::new(HashMap::new()),
                acp_session_ids: Mutex::new(HashMap::new()),
                queue_waiters: Mutex::new(HashMap::new()),
                background: Mutex::new(Vec::new()),
                pending_stops: Mutex::new(Vec::new()),
                clock: OnceLock::new(),
                idle_task_started: AtomicBool::new(false),
                idle_task: Mutex::new(None),
                shutting_down: AtomicBool::new(false),
            }),
        }
    }

    pub(crate) fn set_callbacks(&self, callbacks: Arc<dyn SessionHostCallbacks>) {
        *self.inner.callbacks.lock().expect("callbacks mutex") = Some(callbacks);
    }

    fn callbacks(&self) -> Option<Arc<dyn SessionHostCallbacks>> {
        self.inner
            .callbacks
            .lock()
            .expect("callbacks mutex")
            .clone()
    }

    pub(crate) fn notify_session_updated(&self, session: &AgentSessionRecord) {
        if let Some(callbacks) = self.callbacks() {
            callbacks.on_session_updated(session);
        }
    }

    fn emit_signal(&self, session_id: &str, signal: TurnSignal) {
        if let Some(callbacks) = self.callbacks() {
            callbacks.on_turn_signal(session_id, signal);
        }
    }

    fn now_ms(&self) -> i64 {
        let clock = self.inner.clock.get_or_init(|| Clock {
            epoch_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0),
            started: Instant::now(),
        });
        clock.epoch_ms + clock.started.elapsed().as_millis() as i64
    }

    fn lifecycle_lock(&self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .inner
            .lifecycle_locks
            .lock()
            .expect("lifecycle locks mutex");
        locks
            .entry(session_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    fn stop_lock(&self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.inner.stop_locks.lock().expect("stop locks mutex");
        locks
            .entry(session_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    fn live(&self, session_id: &str) -> Option<Arc<LiveSession>> {
        self.inner
            .live
            .lock()
            .expect("live sessions mutex")
            .get(session_id)
            .cloned()
    }

    fn add_event_internal(
        &self,
        session_id: &str,
        event_type: &str,
        payload: Value,
    ) -> AgentsResult<SessionEventRecord> {
        let event = self
            .inner
            .repository
            .add_event(session_id, event_type, payload)?;
        if let Some(callbacks) = self.callbacks() {
            callbacks.on_session_event(session_id, &event);
        }
        Ok(event)
    }

    fn update_session_internal(
        &self,
        session_id: &str,
        patch: SessionPatch,
        notify: bool,
    ) -> AgentsResult<AgentSessionRecord> {
        let session = self.inner.repository.update_session(session_id, &patch)?;
        if notify {
            if let Some(callbacks) = self.callbacks() {
                callbacks.on_session_updated(&session);
            }
        }
        Ok(session)
    }

    fn update_session_metadata(
        &self,
        session_id: &str,
        mutate: impl FnOnce(&mut Map<String, Value>),
    ) -> AgentsResult<AgentSessionRecord> {
        let session = self.inner.repository.get_session(session_id)?;
        let mut metadata = object_or_empty(&session.metadata);
        mutate(&mut metadata);
        self.update_session_internal(
            session_id,
            SessionPatch {
                metadata: Some(Value::Object(metadata)),
                ..SessionPatch::default()
            },
            true,
        )
    }

    fn remove_acp_mapping(&self, session_id: &str, state: &LiveSession) {
        let acp_id = state
            .acp_session_id
            .lock()
            .expect("acp session id mutex")
            .clone();
        if let Some(acp_id) = acp_id {
            let mut mappings = self
                .inner
                .acp_session_ids
                .lock()
                .expect("acp session map mutex");
            if mappings.get(&acp_id).map(String::as_str) == Some(session_id) {
                mappings.remove(&acp_id);
            }
        }
    }

    fn flush_state(&self, session_id: &str, state: &LiveSession) {
        let (text, text_type) = {
            let mut streaming = state.streaming.lock().expect("streaming mutex");
            if streaming.text.is_empty() {
                return;
            }
            let text = std::mem::take(&mut streaming.text);
            let text_type = if streaming.text_type.is_empty() {
                "assistant".to_string()
            } else {
                std::mem::take(&mut streaming.text_type)
            };
            streaming.text_type = text_type.clone();
            (text, text_type)
        };
        let _ = self.add_event_internal(session_id, &text_type, json!({"text": text}));
    }

    fn notify_queue_changed(&self, session_id: &str) {
        if let Some(callbacks) = self.callbacks() {
            callbacks.on_queue_changed(session_id);
        }
    }

    fn handle_session_update(&self, session_id: &str, params: &Value) {
        let Some(state) = self.live(session_id) else {
            return;
        };
        let Some(event) = params.get("update") else {
            return;
        };
        let update_type = event
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("");
        if update_type == "session_info_update" {
            if let Some(title) = event.get("title").and_then(Value::as_str) {
                let auto_title = state
                    .last_context
                    .lock()
                    .expect("last context mutex")
                    .as_ref()
                    .is_some_and(|context| context.auto_title);
                self.update_agent_title(session_id, title, auto_title);
            }
            return;
        }
        if state.loading.load(Ordering::SeqCst) {
            return;
        }
        if is_terminal_output_delta(event) {
            return;
        }
        if update_type == "agent_message_chunk" || update_type == "agent_thought_chunk" {
            let kind = if update_type == "agent_message_chunk" {
                "assistant"
            } else {
                "thought"
            };
            let content = event.get("content").cloned().unwrap_or(Value::Null);
            let content_type = content.get("type").and_then(Value::as_str).unwrap_or("");
            let mut flush_before = false;
            {
                let streaming = state.streaming.lock().expect("streaming mutex");
                if !streaming.text_type.is_empty() && streaming.text_type != kind {
                    flush_before = true;
                }
            }
            if flush_before {
                self.flush_state(session_id, &state);
            }
            if content_type == "text" {
                if let Some(text) = content.get("text").and_then(Value::as_str) {
                    {
                        let mut streaming = state.streaming.lock().expect("streaming mutex");
                        streaming.text_type = kind.to_string();
                        streaming.text.push_str(text);
                    }
                    if let Some(callbacks) = self.callbacks() {
                        callbacks.on_stream_delta(session_id, kind, text);
                    }
                }
            } else {
                self.flush_state(session_id, &state);
                let _ = self.add_event_internal(session_id, "content", json!({"content": content}));
            }
            return;
        }
        if update_type == "usage_update" {
            let _ = self.update_session_metadata(session_id, |metadata| {
                let previous_cost = metadata
                    .get("usage")
                    .and_then(|usage| usage.get("cost"))
                    .cloned();
                let cost = event
                    .get("cost")
                    .filter(|value| !value.is_null())
                    .cloned()
                    .or(previous_cost);
                let mut usage = Map::new();
                if let Some(used) = event.get("used") {
                    usage.insert("used".to_string(), used.clone());
                }
                if let Some(size) = event.get("size") {
                    usage.insert("size".to_string(), size.clone());
                }
                if let Some(cost) = cost {
                    usage.insert("cost".to_string(), cost);
                }
                metadata.insert("usage".to_string(), Value::Object(usage));
            });
            return;
        }
        if update_type == "current_mode_update" {
            if let Some(mode_id) = event.get("currentModeId").and_then(Value::as_str) {
                self.remember_mode(session_id, mode_id);
            }
            return;
        }
        self.flush_state(session_id, &state);
        let _ = self.add_event_internal(session_id, update_type, event.clone());
        if update_type == "config_option_update" {
            if let Some(options) = event.get("configOptions").cloned() {
                let _ = self.update_session_metadata(session_id, |metadata| {
                    metadata.insert("configOptions".to_string(), options);
                });
            }
        }
    }

    fn update_agent_title(&self, session_id: &str, title: &str, auto_title: bool) {
        if !auto_title {
            return;
        }
        let normalized = normalize_title(title);
        if normalized.is_empty() {
            return;
        }
        let lower = normalized.to_ascii_lowercase();
        if lower.starts_with("do not commit")
            && lower
                .chars()
                .nth("do not commit".len())
                .is_none_or(|character| !character.is_ascii_alphanumeric() && character != '_')
        {
            return;
        }
        let Ok(session) = self.inner.repository.get_session(session_id) else {
            return;
        };
        let metadata = object_or_empty(&session.metadata);
        let title_source = metadata.get("titleSource").and_then(Value::as_str);
        if matches!(title_source, Some("manual") | Some("custom")) || session.title == normalized {
            return;
        }
        let _ = self.update_session_metadata(session_id, |metadata| {
            metadata.insert(
                "titleSource".to_string(),
                Value::String("agent".to_string()),
            );
        });
        let _ = self.update_session_internal(
            session_id,
            SessionPatch {
                title: Some(normalized),
                ..SessionPatch::default()
            },
            true,
        );
    }

    fn remember_mode(&self, session_id: &str, mode_id: &str) {
        let _ = self.update_session_metadata(session_id, |metadata| {
            if let Some(modes) = metadata.get_mut("modes").and_then(Value::as_object_mut) {
                modes.insert(
                    "currentModeId".to_string(),
                    Value::String(mode_id.to_string()),
                );
            }
            if let Some(options) = metadata
                .get_mut("configOptions")
                .and_then(Value::as_array_mut)
            {
                for option in options {
                    let is_mode = option.get("category").and_then(Value::as_str) == Some("mode")
                        || option.get("id").and_then(Value::as_str) == Some("mode");
                    if is_mode {
                        if let Some(object) = option.as_object_mut() {
                            object.insert(
                                "currentValue".to_string(),
                                Value::String(mode_id.to_string()),
                            );
                        }
                    }
                }
            }
        });
    }

    fn spawn_background(&self, future: impl std::future::Future<Output = ()> + Send + 'static) {
        let handle = tokio::spawn(future);
        self.inner
            .background
            .lock()
            .expect("background tasks mutex")
            .push(handle);
    }

    fn ensure_idle_task(&self) {
        if self.inner.idle_task_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let runtime = self.clone();
        let handle = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if runtime.inner.shutting_down.load(Ordering::SeqCst) {
                    break;
                }
                runtime.sweep_idle(None).await;
            }
        });
        *self.inner.idle_task.lock().expect("idle task mutex") = Some(handle);
    }

    async fn sweep_idle(&self, forced_now: Option<i64>) {
        let now = forced_now.unwrap_or_else(|| self.now_ms());
        let states: Vec<(String, Arc<LiveSession>)> = self
            .inner
            .live
            .lock()
            .expect("live sessions mutex")
            .iter()
            .filter(|(_, state)| !state.stopping.load(Ordering::SeqCst))
            .map(|(id, state)| (id.clone(), Arc::clone(state)))
            .collect();
        for (session_id, state) in states {
            let Ok(session) = self.inner.repository.get_session(&session_id) else {
                self.stop_idle_state(&session_id, &state).await;
                continue;
            };
            let queued = self
                .inner
                .repository
                .queued_prompts(&session_id)
                .map(|prompts| prompts.len())
                .unwrap_or(0);
            let blocking = IdleBlockers {
                busy: state.busy.load(Ordering::SeqCst),
                loading: state.loading.load(Ordering::SeqCst),
                stopping: state.stopping.load(Ordering::SeqCst),
                starting: self
                    .inner
                    .starting
                    .lock()
                    .expect("starting sessions mutex")
                    .contains(&session_id),
                pending_permissions: state.pending_permissions.load(Ordering::SeqCst),
                queued_prompts: queued,
            };
            if blocking.holds_release() {
                state.idle_since_ms.store(now, Ordering::SeqCst);
                continue;
            }
            let idle_since = state.idle_since_ms.load(Ordering::SeqCst);
            let idle_policy = state
                .last_context
                .lock()
                .expect("last context mutex")
                .as_ref()
                .map(|context| context.idle_policy)
                .unwrap_or_default();
            if should_release_idle(idle_policy, &session.metadata, idle_since, now, blocking) {
                self.stop_idle_state(&session_id, &state).await;
            }
        }
    }

    async fn stop_idle_state(&self, session_id: &str, state: &Arc<LiveSession>) {
        if state.stopping.swap(true, Ordering::SeqCst) {
            return;
        }
        let removed = {
            let mut live = self.inner.live.lock().expect("live sessions mutex");
            let same = live
                .get(session_id)
                .is_some_and(|current| Arc::ptr_eq(current, state));
            if same {
                live.remove(session_id);
            }
            same
        };
        if !removed {
            return;
        }
        let stop_lock = self.stop_lock(session_id);
        let _stop_guard = stop_lock.lock().await;
        state.cancelled.store(true, Ordering::SeqCst);
        state.cancel_tx.send_replace(true);
        self.remove_acp_mapping(session_id, state);
        self.flush_state(session_id, state);
        cleanup_hook(state);
        let _ = state.lease.release().await;
    }

    /// Runs one idle sweep explicitly (used by tests and manual pumps).
    pub(crate) async fn stop_idle_sessions(&self, now_ms: Option<i64>) {
        self.sweep_idle(now_ms).await;
    }

    // Storage delegates

    pub(crate) fn create_session(
        &self,
        input: CreateSessionInput,
    ) -> AgentsResult<AgentSessionRecord> {
        let config = get_agent_config(self.inner.settings.as_ref(), &input.agent_id)?;
        if config.is_none() {
            return Err(AgentsError::validation(
                "Агент удалён или не найден. Выберите другого агента.",
            ));
        }
        self.inner.repository.create_session(&input)
    }

    pub(crate) fn get_session(&self, id: &str) -> AgentsResult<AgentSessionRecord> {
        self.inner.repository.get_session(id)
    }

    pub(crate) fn list_sessions(
        &self,
        project_id: Option<&str>,
    ) -> AgentsResult<Vec<AgentSessionRecord>> {
        self.inner.repository.list_sessions(project_id)
    }

    pub(crate) fn list_sessions_by_role(
        &self,
        role: &str,
    ) -> AgentsResult<Vec<AgentSessionRecord>> {
        self.inner.repository.list_sessions_by_role(role)
    }

    pub(crate) fn has_verified_tool_interception(&self, agent_id: &str) -> AgentsResult<bool> {
        let Some(config) = get_agent_config(self.inner.settings.as_ref(), agent_id)? else {
            return Ok(false);
        };
        Ok(has_verified_tool_interception(&config))
    }

    pub(crate) fn list_task_sessions(
        &self,
        project_id: &str,
        task_id: &str,
    ) -> AgentsResult<Vec<AgentSessionRecord>> {
        self.inner
            .repository
            .list_task_sessions(project_id, task_id)
    }

    pub(crate) fn update_session(
        &self,
        id: &str,
        patch: SessionPatch,
        notify: bool,
    ) -> AgentsResult<AgentSessionRecord> {
        self.update_session_internal(id, patch, notify)
    }

    pub(crate) async fn delete_session(&self, id: &str) -> AgentsResult<()> {
        self.close_session(id).await?;
        let cleaner = Arc::clone(&self.inner.review_cleaner);
        self.inner.repository.delete_session(id, cleaner.as_ref())?;
        cleanup_antigravity_state(self.inner.launch_env.data_dir(), id);
        Ok(())
    }

    pub(crate) fn add_event(
        &self,
        session_id: &str,
        event_type: &str,
        payload: Value,
    ) -> AgentsResult<SessionEventRecord> {
        self.add_event_internal(session_id, event_type, payload)
    }

    pub(crate) fn history(&self, session_id: &str) -> AgentsResult<Vec<SessionEventRecord>> {
        self.inner.repository.history(session_id)
    }

    pub(crate) fn tool_call_payload(
        &self,
        session_id: &str,
        tool_call_id: &str,
    ) -> AgentsResult<Option<Value>> {
        self.inner
            .repository
            .tool_call_payload(session_id, tool_call_id)
    }

    pub(crate) fn queued_prompts(&self, session_id: &str) -> AgentsResult<Vec<QueuedPromptRecord>> {
        self.inner.repository.queued_prompts(session_id)
    }

    pub(crate) fn enqueue_prompt(
        &self,
        session_id: &str,
        content: &str,
    ) -> AgentsResult<QueuedPromptRecord> {
        self.inner.repository.enqueue_prompt(session_id, content)
    }

    pub(crate) fn edit_queued_prompt(
        &self,
        session_id: &str,
        prompt_id: &str,
        content: Option<&str>,
    ) -> AgentsResult<()> {
        let mut waiters = self
            .inner
            .queue_waiters
            .lock()
            .expect("queue waiters mutex");
        self.inner
            .repository
            .edit_queued_prompt(session_id, prompt_id, content)?;
        if content.is_none() {
            if let Some(waiter) = waiters.remove(prompt_id) {
                let _ = waiter.sender.send(Err(AgentsError::Cancelled));
            }
        }
        Ok(())
    }

    pub(crate) fn init_sessions(&self) -> AgentsResult<()> {
        self.inner.repository.init_sessions()
    }

    // Live session lifecycle

    /// Ensures the session has a live adapter process and returns its pid.
    /// Unlike [`Self::run_turn`], this starts/loads the ACP session without
    /// sending a prompt (used by the Node host to fill options and inspect
    /// readiness before the first message).
    pub(crate) async fn ensure_session(
        &self,
        session_id: &str,
        context: TurnLaunchContext,
    ) -> AgentsResult<LiveSessionInfo> {
        self.ensure_idle_task();
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(AgentsError::internal("Agents runtime is shutting down"));
        }
        let lifecycle = self.lifecycle_lock(session_id);
        let _guard = lifecycle.lock().await;
        let state = self.start_session_locked(session_id, &context).await?;
        let pid = state.lease.pid();
        let acp_session_id = state
            .acp_session_id
            .lock()
            .expect("acp session id mutex")
            .clone();
        Ok(LiveSessionInfo {
            pid,
            acp_session_id,
        })
    }

    /// Whether the session currently has a live adapter process.
    pub(crate) fn session_live(&self, session_id: &str) -> bool {
        self.live(session_id)
            .is_some_and(|state| !state.stopping.load(Ordering::SeqCst))
    }

    fn begin_turn_locked(
        &self,
        session_id: &str,
        state: &Arc<LiveSession>,
        ctx: &TurnLaunchContext,
    ) {
        state.busy.store(true, Ordering::SeqCst);
        state.cancelled.store(false, Ordering::SeqCst);
        state.git_for_turn.store(ctx.git_for_turn, Ordering::SeqCst);
        state.cancel_tx.send_replace(false);
        *state.turn_id.lock().expect("turn id mutex") = Uuid::new_v4().to_string();
        *state.last_context.lock().expect("last context mutex") = Some(ctx.clone());
        *state.cwd.lock().expect("cwd mutex") = ctx.cwd.clone();
        let _ = session_id;
    }

    async fn start_session_locked(
        &self,
        session_id: &str,
        ctx: &TurnLaunchContext,
    ) -> AgentsResult<Arc<LiveSession>> {
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(AgentsError::internal("Agents runtime is shutting down"));
        }
        if let Some(state) = self.live(session_id) {
            if !state.stopping.load(Ordering::SeqCst) {
                return Ok(state);
            }
        }
        let session = self.inner.repository.get_session(session_id)?;
        let config = get_agent_config(self.inner.settings.as_ref(), &session.agent_id)?
            .ok_or_else(|| {
                AgentsError::validation("Агент удалён или не найден. Выберите другого агента.")
            })?;
        if self.inner.guard_state.is_changing(&config.id) {
            return Err(AgentsError::conflict(
                "Настройки прокси агента изменяются. Повторите запрос.",
            ));
        }
        self.inner
            .starting
            .lock()
            .expect("starting sessions mutex")
            .insert(session_id.to_string());
        let runtime = self.clone();
        let result = async { runtime.boot_session(session_id, &config, ctx).await }.await;
        self.inner
            .starting
            .lock()
            .expect("starting sessions mutex")
            .remove(session_id);
        if let Err(error) = &result {
            let reason = error.to_string();
            let _ = self.update_session_internal(
                session_id,
                SessionPatch {
                    status: Some("error".to_string()),
                    reason: Some(reason.clone()),
                    ..SessionPatch::default()
                },
                true,
            );
            self.emit_signal(
                session_id,
                TurnSignal::ErrorState {
                    reason: reason.clone(),
                },
            );
        }
        result
    }

    async fn boot_session(
        &self,
        session_id: &str,
        config: &AgentRuntimeConfig,
        ctx: &TurnLaunchContext,
    ) -> AgentsResult<Arc<LiveSession>> {
        let mut env = self
            .inner
            .launch_env
            .resolve(config, &ctx.extra_env)
            .await?;
        let hook_settings = HookSettings::from_launch(
            ctx.native_tool_hook_url.as_deref(),
            ctx.native_tool_bearer_token.as_deref(),
            Some(native_tool_hook_command()),
            self.inner.launch_env.data_dir(),
        );
        let mut codex_hook_command: Option<String> = None;
        let mut extra_args: Vec<String> = Vec::new();
        let hook: Option<NativeToolHook> = if uses_codex_adapter(config) {
            let generated = configure_codex_hook(&mut env, session_id, &hook_settings)?;
            codex_hook_command = Some(generated.command.clone());
            Some(generated)
        } else if uses_claude_adapter(config) {
            Some(configure_claude_hook(&mut env, session_id, &hook_settings)?)
        } else if uses_qwen_adapter(config) {
            Some(configure_qwen_hook(&mut env, session_id, &hook_settings)?)
        } else if uses_opencode_adapter(config) {
            configure_opencode_permissions(&mut env)?;
            None
        } else if uses_antigravity_adapter(config) {
            let generated = configure_antigravity_hook(&mut env, session_id, &hook_settings)?;
            extra_args = generated.args.clone();
            Some(generated)
        } else {
            None
        };
        let (command, configured_args) = launch_command_for(config);
        if command.trim().is_empty() {
            return Err(AgentsError::validation(format!(
                "У агента «{}» не задана ACP-команда. Укажите её в настройках агента.",
                config.name
            )));
        }
        let mut args = configured_args.clone();
        args.extend(extra_args);
        let (resolved_command, resolved_args) =
            resolve_adapter(&command, &args, &env, self.inner.launch_env.data_dir()).await;
        if !is_command_available(&resolved_command, &env) {
            return Err(missing_cli_error(config, &resolved_command));
        }
        let weak = Arc::downgrade(&self.inner);
        let callbacks = adapter_callbacks(weak, session_id.to_string());
        let shared = supports_shared_process(&command, &configured_args);
        let lease = self
            .inner
            .pool
            .acquire(
                Launch {
                    command: resolved_command,
                    args: resolved_args,
                    env: env.clone(),
                    version: ctx.client_version.clone(),
                    shared,
                },
                callbacks,
            )
            .await?;
        let existing = self.inner.repository.get_session(session_id)?;
        let old_acp_session_id = existing
            .acp_session_id
            .clone()
            .filter(|value| !value.is_empty());
        let loading = old_acp_session_id.is_some();
        let (cancel_tx, _) = watch::channel(false);
        let state = Arc::new(LiveSession {
            agent_id: config.id.clone(),
            lease,
            busy: AtomicBool::new(false),
            loading: AtomicBool::new(loading),
            stopping: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            git_for_turn: AtomicBool::new(false),
            pending_permissions: AtomicUsize::new(0),
            cancel_tx,
            acp_session_id: Mutex::new(old_acp_session_id.clone()),
            idle_since_ms: AtomicI64::new(self.now_ms()),
            streaming: Mutex::new(StreamingState {
                text: String::new(),
                text_type: String::new(),
            }),
            cwd: Mutex::new(ctx.cwd.clone()),
            last_context: Mutex::new(Some(ctx.clone())),
            turn_id: Mutex::new(String::new()),
            hook: Mutex::new(hook),
        });
        self.inner
            .live
            .lock()
            .expect("live sessions mutex")
            .insert(session_id.to_string(), Arc::clone(&state));
        let boot_result: AgentsResult<()> = async {
            let initialized = state.lease.initialize()?;
            let enforce_codex_hook = ctx.native_tool_hook_url.is_some()
                || ctx.native_tool_bearer_token.is_some();
            if let Some(command) = codex_hook_command
                .as_deref()
                .filter(|_| enforce_codex_hook)
            {
                let cwd_text = ctx.cwd.to_string_lossy().into_owned();
                let listed = state.lease.list_codex_hooks(&cwd_text).await.map_err(|_| {
                    AgentsError::acp(
                        "Codex ACP не подключил проверку ограничений. Проверьте версию адаптера и настройки hooks.",
                    )
                })?;
                match codex_hook_action(&listed, command).map_err(|_| {
                    AgentsError::acp(
                        "Codex ACP не подключил проверку ограничений. Проверьте версию адаптера и настройки hooks.",
                    )
                })? {
                    CodexHookAction::Trusted => {}
                    CodexHookAction::Trust(item) => {
                        let trusted = state
                            .lease
                            .trust_codex_hooks(&cwd_text, vec![item])
                            .await
                            .map_err(|_| {
                                AgentsError::acp(
                                    "Codex ACP не подключил проверку ограничений. Проверьте версию адаптера и настройки hooks.",
                                )
                            })?;
                        if trusted.get("trusted").and_then(Value::as_bool) != Some(true) {
                            return Err(AgentsError::acp(
                                "Codex ACP не подтвердил проверку ограничений.",
                            ));
                        }
                    }
                }
            }
            let mut metadata = object_or_empty(&existing.metadata);
            merge_object(&mut metadata, &initialized);
            self.update_session_internal(
                session_id,
                SessionPatch {
                    metadata: Some(Value::Object(metadata)),
                    ..SessionPatch::default()
                },
                true,
            )?;
            let mut params = Map::new();
            params.insert(
                "cwd".to_string(),
                Value::String(ctx.cwd.to_string_lossy().into_owned()),
            );
            params.insert(
                "mcpServers".to_string(),
                Value::Array(ctx.mcp_servers.clone()),
            );
            let hook_command = state
                .hook
                .lock()
                .expect("hook mutex")
                .as_ref()
                .map(|hook| hook.command.clone());
            let settings = agent_session_settings(
                config,
                &env,
                &ctx.deny_file_globs,
                hook_command.as_deref(),
            );
            if let Some(meta) = settings.get("_meta").cloned() {
                params.insert("_meta".to_string(), meta);
            }
            let load_supported = initialized
                .pointer("/agentCapabilities/loadSession")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let response: Value;
            if let Some(old_id) = old_acp_session_id
                .as_deref()
                .filter(|_| load_supported)
            {
                let mut load_params = params.clone();
                load_params.insert("sessionId".to_string(), Value::String(old_id.to_string()));
                match state
                    .lease
                    .load_session(Value::Object(load_params))
                    .await
                {
                    Ok(value) => response = value,
                    Err(error) if conversation_lost(&error) => {
                        response = state
                            .lease
                            .new_session(Value::Object(params))
                            .await?;
                        let has_history = self
                            .inner
                            .repository
                            .history(session_id)?
                            .iter()
                            .any(|event| event.event_type == "user" || event.event_type == "assistant");
                        self.update_session_metadata(session_id, |metadata| {
                            metadata.insert("needsContext".to_string(), Value::Bool(has_history));
                        })?;
                        let text = if has_history {
                            "Агент не нашёл прежнюю сессию, поэтому начата новая. История чата будет передана ему вместе со следующим сообщением."
                        } else {
                            "Агент не нашёл прежнюю сессию, поэтому начата новая."
                        };
                        self.add_event_internal(session_id, "notice", json!({"text": text}))?;
                    }
                    Err(error) => return Err(error),
                }
            } else {
                response = state
                    .lease
                    .new_session(Value::Object(params))
                    .await?;
                if old_acp_session_id.is_some() {
                    self.update_session_metadata(session_id, |metadata| {
                        metadata.insert("needsContext".to_string(), Value::Bool(false));
                        metadata.insert("briefed".to_string(), Value::Bool(false));
                    })?;
                    self.add_event_internal(
                        session_id,
                        "notice",
                        json!({"text": "Агент перезапущен без прежнего разговора"}),
                    )?;
                }
                save_session_options(
                    self.inner.repository.as_ref(),
                    config,
                    &response,
                    &initialized,
                    self.now_ms(),
                )?;
            }
            state.loading.store(false, Ordering::SeqCst);
            let acp_session_id = response
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .or_else(|| old_acp_session_id.clone());
            *state.acp_session_id.lock().expect("acp session id mutex") = acp_session_id.clone();
            if let Some(acp_id) = acp_session_id.as_deref() {
                self.inner
                    .acp_session_ids
                    .lock()
                    .expect("acp session map mutex")
                    .insert(acp_id.to_string(), session_id.to_string());
            }
            let fresh = self.inner.repository.get_session(session_id)?;
            let mut metadata = object_or_empty(&fresh.metadata);
            merge_object(&mut metadata, &response);
            let mut patch = SessionPatch {
                metadata: Some(Value::Object(metadata)),
                status: Some("ready".to_string()),
                ..SessionPatch::default()
            };
            if let Some(acp_id) = acp_session_id {
                patch.acp_session_id = Some(acp_id);
            }
            let ready_session = self.update_session_internal(session_id, patch, true)?;
            let metadata = object_or_empty(&ready_session.metadata);
            let config_options = metadata
                .get("configOptions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let modes = available_mode_ids(
                metadata.get("configOptions").unwrap_or(&Value::Null),
                metadata.get("modes").unwrap_or(&Value::Null),
            );
            let preferred_mode = metadata
                .get("preferredMode")
                .and_then(Value::as_str)
                .map(str::to_string);
            let models = offered_config_values(&config_options, is_model_option);
            let effort_option = config_options
                .iter()
                .find(|option| is_effort_option(option))
                .and_then(|option| option.get("id").and_then(Value::as_str))
                .map(str::to_string);
            let effort_options = offered_config_values(&config_options, is_effort_option);
            let preferred_config = metadata
                .get("preferredConfig")
                .and_then(Value::as_object)
                .map(|map| {
                    map.iter()
                        .filter_map(|(key, value)| {
                            value.as_str().map(|text| (key.clone(), text.to_string()))
                        })
                        .collect::<BTreeMap<_, _>>()
                })
                .unwrap_or_default();
            let selection = select_session_settings(&SessionSelectionInput {
                policy: ready_session.policy.clone(),
                discuss: ctx.discuss,
                ignore_readonly_preferred_mode: ctx.ignore_readonly_preferred_mode,
                preferred_mode,
                modes: modes.clone(),
                session_model: ready_session.model.clone(),
                models,
                session_reasoning_effort: metadata
                    .get("reasoningEffort")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                agent_reasoning_effort: config.reasoning_effort.clone(),
                preferred_config,
                effort_config_id: effort_option,
                effort_options,
                config_options,
            });
            if let Some(mode) = selection.mode {
                self.apply_mode_with_state(session_id, &state, &mode).await?;
            } else if !modes.is_empty()
                && modes.iter().any(|mode| {
                    let lower = mode.to_ascii_lowercase();
                    is_bypass_mode(mode) || lower.contains("auto")
                })
            {
                return Err(AgentsError::validation(
                    "Адаптер не предлагает режим с запросами разрешений",
                ));
            }
            if let Some(model) = selection.model {
                self.set_model_with_state(session_id, &state, &model).await?;
            } else if let Some(notice) = selection.model_notice {
                self.add_event_internal(session_id, "notice", json!({"text": notice}))?;
            }
            for (config_id, value) in selection.config_updates {
                self.set_config_with_state(session_id, &state, &config_id, &value)
                    .await?;
            }
            state.idle_since_ms.store(self.now_ms(), Ordering::SeqCst);
            Ok(())
        }
        .await;
        if let Err(error) = boot_result {
            state.stopping.store(true, Ordering::SeqCst);
            state.cancelled.store(true, Ordering::SeqCst);
            state.cancel_tx.send_replace(true);
            {
                let mut live = self.inner.live.lock().expect("live sessions mutex");
                if live
                    .get(session_id)
                    .is_some_and(|current| Arc::ptr_eq(current, &state))
                {
                    live.remove(session_id);
                }
            }
            self.remove_acp_mapping(session_id, &state);
            cleanup_hook(&state);
            let _ = state.lease.release().await;
            return Err(error);
        }
        Ok(state)
    }

    async fn apply_mode_with_state(
        &self,
        session_id: &str,
        state: &Arc<LiveSession>,
        mode_id: &str,
    ) -> AgentsResult<()> {
        let session = self.inner.repository.get_session(session_id)?;
        let acp_id = state
            .acp_session_id
            .lock()
            .expect("acp session id mutex")
            .clone()
            .or_else(|| session.acp_session_id.clone())
            .ok_or_else(|| AgentsError::acp("ACP session is not ready"))?;
        let metadata = object_or_empty(&session.metadata);
        let option_id = metadata
            .get("configOptions")
            .and_then(Value::as_array)
            .and_then(|options| {
                options.iter().find_map(|option| {
                    let is_mode = option.get("category").and_then(Value::as_str) == Some("mode")
                        || option.get("id").and_then(Value::as_str) == Some("mode");
                    is_mode
                        .then(|| option.get("id").and_then(Value::as_str))
                        .flatten()
                })
            })
            .map(str::to_string);
        if let Some(option_id) = option_id {
            let result = state
                .lease
                .set_config(json!({
                    "sessionId": acp_id,
                    "configId": option_id,
                    "value": mode_id
                }))
                .await?;
            if let Some(options) = result.get("configOptions").cloned() {
                self.update_session_metadata(session_id, |metadata| {
                    metadata.insert("configOptions".to_string(), options);
                })?;
            }
        } else {
            state
                .lease
                .set_mode(json!({"sessionId": acp_id, "modeId": mode_id}))
                .await?;
        }
        self.remember_mode(session_id, mode_id);
        Ok(())
    }

    async fn set_model_with_state(
        &self,
        session_id: &str,
        state: &Arc<LiveSession>,
        model: &str,
    ) -> AgentsResult<()> {
        if state.busy.load(Ordering::SeqCst) {
            return Err(AgentsError::conflict("Дождитесь окончания хода"));
        }
        let session = self.inner.repository.get_session(session_id)?;
        let acp_id = state
            .acp_session_id
            .lock()
            .expect("acp session id mutex")
            .clone()
            .or_else(|| session.acp_session_id.clone())
            .ok_or_else(|| AgentsError::acp("ACP session is not ready"))?;
        let metadata = object_or_empty(&session.metadata);
        let option_id = metadata
            .get("configOptions")
            .and_then(Value::as_array)
            .and_then(|options| {
                options.iter().find_map(|option| {
                    (option.get("category").and_then(Value::as_str) == Some("model"))
                        .then(|| option.get("id").and_then(Value::as_str))
                        .flatten()
                })
            })
            .map(str::to_string);
        if let Some(option_id) = option_id {
            let result = state
                .lease
                .set_config(json!({
                    "sessionId": acp_id,
                    "configId": option_id,
                    "value": model
                }))
                .await?;
            if let Some(options) = result.get("configOptions").cloned() {
                self.update_session_metadata(session_id, |metadata| {
                    metadata.insert("configOptions".to_string(), options);
                })?;
            }
        } else {
            state
                .lease
                .set_model(json!({"sessionId": acp_id, "modelId": model}))
                .await?;
        }
        self.update_session_internal(
            session_id,
            SessionPatch {
                model: Some(model.to_string()),
                ..SessionPatch::default()
            },
            true,
        )?;
        Ok(())
    }

    async fn set_config_with_state(
        &self,
        session_id: &str,
        state: &Arc<LiveSession>,
        config_id: &str,
        value: &str,
    ) -> AgentsResult<()> {
        let session = self.inner.repository.get_session(session_id)?;
        let metadata = object_or_empty(&session.metadata);
        let option = metadata
            .get("configOptions")
            .and_then(Value::as_array)
            .and_then(|options| {
                options
                    .iter()
                    .find(|option| option.get("id").and_then(Value::as_str) == Some(config_id))
                    .cloned()
            });
        let Some(option) = option else {
            return Err(AgentsError::validation(
                "Агент не поддерживает эту настройку",
            ));
        };
        let category = option.get("category").and_then(Value::as_str);
        if category == Some("mode") {
            return self.set_mode(session_id, value).await;
        }
        if category == Some("model") {
            return self.set_model(session_id, value).await;
        }
        self.update_session_metadata(session_id, |metadata| {
            let mut preferred = metadata
                .get("preferredConfig")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            preferred.insert(config_id.to_string(), Value::String(value.to_string()));
            metadata.insert("preferredConfig".to_string(), Value::Object(preferred));
        })?;
        let acp_id = state
            .acp_session_id
            .lock()
            .expect("acp session id mutex")
            .clone()
            .or_else(|| session.acp_session_id.clone());
        if let Some(acp_id) = acp_id {
            let result = state
                .lease
                .set_config(json!({
                    "sessionId": acp_id,
                    "configId": config_id,
                    "value": value
                }))
                .await?;
            if let Some(options) = result.get("configOptions").cloned() {
                self.update_session_metadata(session_id, |metadata| {
                    metadata.insert("configOptions".to_string(), options);
                })?;
            }
        }
        Ok(())
    }

    pub(crate) async fn run_turn(
        &self,
        session_id: &str,
        context: TurnLaunchContext,
    ) -> AgentsResult<TurnOutcome> {
        self.ensure_idle_task();
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(AgentsError::internal("Agents runtime is shutting down"));
        }
        let lifecycle = self.lifecycle_lock(session_id);
        let queued_receiver = {
            let _guard = lifecycle.lock().await;
            let state = self.start_session_locked(session_id, &context).await?;
            if state.busy.load(Ordering::SeqCst) {
                let content = serialize_prompt(&context);
                let mut waiters = self
                    .inner
                    .queue_waiters
                    .lock()
                    .expect("queue waiters mutex");
                let prompt = self.inner.repository.enqueue_prompt(session_id, &content)?;
                let (sender, receiver) = oneshot::channel();
                waiters.insert(
                    prompt.id,
                    QueueWaiter {
                        context: context.clone(),
                        sender,
                    },
                );
                drop(waiters);
                self.notify_queue_changed(session_id);
                Some(receiver)
            } else {
                self.begin_turn_locked(session_id, &state, &context);
                None
            }
        };
        if let Some(receiver) = queued_receiver {
            return receiver
                .await
                .map_err(|_| AgentsError::internal("Очередь промптов была прервана"))?;
        }
        self.execute_turn(session_id, context).await
    }

    async fn execute_turn(
        &self,
        session_id: &str,
        context: TurnLaunchContext,
    ) -> AgentsResult<TurnOutcome> {
        let Some(state) = self.live(session_id) else {
            return Err(AgentsError::internal("Сессия не запущена"));
        };
        let result = self.run_prompt(session_id, &state, &context).await;
        self.finish_turn(session_id, &state);
        result
    }

    async fn run_prompt(
        &self,
        session_id: &str,
        state: &Arc<LiveSession>,
        context: &TurnLaunchContext,
    ) -> AgentsResult<TurnOutcome> {
        let session = self.inner.repository.get_session(session_id)?;
        let text = text_from_blocks(&context.content_blocks);
        let mut metadata = object_or_empty(&session.metadata);
        let mut metadata_changed = false;
        if metadata.get("needsContext").and_then(Value::as_bool) == Some(true) {
            metadata.insert("needsContext".to_string(), Value::Bool(false));
            metadata_changed = true;
        }
        let title_source = metadata
            .get("titleSource")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut patch = SessionPatch {
            status: Some("thinking".to_string()),
            reason: Some(String::new()),
            ..SessionPatch::default()
        };
        if session.title == "Новый чат"
            && !matches!(
                title_source.as_deref(),
                Some("manual") | Some("custom") | Some("agent")
            )
        {
            patch.title = Some(title_for_prompt(&text));
        }
        if metadata_changed {
            patch.metadata = Some(Value::Object(metadata));
        }
        self.update_session_internal(session_id, patch, true)?;
        let mut user_payload = json!({"content": context.content_blocks, "text": text});
        if context.briefing {
            if let Some(object) = user_payload.as_object_mut() {
                object.insert("briefing".to_string(), Value::Bool(true));
            }
        }
        self.add_event_internal(session_id, "user", user_payload)?;
        let acp_id = state
            .acp_session_id
            .lock()
            .expect("acp session id mutex")
            .clone()
            .or_else(|| session.acp_session_id.clone())
            .ok_or_else(|| AgentsError::acp("ACP session is not ready"))?;
        let callbacks = self.callbacks();
        if let Some(callbacks) = &callbacks {
            callbacks
                .on_turn_start(
                    session_id,
                    TurnSignal::TurnStart {
                        text,
                        git_for_turn: context.git_for_turn,
                    },
                )
                .await?;
        }
        let mut stop_reason = String::new();
        let mut prompt_blocks = context
            .prompt_blocks
            .clone()
            .unwrap_or_else(|| context.content_blocks.clone());
        let mut final_error: Option<AgentsError> = None;
        loop {
            let response = state
                .lease
                .prompt(json!({
                    "sessionId": acp_id,
                    "prompt": prompt_blocks
                }))
                .await;
            match response {
                Ok(value) => {
                    stop_reason = value
                        .get("stopReason")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if state.stopping.load(Ordering::SeqCst) {
                        return Ok(TurnOutcome { stop_reason });
                    }
                    self.flush_state(session_id, state);
                    if state.cancelled.load(Ordering::SeqCst)
                        || !matches!(stop_reason.as_str(), "end_turn" | "cancelled" | "refusal")
                    {
                        break;
                    }
                    let directive = match callbacks.as_ref() {
                        Some(callbacks) => match callbacks
                            .follow_up(
                                session_id,
                                FollowUpQuery {
                                    stop_reason: Some(stop_reason.clone()),
                                    error: None,
                                },
                            )
                            .await
                        {
                            Ok(directive) => directive,
                            Err(error) => {
                                final_error = Some(error);
                                break;
                            }
                        },
                        None => FollowUpDirective::None,
                    };
                    match directive {
                        FollowUpDirective::None => break,
                        FollowUpDirective::Prompt { content_blocks } => {
                            if state.cancelled.load(Ordering::SeqCst) {
                                break;
                            }
                            prompt_blocks = content_blocks;
                            continue;
                        }
                        FollowUpDirective::Notice { text } => {
                            let _ = self.add_event_internal(
                                session_id,
                                "notice",
                                json!({"text": text}),
                            );
                            break;
                        }
                    }
                }
                Err(error) => {
                    if state.stopping.load(Ordering::SeqCst) {
                        return Err(error);
                    }
                    if state.cancelled.load(Ordering::SeqCst) {
                        stop_reason = "cancelled".to_string();
                        break;
                    }
                    self.flush_state(session_id, state);
                    let mut recovered: Option<Option<Vec<Value>>> = None;
                    if let Some(callbacks) = callbacks.as_ref() {
                        if let Ok(directive) = callbacks
                            .follow_up(
                                session_id,
                                FollowUpQuery {
                                    stop_reason: None,
                                    error: Some(error.to_string()),
                                },
                            )
                            .await
                        {
                            match directive {
                                FollowUpDirective::Prompt { content_blocks } => {
                                    recovered = Some(Some(content_blocks));
                                }
                                FollowUpDirective::Notice { text } => {
                                    self.flush_state(session_id, state);
                                    let _ = self.add_event_internal(
                                        session_id,
                                        "notice",
                                        json!({"text": text}),
                                    );
                                    stop_reason = "end_turn".to_string();
                                    recovered = Some(None);
                                }
                                FollowUpDirective::None => {}
                            }
                        }
                    }
                    match recovered {
                        Some(Some(content_blocks)) => {
                            if state.cancelled.load(Ordering::SeqCst) {
                                stop_reason = "cancelled".to_string();
                                break;
                            }
                            prompt_blocks = content_blocks;
                            continue;
                        }
                        Some(None) => break,
                        None => {
                            final_error = Some(error);
                            break;
                        }
                    }
                }
            }
        }
        if let Some(error) = final_error {
            if state.stopping.load(Ordering::SeqCst) {
                return Err(error);
            }
            let reason = agent_failure(&error, &state.lease.stderr());
            self.flush_state(session_id, state);
            let _ = self.update_session_internal(
                session_id,
                SessionPatch {
                    status: Some("error".to_string()),
                    reason: Some(reason.clone()),
                    ..SessionPatch::default()
                },
                true,
            );
            self.emit_signal(
                session_id,
                TurnSignal::ErrorState {
                    reason: reason.clone(),
                },
            );
            return Err(error);
        }
        if state.stopping.load(Ordering::SeqCst) {
            return Ok(TurnOutcome { stop_reason });
        }
        self.add_event_internal(session_id, "turn_end", json!({"stopReason": stop_reason}))?;
        let latest = self.inner.repository.get_session(session_id)?;
        if latest.status == "thinking" && !state.stopping.load(Ordering::SeqCst) {
            let status = if context.turn_end_status.is_empty() {
                "ready"
            } else {
                context.turn_end_status.as_str()
            };
            let _ = self.update_session_internal(
                session_id,
                SessionPatch {
                    status: Some(status.to_string()),
                    reason: Some(context.turn_end_reason.clone()),
                    ..SessionPatch::default()
                },
                true,
            );
        }
        self.emit_signal(session_id, TurnSignal::TurnEnd);
        Ok(TurnOutcome { stop_reason })
    }

    fn finish_turn(&self, session_id: &str, state: &Arc<LiveSession>) {
        state.busy.store(false, Ordering::SeqCst);
        state.git_for_turn.store(false, Ordering::SeqCst);
        *state.turn_id.lock().expect("turn id mutex") = String::new();
        state.cancel_tx.send_replace(true);
        state.idle_since_ms.store(self.now_ms(), Ordering::SeqCst);
        if self.inner.shutting_down.load(Ordering::SeqCst)
            || state.cancelled.load(Ordering::SeqCst)
            || state.stopping.load(Ordering::SeqCst)
        {
            return;
        }
        let should_dispatch = self
            .inner
            .repository
            .get_session(session_id)
            .map(|session| session.status == "ready")
            .unwrap_or(false)
            && self
                .inner
                .repository
                .queued_prompts(session_id)
                .map(|prompts| !prompts.is_empty())
                .unwrap_or(false);
        if should_dispatch {
            let runtime = self.clone();
            let id = session_id.to_string();
            self.spawn_background(async move {
                runtime.process_next_queued(&id).await;
            });
        }
    }

    async fn prepare_queued_context(
        &self,
        session_id: &str,
        content: &str,
    ) -> AgentsResult<TurnLaunchContext> {
        if let Some(callbacks) = self.callbacks() {
            if let Some(context) = callbacks.prepare_queued_prompt(session_id, content).await? {
                return Ok(context);
            }
        }
        let Some(state) = self.live(session_id) else {
            return Err(AgentsError::internal("Сессия не запущена"));
        };
        let Some(mut last) = state
            .last_context
            .lock()
            .expect("last context mutex")
            .clone()
        else {
            return Err(AgentsError::internal("Контекст сессии не готов"));
        };
        let (blocks, git) = parse_queued_prompt(content);
        last.content_blocks = blocks;
        last.prompt_blocks = None;
        last.git_for_turn = git;
        last.briefing = false;
        Ok(last)
    }

    async fn process_next_queued(&self, session_id: &str) {
        let lifecycle = self.lifecycle_lock(session_id);
        let prepared = {
            let _guard = lifecycle.lock().await;
            if self.inner.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            let Some(state) = self.live(session_id) else {
                return;
            };
            if state.busy.load(Ordering::SeqCst)
                || state.cancelled.load(Ordering::SeqCst)
                || state.stopping.load(Ordering::SeqCst)
            {
                return;
            }
            let Ok(session) = self.inner.repository.get_session(session_id) else {
                return;
            };
            if session.status != "ready" {
                return;
            }
            let Some((next, waiter)) = self.take_next_queued(session_id) else {
                return;
            };
            self.notify_queue_changed(session_id);
            let (cached_context, sender) = match waiter {
                Some(waiter) => (Some(waiter.context), Some(waiter.sender)),
                None => (None, None),
            };
            let context = if let Some(context) =
                cached_context.filter(|context| serialize_prompt(context) == next.content)
            {
                context
            } else {
                // Reserve the turn while the host prepares the context so the
                // session is never observed as idle between queued turns.
                state.busy.store(true, Ordering::SeqCst);
                match self.prepare_queued_context(session_id, &next.content).await {
                    Ok(context) => {
                        if state.cancelled.load(Ordering::SeqCst)
                            || state.stopping.load(Ordering::SeqCst)
                        {
                            state.busy.store(false, Ordering::SeqCst);
                            return;
                        }
                        context
                    }
                    Err(error) => {
                        state.busy.store(false, Ordering::SeqCst);
                        let reason = error.to_string();
                        let _ = self.update_session_internal(
                            session_id,
                            SessionPatch {
                                status: Some("error".to_string()),
                                reason: Some(reason.clone()),
                                ..SessionPatch::default()
                            },
                            true,
                        );
                        self.emit_signal(session_id, TurnSignal::ErrorState { reason });
                        return;
                    }
                }
            };
            self.begin_turn_locked(session_id, &state, &context);
            Some((context, sender))
        };
        let Some((context, sender)) = prepared else {
            return;
        };
        let result = self.execute_turn(session_id, context).await;
        if let Some(sender) = sender {
            let _ = sender.send(result);
        }
    }

    fn take_next_queued(
        &self,
        session_id: &str,
    ) -> Option<(QueuedPromptRecord, Option<QueueWaiter>)> {
        let mut waiters = self
            .inner
            .queue_waiters
            .lock()
            .expect("queue waiters mutex");
        let next = self
            .inner
            .repository
            .queued_prompts(session_id)
            .ok()?
            .into_iter()
            .next()?;
        self.inner
            .repository
            .edit_queued_prompt(session_id, &next.id, None)
            .ok()?;
        let waiter = waiters.remove(&next.id);
        Some((next, waiter))
    }

    pub(crate) async fn cancel_session(&self, session_id: &str) -> AgentsResult<()> {
        if self.live(session_id).is_none()
            && self
                .inner
                .starting
                .lock()
                .expect("starting sessions mutex")
                .contains(session_id)
        {
            let lifecycle = self.lifecycle_lock(session_id);
            let _guard = lifecycle.lock().await;
        }
        let Some(state) = self.live(session_id) else {
            let session = self.inner.repository.get_session(session_id)?;
            if matches!(session.status.as_str(), "starting" | "thinking") {
                let _ = self.update_session_internal(
                    session_id,
                    SessionPatch {
                        status: Some("ready".to_string()),
                        reason: Some(String::new()),
                        ..SessionPatch::default()
                    },
                    true,
                );
            }
            return Ok(());
        };
        state.cancelled.store(true, Ordering::SeqCst);
        state.cancel_tx.send_replace(true);
        let acp_id = state
            .acp_session_id
            .lock()
            .expect("acp session id mutex")
            .clone();
        if let Some(acp_id) = acp_id {
            state.lease.cancel(json!({"sessionId": acp_id})).await?;
        }
        Ok(())
    }

    pub(crate) async fn close_session(&self, session_id: &str) -> AgentsResult<()> {
        let lifecycle = self.lifecycle_lock(session_id);
        let _lifecycle_guard = lifecycle.lock().await;
        let stop_lock = self.stop_lock(session_id);
        let _stop_guard = stop_lock.lock().await;
        let state = self
            .inner
            .live
            .lock()
            .expect("live sessions mutex")
            .remove(session_id);
        let Some(state) = state else {
            return Ok(());
        };
        state.stopping.store(true, Ordering::SeqCst);
        state.cancelled.store(true, Ordering::SeqCst);
        state.cancel_tx.send_replace(true);
        self.remove_acp_mapping(session_id, &state);
        self.flush_state(session_id, &state);
        cleanup_hook(&state);
        let busy_acp_id = if state.busy.load(Ordering::SeqCst) {
            state
                .acp_session_id
                .lock()
                .expect("acp session id mutex")
                .clone()
        } else {
            None
        };
        if let Some(acp_id) = busy_acp_id {
            let _ = state.lease.cancel(json!({"sessionId": acp_id})).await;
        }
        state.lease.release().await
    }

    pub(crate) async fn set_model(&self, session_id: &str, model: &str) -> AgentsResult<()> {
        self.inner.repository.get_session(session_id)?;
        let Some(state) = self.live(session_id) else {
            self.update_session_internal(
                session_id,
                SessionPatch {
                    model: Some(model.to_string()),
                    ..SessionPatch::default()
                },
                true,
            )?;
            return Ok(());
        };
        self.set_model_with_state(session_id, &state, model).await
    }

    pub(crate) async fn set_mode(&self, session_id: &str, mode_id: &str) -> AgentsResult<()> {
        if is_bypass_mode(mode_id) {
            return Err(AgentsError::validation(
                "Этот режим недоступен: он отключает запросы разрешений",
            ));
        }
        let session = self.inner.repository.get_session(session_id)?;
        self.update_session_metadata(session_id, |metadata| {
            metadata.insert(
                "preferredMode".to_string(),
                Value::String(mode_id.to_string()),
            );
        })?;
        if let Some(state) = self.live(session_id) {
            let acp_id = state
                .acp_session_id
                .lock()
                .expect("acp session id mutex")
                .clone()
                .or_else(|| session.acp_session_id.clone());
            if !state.loading.load(Ordering::SeqCst) && acp_id.is_some() {
                self.apply_mode_with_state(session_id, &state, mode_id)
                    .await?;
            } else {
                self.remember_mode(session_id, mode_id);
            }
        } else {
            self.remember_mode(session_id, mode_id);
        }
        Ok(())
    }

    pub(crate) async fn set_config(
        &self,
        session_id: &str,
        config_id: &str,
        value: &str,
    ) -> AgentsResult<()> {
        let session = self.inner.repository.get_session(session_id)?;
        let metadata = object_or_empty(&session.metadata);
        let option = metadata
            .get("configOptions")
            .and_then(Value::as_array)
            .and_then(|options| {
                options
                    .iter()
                    .find(|option| option.get("id").and_then(Value::as_str) == Some(config_id))
                    .cloned()
            });
        let Some(option) = option else {
            return Err(AgentsError::validation(
                "Агент не поддерживает эту настройку",
            ));
        };
        match option.get("category").and_then(Value::as_str) {
            Some("mode") => return self.set_mode(session_id, value).await,
            Some("model") => return self.set_model(session_id, value).await,
            _ => {}
        }
        self.update_session_metadata(session_id, |metadata| {
            let mut preferred = metadata
                .get("preferredConfig")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            preferred.insert(config_id.to_string(), Value::String(value.to_string()));
            metadata.insert("preferredConfig".to_string(), Value::Object(preferred));
        })?;
        let Some(state) = self.live(session_id) else {
            return Ok(());
        };
        let acp_id = state
            .acp_session_id
            .lock()
            .expect("acp session id mutex")
            .clone()
            .or_else(|| session.acp_session_id.clone());
        let Some(acp_id) = acp_id else {
            return Ok(());
        };
        let result = state
            .lease
            .set_config(json!({
                "sessionId": acp_id,
                "configId": config_id,
                "value": value
            }))
            .await?;
        if let Some(options) = result.get("configOptions").cloned() {
            self.update_session_metadata(session_id, |metadata| {
                metadata.insert("configOptions".to_string(), options);
            })?;
        }
        Ok(())
    }

    pub(crate) async fn switch_agent(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> AgentsResult<AgentSessionRecord> {
        let session = self.inner.repository.get_session(session_id)?;
        if session.agent_id == agent_id {
            return Ok(session);
        }
        let config = get_agent_config(self.inner.settings.as_ref(), agent_id)?
            .ok_or_else(|| AgentsError::not_found("Агент не найден"))?;
        let live_busy = self.live(session_id).is_some_and(|state| {
            state.busy.load(Ordering::SeqCst) || state.loading.load(Ordering::SeqCst)
        });
        let starting = self
            .inner
            .starting
            .lock()
            .expect("starting sessions mutex")
            .contains(session_id);
        if live_busy
            || starting
            || matches!(session.status.as_str(), "thinking" | "starting" | "waiting")
        {
            return Err(AgentsError::conflict("Дождитесь окончания хода"));
        }
        self.close_session(session_id).await?;
        cleanup_antigravity_state(self.inner.launch_env.data_dir(), session_id);
        if get_agent_config(self.inner.settings.as_ref(), agent_id)?.is_none()
            || self.inner.guard_state.is_changing(agent_id)
        {
            return Err(AgentsError::conflict(
                "Агент удалён или его настройки изменяются. Выберите другого агента.",
            ));
        }
        let fresh = self.inner.repository.get_session(session_id)?;
        let mut kept = object_or_empty(&fresh.metadata);
        for key in AGENT_OWN_METADATA {
            kept.remove(key);
        }
        let has_history = self
            .inner
            .repository
            .history(session_id)?
            .iter()
            .any(|event| event.event_type == "user" || event.event_type == "assistant");
        kept.insert("briefed".to_string(), Value::Bool(false));
        kept.insert("needsContext".to_string(), Value::Bool(has_history));
        let updated = self.update_session_internal(
            session_id,
            SessionPatch {
                agent_id: Some(agent_id.to_string()),
                model: Some(config.model.clone()),
                acp_session_id: Some(String::new()),
                status: Some("ready".to_string()),
                reason: Some(String::new()),
                metadata: Some(Value::Object(kept)),
                ..SessionPatch::default()
            },
            true,
        )?;
        if has_history {
            self.add_event_internal(
                session_id,
                "notice",
                json!({"text": format!("Агент сменён на «{}». История чата уйдёт ему со следующим сообщением.", config.name)}),
            )?;
        }
        let runtime = self.clone();
        let id = session_id.to_string();
        self.spawn_background(async move {
            if runtime.inner.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            let lifecycle = runtime.lifecycle_lock(&id);
            let _guard = lifecycle.lock().await;
            if let Err(error) = runtime.start_session_locked(&id, &default_context()).await {
                let _ = error;
            }
        });
        Ok(updated)
    }

    pub(crate) fn session_turn_active(&self, session_id: &str) -> bool {
        if self
            .inner
            .starting
            .lock()
            .expect("starting sessions mutex")
            .contains(session_id)
        {
            return true;
        }
        self.live(session_id).is_some_and(|state| {
            state.busy.load(Ordering::SeqCst) || state.loading.load(Ordering::SeqCst)
        })
    }

    pub(crate) fn resolve_session_by_acp_id(&self, acp_session_id: &str) -> Option<String> {
        self.inner
            .acp_session_ids
            .lock()
            .expect("acp session map mutex")
            .get(acp_session_id)
            .cloned()
    }

    pub(crate) fn session_streaming(&self, session_id: &str) -> Option<StreamingSnapshot> {
        let state = self.live(session_id)?;
        if state.stopping.load(Ordering::SeqCst) {
            return None;
        }
        let streaming = state.streaming.lock().expect("streaming mutex");
        Some(StreamingSnapshot {
            text: streaming.text.clone(),
            kind: streaming.text_type.clone(),
        })
    }

    // Authorization callbacks

    async fn authorize_permission(&self, session_id: &str, params: Value) -> AgentsResult<Value> {
        let Some(state) = self.live(session_id) else {
            return Ok(cancelled_permission_response());
        };
        if state.cancelled.load(Ordering::SeqCst) || state.stopping.load(Ordering::SeqCst) {
            return Ok(cancelled_permission_response());
        }
        let tool_call = params.get("toolCall").cloned().unwrap_or_else(|| json!({}));
        let tool_call_id = tool_call
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut merged = if let Some(tool_call_id) = tool_call_id.as_deref() {
            self.inner
                .repository
                .tool_call_payload(session_id, tool_call_id)?
                .and_then(|value| value.as_object().cloned())
                .unwrap_or_default()
        } else {
            Map::new()
        };
        if let Some(record) = tool_call.as_object() {
            for (key, value) in record {
                if !value.is_null() {
                    merged.insert(key.clone(), value.clone());
                }
            }
        }
        let options = params
            .get("options")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let request = PermissionAuthRequest {
            tool_call: Value::Object(merged),
            options,
        };
        let Some(callbacks) = self.callbacks() else {
            return Ok(cancelled_permission_response());
        };
        let _pending = PendingAuthGuard::new(&state);
        let cancel_rx = state.cancel_tx.subscribe();
        let response = tokio::select! {
            result = callbacks.authorize_permission(session_id, request) => result?,
            _ = wait_for_cancel(cancel_rx) => return Ok(cancelled_permission_response()),
        };
        let mut value = json!({"outcome": response.outcome});
        if let Some(meta) = response._meta {
            value["_meta"] = meta;
        }
        Ok(value)
    }

    async fn authorize_fs_request(
        &self,
        session_id: &str,
        operation: FsOperation,
        params: Value,
    ) -> AgentsResult<Value> {
        let Some(state) = self.live(session_id) else {
            return Err(AgentsError::acp("ACP filesystem access denied"));
        };
        if state.cancelled.load(Ordering::SeqCst) || state.stopping.load(Ordering::SeqCst) {
            return Err(AgentsError::acp("ACP filesystem access denied"));
        }
        let request_path = params
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| AgentsError::acp("ACP filesystem access denied"))?;
        let cwd = state.cwd.lock().expect("cwd mutex").clone();
        let candidate = resolve_request_path(&cwd, request_path);
        let physical = resolve_physical_target(&candidate)
            .map_err(|error| AgentsError::acp(format!("ACP filesystem access denied: {error}")))?;
        let Some(callbacks) = self.callbacks() else {
            return Err(AgentsError::acp("ACP filesystem access denied"));
        };
        let _pending = PendingAuthGuard::new(&state);
        let cancel_rx = state.cancel_tx.subscribe();
        let decision = tokio::select! {
            result = callbacks.authorize_fs(
                session_id,
                FsAuthRequest {
                    operation,
                    path: physical.clone(),
                },
            ) => result?,
            _ = wait_for_cancel(cancel_rx) => return Err(AgentsError::acp("ACP filesystem access denied")),
        };
        match decision {
            FsAuthDecision::Allow => {}
            FsAuthDecision::Deny { reason } => {
                return Err(AgentsError::acp(
                    reason
                        .filter(|value| !value.trim().is_empty())
                        .unwrap_or_else(|| "ACP filesystem access denied".to_string()),
                ));
            }
        }
        match operation {
            FsOperation::Read => {
                let content = std::fs::read_to_string(&physical)
                    .map_err(|error| AgentsError::acp(format!("Failed to read file: {error}")))?;
                let line = params.get("line").and_then(Value::as_i64);
                let limit = params.get("limit").and_then(Value::as_i64);
                if line.is_none() && limit.is_none() {
                    return Ok(json!({"content": content}));
                }
                let lines: Vec<&str> = content.split('\n').collect();
                let start = line.unwrap_or(1).saturating_sub(1).max(0) as usize;
                let end = limit.map(|limit| start.saturating_add(limit.max(0) as usize));
                let end = end.unwrap_or(lines.len()).min(lines.len());
                let content = if start >= lines.len() {
                    String::new()
                } else {
                    lines[start..end].join("\n")
                };
                Ok(json!({"content": content}))
            }
            FsOperation::Write => {
                let content = params.get("content").and_then(Value::as_str).unwrap_or("");
                if let Some(parent) = physical.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| {
                        AgentsError::acp(format!("Failed to create directory: {error}"))
                    })?;
                }
                std::fs::write(&physical, content.as_bytes())
                    .map_err(|error| AgentsError::acp(format!("Failed to write file: {error}")))?;
                Ok(json!({}))
            }
        }
    }

    // Process lifecycle callbacks

    fn process_failed(&self, session_id: &str, reason: String) {
        let state = {
            let mut live = self.inner.live.lock().expect("live sessions mutex");
            match live.get(session_id) {
                Some(state) if !state.stopping.swap(true, Ordering::SeqCst) => {
                    let state = Arc::clone(state);
                    live.remove(session_id);
                    Some(state)
                }
                _ => None,
            }
        };
        let Some(state) = state else {
            return;
        };
        state.cancelled.store(true, Ordering::SeqCst);
        state.cancel_tx.send_replace(true);
        self.remove_acp_mapping(session_id, &state);
        self.flush_state(session_id, &state);
        cleanup_hook(&state);
        let _ = self.update_session_internal(
            session_id,
            SessionPatch {
                status: Some("error".to_string()),
                reason: Some(reason.clone()),
                ..SessionPatch::default()
            },
            true,
        );
        let has_history = self
            .inner
            .repository
            .history(session_id)
            .map(|events| {
                events
                    .iter()
                    .any(|event| event.event_type == "user" || event.event_type == "assistant")
            })
            .unwrap_or(false);
        if has_history {
            let _ = self.update_session_metadata(session_id, |metadata| {
                metadata.insert("needsContext".to_string(), Value::Bool(true));
            });
        }
        self.emit_signal(
            session_id,
            TurnSignal::ErrorState {
                reason: reason.clone(),
            },
        );
        let runtime = self.clone();
        let id = session_id.to_string();
        let stop_lock = self.stop_lock(session_id);
        let handle = tokio::spawn(async move {
            let _guard = stop_lock.lock().await;
            let _ = state.lease.release().await;
            let _ = (runtime, id);
        });
        self.inner
            .pending_stops
            .lock()
            .expect("pending stops mutex")
            .push(handle);
    }

    pub(crate) async fn shutdown(&self) -> AgentsResult<()> {
        self.inner.shutting_down.store(true, Ordering::SeqCst);
        if let Some(task) = self.inner.idle_task.lock().expect("idle task mutex").take() {
            task.abort();
        }
        {
            let mut waiters = self
                .inner
                .queue_waiters
                .lock()
                .expect("queue waiters mutex");
            for (_, waiter) in waiters.drain() {
                let _ = waiter.sender.send(Err(AgentsError::Cancelled));
            }
        }
        loop {
            let starting = self
                .inner
                .starting
                .lock()
                .expect("starting sessions mutex")
                .is_empty();
            if starting {
                break;
            }
            tokio::task::yield_now().await;
        }
        let ids: Vec<String> = self
            .inner
            .live
            .lock()
            .expect("live sessions mutex")
            .keys()
            .cloned()
            .collect();
        for id in ids {
            let _ = self.close_session(&id).await;
        }
        loop {
            let tasks: Vec<JoinHandle<()>> = {
                let mut background = self
                    .inner
                    .background
                    .lock()
                    .expect("background tasks mutex");
                background.drain(..).collect()
            };
            if tasks.is_empty() {
                break;
            }
            for task in tasks {
                let _ = task.await;
            }
        }
        let stops: Vec<JoinHandle<()>> = {
            let mut pending = self
                .inner
                .pending_stops
                .lock()
                .expect("pending stops mutex");
            pending.drain(..).collect()
        };
        for stop in stops {
            let _ = stop.await;
        }
        let remaining: Vec<String> = self
            .inner
            .live
            .lock()
            .expect("live sessions mutex")
            .keys()
            .cloned()
            .collect();
        for id in remaining {
            let _ = self.close_session(&id).await;
        }
        self.inner.pool.shutdown().await;
        self.inner.gateway.shutdown().await;
        Ok(())
    }

    // Guards and lifecycle hooks

    fn collect_mutation_blockers(&self, agent_id: &str) -> AgentsResult<MutationBlockers> {
        let mut blockers = MutationBlockers {
            probing: self.inner.guard_state.is_probing(agent_id),
            ..MutationBlockers::default()
        };
        let sessions = self.inner.repository.list_sessions(None)?;
        for session in sessions
            .into_iter()
            .filter(|session| session.agent_id == agent_id)
        {
            if self
                .inner
                .starting
                .lock()
                .expect("starting sessions mutex")
                .contains(&session.id)
            {
                blockers.starting = true;
            }
            if self
                .inner
                .repository
                .queued_prompts(&session.id)
                .map(|prompts| !prompts.is_empty())
                .unwrap_or(false)
            {
                blockers.queued_prompts = true;
            }
            if let Some(state) = self.live(&session.id) {
                if state.busy.load(Ordering::SeqCst) {
                    blockers.active_turn = true;
                }
                if state.loading.load(Ordering::SeqCst) {
                    blockers.loading = true;
                }
                if state.pending_permissions.load(Ordering::SeqCst) > 0 {
                    blockers.pending_permissions = true;
                }
            }
        }
        Ok(blockers)
    }

    pub(crate) async fn acquire_agent_mutation_guard(
        &self,
        agent_id: &str,
    ) -> AgentsResult<AgentMutationGuard> {
        let blockers = self.collect_mutation_blockers(agent_id)?;
        validate_agent_mutation(blockers)?;
        let guard = self.inner.guard_state.acquire(agent_id, blockers)?;
        let recheck = self.collect_mutation_blockers(agent_id)?;
        if recheck.blocks_mutation() {
            drop(guard);
            validate_agent_mutation(recheck)?;
            return Err(AgentsError::conflict(
                "Дождитесь окончания работы агента перед изменением настроек или удалением",
            ));
        }
        let idle_ids: Vec<String> = self
            .inner
            .live
            .lock()
            .expect("live sessions mutex")
            .iter()
            .filter(|(_, state)| {
                state.agent_id == agent_id && !state.stopping.load(Ordering::SeqCst)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in idle_ids {
            self.close_session(&id).await?;
        }
        Ok(guard)
    }

    pub(crate) fn handle_agent_deleted(
        &self,
        agent_id: &str,
        display_name: &str,
    ) -> AgentsResult<()> {
        self.inner
            .repository
            .set_deleted_agent_name(agent_id, display_name)?;
        self.inner.repository.clear_agent_options(agent_id)?;
        self.inner.cli.forget_agent_cli_state(agent_id);
        if let Some(callbacks) = self.callbacks() {
            if let Ok(sessions) = self.inner.repository.list_sessions(None) {
                for session in sessions
                    .into_iter()
                    .filter(|session| session.agent_id == agent_id)
                {
                    callbacks.on_session_updated(&session);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn handle_agent_updated(
        &self,
        agent_id: &str,
        connection_changed: bool,
        install_changed: bool,
    ) -> AgentsResult<()> {
        if connection_changed {
            self.inner.repository.clear_agent_options(agent_id)?;
        }
        if install_changed {
            self.inner.cli.forget_agent_cli_state(agent_id);
        }
        Ok(())
    }

    // Probe / one-shot / CLI / limits / proxy

    pub(crate) fn cached_agent_options(
        &self,
        agent_id: &str,
    ) -> AgentsResult<Option<AcpOptionsRecord>> {
        self.inner.probes.cached_agent_options(agent_id)
    }

    pub(crate) async fn probe_agent_options(
        &self,
        agent_id: &str,
        refresh: bool,
        client_version: &str,
    ) -> AgentsResult<AcpOptionsRecord> {
        let _probe: ProbeGuard = self.inner.guard_state.begin_probe(agent_id)?;
        self.inner
            .probes
            .probe_agent_options(agent_id, refresh, client_version)
            .await
    }

    pub(crate) async fn run_one_shot(&self, request: OneShotRequest) -> AgentsResult<String> {
        self.inner.one_shot.run_one_shot(request).await
    }

    pub(crate) async fn cli_status(&self, agent_id: &str) -> AgentsResult<AgentCliStatus> {
        self.inner.cli.cli_status(agent_id).await
    }

    pub(crate) async fn install_agent_cli(&self, agent_id: &str) -> AgentsResult<()> {
        self.inner.cli.install_agent_cli(agent_id).await
    }

    pub(crate) async fn update_agent_cli(&self, agent_id: &str) -> AgentsResult<AgentUpdateResult> {
        self.inner.cli.update_agent_cli(agent_id).await
    }

    pub(crate) async fn agent_limits(
        &self,
        agent_id: &str,
        force: bool,
        client_version: &str,
    ) -> AgentsResult<AgentLimits> {
        self.inner
            .limits
            .agent_limits(agent_id, force, client_version)
            .await
    }

    pub(crate) fn reconfigure_proxy(&self, connection: Option<UpstreamProxyConfig>) {
        self.inner.gateway.configure(connection);
    }

    pub(crate) async fn local_proxy_url(&self) -> AgentsResult<String> {
        self.inner.gateway.local_proxy_url().await
    }

    pub(crate) async fn check_agent_proxy(&self) -> AgentsResult<AgentProxyCheck> {
        let connection = get_proxy_connection(self.inner.settings.as_ref())?;
        Ok(proxy_check(&connection, &DEFAULT_PROXY_CHECK_TARGETS).await)
    }

    pub(crate) async fn resolved_agent_env(
        &self,
        agent_id: &str,
        extra_env: &BTreeMap<String, String>,
    ) -> AgentsResult<BTreeMap<String, String>> {
        let config = get_agent_config(self.inner.settings.as_ref(), agent_id)?
            .ok_or_else(|| AgentsError::not_found("Агент не найден"))?;
        self.inner.launch_env.resolve(&config, extra_env).await
    }

    pub(crate) fn describe_native_tool(
        &self,
        harness: &str,
        tool_name: &str,
        input: &Value,
    ) -> Value {
        super::native_tool_policy::describe_native_tool(harness, tool_name, input)
    }
}

fn adapter_callbacks(weak: Weak<RuntimeInner>, session_id: String) -> AdapterCallbacks {
    let update_weak = Weak::clone(&weak);
    let update_id = session_id.clone();
    let update: Arc<dyn Fn(Value) + Send + Sync> = Arc::new(move |params| {
        if let Some(inner) = update_weak.upgrade() {
            SessionsRuntime { inner }.handle_session_update(&update_id, &params);
        }
    });
    let permission_weak = Weak::clone(&weak);
    let permission_id = session_id.clone();
    let permission: Arc<dyn Fn(Value) -> crate::acp::CallbackFuture<Value> + Send + Sync> =
        Arc::new(move |params| {
            let inner = permission_weak.upgrade();
            let id = permission_id.clone();
            Box::pin(async move {
                match inner {
                    Some(inner) => {
                        SessionsRuntime { inner }
                            .authorize_permission(&id, params)
                            .await
                    }
                    None => Ok(cancelled_permission_response()),
                }
            })
        });
    let read_weak = Weak::clone(&weak);
    let read_id = session_id.clone();
    let read_text_file: Arc<dyn Fn(Value) -> crate::acp::CallbackFuture<Value> + Send + Sync> =
        Arc::new(move |params| {
            let inner = read_weak.upgrade();
            let id = read_id.clone();
            Box::pin(async move {
                match inner {
                    Some(inner) => {
                        SessionsRuntime { inner }
                            .authorize_fs_request(&id, FsOperation::Read, params)
                            .await
                    }
                    None => Err(AgentsError::acp("ACP filesystem access denied")),
                }
            })
        });
    let write_weak = Weak::clone(&weak);
    let write_id = session_id.clone();
    let write_text_file: Arc<dyn Fn(Value) -> crate::acp::CallbackFuture<Value> + Send + Sync> =
        Arc::new(move |params| {
            let inner = write_weak.upgrade();
            let id = write_id.clone();
            Box::pin(async move {
                match inner {
                    Some(inner) => {
                        SessionsRuntime { inner }
                            .authorize_fs_request(&id, FsOperation::Write, params)
                            .await
                    }
                    None => Err(AgentsError::acp("ACP filesystem access denied")),
                }
            })
        });
    let failed_weak = Weak::clone(&weak);
    let failed_id = session_id;
    let failed: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |reason| {
        if let Some(inner) = failed_weak.upgrade() {
            SessionsRuntime { inner }.process_failed(&failed_id, reason);
        }
    });
    AdapterCallbacks {
        update,
        permission,
        read_text_file: Some(read_text_file),
        write_text_file: Some(write_text_file),
        failed,
    }
}

fn save_session_options(
    repository: &dyn AgentSessionsRepository,
    config: &AgentRuntimeConfig,
    response: &Value,
    initialized: &Value,
    now_ms: i64,
) -> AgentsResult<()> {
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
    let commands = response.get("commands").and_then(Value::as_array).cloned();
    let options = AcpOptionsRecord {
        commands,
        config_options: non_null("configOptions"),
        modes: non_null("modes"),
        models: non_null("models"),
        agent,
        capabilities: Some(json!({
            "loadSession": load_session,
            "mcpHttp": mcp_http,
        })),
        launch: Some(launch_signature_for(config)),
        at: now_ms,
    };
    let encoded = serde_json::to_string(&options)
        .map_err(|error| AgentsError::internal(error.to_string()))?;
    repository.write_agent_options(&config.id, &encoded, options.at)
}
