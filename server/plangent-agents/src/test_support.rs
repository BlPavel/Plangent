//! Shared test fixtures: an in-memory session repository and mocks of every
//! cross-domain trait used by the agents domain.

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::models::{
    AgentRuntimeConfig, AgentSessionRecord, AgentsError, AgentsResult, CreateSessionInput,
    FsAuthDecision, FsAuthRequest, PermissionAuthRequest, PermissionAuthResponse,
    QueuedPromptRecord, SessionEventRecord, SessionPatch, TurnSignal, UpstreamProxyConfig,
};
use crate::repositories::sqlite::RESTART_REASON;
use crate::repositories::{
    AgentConfigLookup, AgentSessionsRepository, ProcessTreeTerminator, ProxyConfigLookup,
    ReviewSessionCleaner, SessionHostCallbacks,
};

const INITIAL_TIMESTAMP: &str = "2026-01-01 00:00:00";
const UPDATED_TIMESTAMP: &str = "2026-01-01 00:00:01";
const EVENT_TIMESTAMP: &str = "2026-01-01T00:00:00.000Z";

#[derive(Default)]
struct MemoryState {
    sessions: Vec<AgentSessionRecord>,
    events: Vec<SessionEventRecord>,
    queue: Vec<QueuedPromptRecord>,
    options: BTreeMap<String, (String, i64)>,
}

/// In-memory `AgentSessionsRepository` with SQLite-compatible semantics for
/// fast unit tests and downstream mocks.
#[derive(Default)]
pub struct MemoryAgentSessionsRepository {
    state: Mutex<MemoryState>,
}

impl MemoryAgentSessionsRepository {
    /// Creates an empty repository.
    pub fn new() -> Self {
        Self::default()
    }

    fn session_with_activity(
        state: &MemoryState,
        session: &AgentSessionRecord,
    ) -> AgentSessionRecord {
        let mut result = session.clone();
        result.last_message_at = if session.role == "chat" {
            state
                .events
                .iter()
                .rev()
                .find(|event| {
                    event.session_id == session.id
                        && (event.event_type == "user" || event.event_type == "assistant")
                })
                .map(|event| event.created_at.clone())
        } else {
            None
        };
        result
    }

    fn not_found_session() -> AgentsError {
        AgentsError::not_found("Сессия не найдена")
    }
}

impl AgentSessionsRepository for MemoryAgentSessionsRepository {
    fn init_sessions(&self) -> AgentsResult<()> {
        let mut state = self.state.lock().expect("memory sessions mutex");
        for session in &mut state.sessions {
            if matches!(session.status.as_str(), "starting" | "thinking" | "waiting") {
                session.status = match session.role.as_str() {
                    "task-reviewer" => "error".to_string(),
                    "code-fixer" | "conflict-resolver" => "ready".to_string(),
                    _ => "waiting".to_string(),
                };
                session.reason = RESTART_REASON.to_string();
            }
        }
        Ok(())
    }

    fn create_session(&self, input: &CreateSessionInput) -> AgentsResult<AgentSessionRecord> {
        let mut state = self.state.lock().expect("memory sessions mutex");
        let mut metadata = match &input.metadata {
            Value::Null => Map::new(),
            Value::Object(map) => map.clone(),
            _ => {
                return Err(AgentsError::validation(
                    "Session metadata must be a JSON object",
                ));
            }
        };
        if input.title.is_some() {
            metadata.insert(
                "titleSource".to_string(),
                Value::String("custom".to_string()),
            );
        }
        let session = AgentSessionRecord {
            id: Uuid::new_v4().to_string(),
            project_id: input.project_id.clone(),
            task_id: input.task_id.clone(),
            step_ids: input.step_ids.clone(),
            role: input.role.clone(),
            agent_id: input.agent_id.clone(),
            model: input.model.clone(),
            acp_session_id: None,
            title: input
                .title
                .clone()
                .unwrap_or_else(|| "Новый чат".to_string()),
            status: "starting".to_string(),
            reason: String::new(),
            policy: input.policy.clone(),
            metadata: Value::Object(metadata),
            created_at: INITIAL_TIMESTAMP.to_string(),
            updated_at: INITIAL_TIMESTAMP.to_string(),
            last_message_at: None,
        };
        state.sessions.push(session.clone());
        Ok(session)
    }

    fn get_session(&self, id: &str) -> AgentsResult<AgentSessionRecord> {
        let state = self.state.lock().expect("memory sessions mutex");
        state
            .sessions
            .iter()
            .find(|session| session.id == id)
            .map(|session| Self::session_with_activity(&state, session))
            .ok_or_else(Self::not_found_session)
    }

    fn list_sessions(&self, project_id: Option<&str>) -> AgentsResult<Vec<AgentSessionRecord>> {
        let state = self.state.lock().expect("memory sessions mutex");
        Ok(state
            .sessions
            .iter()
            .rev()
            .filter(|session| project_id.is_none_or(|project| session.project_id == project))
            .map(|session| Self::session_with_activity(&state, session))
            .collect())
    }

    fn list_task_sessions(
        &self,
        project_id: &str,
        task_id: &str,
    ) -> AgentsResult<Vec<AgentSessionRecord>> {
        let state = self.state.lock().expect("memory sessions mutex");
        Ok(state
            .sessions
            .iter()
            .rev()
            .filter(|session| {
                session.project_id == project_id && session.task_id.as_deref() == Some(task_id)
            })
            .map(|session| Self::session_with_activity(&state, session))
            .collect())
    }

    fn update_session(&self, id: &str, patch: &SessionPatch) -> AgentsResult<AgentSessionRecord> {
        let mut state = self.state.lock().expect("memory sessions mutex");
        let Some(index) = state.sessions.iter().position(|session| session.id == id) else {
            return Err(Self::not_found_session());
        };
        if !patch.is_empty() {
            let session = &mut state.sessions[index];
            if let Some(title) = &patch.title {
                session.title = title.clone();
            }
            if let Some(status) = &patch.status {
                session.status = status.clone();
            }
            if let Some(reason) = &patch.reason {
                session.reason = reason.clone();
            }
            if let Some(agent_id) = &patch.agent_id {
                session.agent_id = agent_id.clone();
            }
            if let Some(model) = &patch.model {
                session.model = model.clone();
            }
            if let Some(acp_session_id) = &patch.acp_session_id {
                session.acp_session_id = if acp_session_id.is_empty() {
                    None
                } else {
                    Some(acp_session_id.clone())
                };
            }
            if let Some(policy) = &patch.policy {
                session.policy = policy.clone();
            }
            if let Some(metadata) = &patch.metadata {
                session.metadata = metadata.clone();
            }
            session.updated_at = UPDATED_TIMESTAMP.to_string();
        }
        Ok(Self::session_with_activity(&state, &state.sessions[index]))
    }

    fn delete_session(&self, id: &str, cleaner: &dyn ReviewSessionCleaner) -> AgentsResult<()> {
        cleaner.clear_session_reference(id)?;
        let mut state = self.state.lock().expect("memory sessions mutex");
        state.sessions.retain(|session| session.id != id);
        state.events.retain(|event| event.session_id != id);
        state.queue.retain(|prompt| prompt.session_id != id);
        Ok(())
    }

    fn add_event(
        &self,
        session_id: &str,
        event_type: &str,
        payload: Value,
    ) -> AgentsResult<SessionEventRecord> {
        let mut state = self.state.lock().expect("memory sessions mutex");
        if !state
            .sessions
            .iter()
            .any(|session| session.id == session_id)
        {
            return Err(AgentsError::internal(
                "FOREIGN KEY constraint failed: session not found",
            ));
        }
        let seq = state
            .events
            .iter()
            .filter(|event| event.session_id == session_id)
            .map(|event| event.seq)
            .max()
            .unwrap_or(0)
            + 1;
        let event = SessionEventRecord {
            session_id: session_id.to_string(),
            seq,
            event_type: event_type.to_string(),
            payload,
            created_at: EVENT_TIMESTAMP.to_string(),
        };
        state.events.push(event.clone());
        Ok(event)
    }

    fn history(&self, session_id: &str) -> AgentsResult<Vec<SessionEventRecord>> {
        let state = self.state.lock().expect("memory sessions mutex");
        if !state
            .sessions
            .iter()
            .any(|session| session.id == session_id)
        {
            return Err(Self::not_found_session());
        }
        Ok(state
            .events
            .iter()
            .filter(|event| event.session_id == session_id)
            .cloned()
            .collect())
    }

    fn tool_call_payload(
        &self,
        session_id: &str,
        tool_call_id: &str,
    ) -> AgentsResult<Option<Value>> {
        let state = self.state.lock().expect("memory sessions mutex");
        Ok(state
            .events
            .iter()
            .rev()
            .find(|event| {
                event.session_id == session_id
                    && event.event_type == "tool_call"
                    && event.payload.get("toolCallId").and_then(Value::as_str) == Some(tool_call_id)
            })
            .map(|event| event.payload.clone()))
    }

    fn queued_prompts(&self, session_id: &str) -> AgentsResult<Vec<QueuedPromptRecord>> {
        let state = self.state.lock().expect("memory sessions mutex");
        Ok(state
            .queue
            .iter()
            .filter(|prompt| prompt.session_id == session_id)
            .cloned()
            .collect())
    }

    fn enqueue_prompt(&self, session_id: &str, content: &str) -> AgentsResult<QueuedPromptRecord> {
        let mut state = self.state.lock().expect("memory sessions mutex");
        let prompt = QueuedPromptRecord {
            id: Uuid::new_v4().to_string(),
            session_id: session_id.to_string(),
            content: content.to_string(),
        };
        state.queue.push(prompt.clone());
        Ok(prompt)
    }

    fn edit_queued_prompt(
        &self,
        session_id: &str,
        prompt_id: &str,
        content: Option<&str>,
    ) -> AgentsResult<()> {
        let mut state = self.state.lock().expect("memory sessions mutex");
        if let Some(content) = content {
            if let Some(prompt) = state
                .queue
                .iter_mut()
                .find(|prompt| prompt.id == prompt_id && prompt.session_id == session_id)
            {
                prompt.content = content.to_string();
            }
        } else {
            state
                .queue
                .retain(|prompt| !(prompt.id == prompt_id && prompt.session_id == session_id));
        }
        Ok(())
    }

    fn read_agent_options(&self, agent_id: &str) -> AgentsResult<Option<String>> {
        let state = self.state.lock().expect("memory sessions mutex");
        Ok(state
            .options
            .get(agent_id)
            .map(|(options, _)| options.clone()))
    }

    fn write_agent_options(
        &self,
        agent_id: &str,
        options: &str,
        updated_at: i64,
    ) -> AgentsResult<()> {
        let mut state = self.state.lock().expect("memory sessions mutex");
        state
            .options
            .insert(agent_id.to_string(), (options.to_string(), updated_at));
        Ok(())
    }

    fn clear_agent_options(&self, agent_id: &str) -> AgentsResult<()> {
        let mut state = self.state.lock().expect("memory sessions mutex");
        state.options.remove(agent_id);
        Ok(())
    }

    fn set_deleted_agent_name(&self, agent_id: &str, display_name: &str) -> AgentsResult<()> {
        let mut state = self.state.lock().expect("memory sessions mutex");
        for session in &mut state.sessions {
            if session.agent_id == agent_id {
                let mut metadata = match &session.metadata {
                    Value::Object(map) => map.clone(),
                    _ => Map::new(),
                };
                metadata.insert(
                    "deletedAgentName".to_string(),
                    Value::String(display_name.to_string()),
                );
                session.metadata = Value::Object(metadata);
            }
        }
        Ok(())
    }
}

/// In-memory `AgentConfigLookup` mock recording ACP arg updates.
#[derive(Default)]
pub struct MockAgentConfigLookup {
    configs: Mutex<BTreeMap<String, AgentRuntimeConfig>>,
    updated_acp_args: Mutex<Vec<(String, Vec<String>)>>,
}

impl MockAgentConfigLookup {
    /// Creates an empty lookup.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or replaces one agent configuration.
    pub fn insert(&self, config: AgentRuntimeConfig) {
        let mut configs = self.configs.lock().expect("agent config mutex");
        configs.insert(config.id.clone(), config);
    }

    /// Recorded `update_agent_acp_args` calls in order.
    pub fn updated_acp_args(&self) -> Vec<(String, Vec<String>)> {
        self.updated_acp_args
            .lock()
            .expect("updated acp args mutex")
            .clone()
    }
}

impl AgentConfigLookup for MockAgentConfigLookup {
    fn get_agent_config(&self, agent_id: &str) -> AgentsResult<Option<AgentRuntimeConfig>> {
        let configs = self.configs.lock().expect("agent config mutex");
        Ok(configs.get(agent_id).cloned())
    }

    fn update_agent_acp_args(&self, agent_id: &str, acp_args: Vec<String>) -> AgentsResult<()> {
        self.updated_acp_args
            .lock()
            .expect("updated acp args mutex")
            .push((agent_id.to_string(), acp_args.clone()));
        let mut configs = self.configs.lock().expect("agent config mutex");
        if let Some(config) = configs.get_mut(agent_id) {
            config.acp_args = acp_args;
        }
        Ok(())
    }
}

/// In-memory `ProxyConfigLookup` mock.
#[derive(Default)]
pub struct MockProxyConfigLookup {
    result: Mutex<Option<Result<UpstreamProxyConfig, String>>>,
}

impl MockProxyConfigLookup {
    /// Creates a lookup that reports the proxy as not configured.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a lookup returning the given connection.
    pub fn with_connection(connection: UpstreamProxyConfig) -> Self {
        let lookup = Self::new();
        lookup.set_connection(Some(connection));
        lookup
    }

    /// Sets or clears the configured connection.
    pub fn set_connection(&self, connection: Option<UpstreamProxyConfig>) {
        let mut result = self.result.lock().expect("proxy config mutex");
        *result = connection.map(Ok);
    }

    /// Configures the lookup to fail like an unavailable vault/secret.
    pub fn set_unavailable(&self, message: &str) {
        let mut result = self.result.lock().expect("proxy config mutex");
        *result = Some(Err(message.to_string()));
    }
}

impl ProxyConfigLookup for MockProxyConfigLookup {
    fn get_proxy_connection(&self) -> AgentsResult<UpstreamProxyConfig> {
        let result = self.result.lock().expect("proxy config mutex").clone();
        match result {
            Some(Ok(connection)) => Ok(connection),
            Some(Err(message)) => Err(AgentsError::proxy(message)),
            None => Err(AgentsError::proxy("Прокси не настроен")),
        }
    }
}

/// In-memory `ProcessTreeTerminator` mock recording killed PIDs.
#[derive(Default)]
pub struct MockProcessTreeTerminator {
    killed: Mutex<Vec<u32>>,
    failure: Mutex<Option<String>>,
}

impl MockProcessTreeTerminator {
    /// Creates a mock that succeeds for every PID.
    pub fn new() -> Self {
        Self::default()
    }

    /// PIDs passed to `kill_process_tree` in order.
    pub fn killed_pids(&self) -> Vec<u32> {
        self.killed.lock().expect("killed pids mutex").clone()
    }

    /// Makes the next calls fail with an internal error.
    pub fn fail_with(&self, message: &str) {
        *self.failure.lock().expect("terminator failure mutex") = Some(message.to_string());
    }
}

#[async_trait::async_trait]
impl ProcessTreeTerminator for MockProcessTreeTerminator {
    async fn kill_process_tree(&self, pid: u32) -> AgentsResult<()> {
        self.killed.lock().expect("killed pids mutex").push(pid);
        let failure = self
            .failure
            .lock()
            .expect("terminator failure mutex")
            .clone();
        if let Some(message) = failure {
            return Err(AgentsError::internal(message));
        }
        Ok(())
    }
}

/// In-memory `ReviewSessionCleaner` mock recording cleared session ids.
#[derive(Default)]
pub struct MockReviewSessionCleaner {
    cleared: Mutex<Vec<String>>,
    failure: Mutex<Option<String>>,
}

impl MockReviewSessionCleaner {
    /// Creates a cleaner that succeeds for every session.
    pub fn new() -> Self {
        Self::default()
    }

    /// Session identifiers passed to `clear_session_reference` in order.
    pub fn cleared_ids(&self) -> Vec<String> {
        self.cleared.lock().expect("cleared ids mutex").clone()
    }

    /// Makes the next calls fail with an internal error.
    pub fn fail_with(&self, message: &str) {
        *self.failure.lock().expect("cleaner failure mutex") = Some(message.to_string());
    }
}

impl ReviewSessionCleaner for MockReviewSessionCleaner {
    fn clear_session_reference(&self, session_id: &str) -> AgentsResult<()> {
        let failure = self.failure.lock().expect("cleaner failure mutex").clone();
        if let Some(message) = failure {
            return Err(AgentsError::internal(message));
        }
        self.cleared
            .lock()
            .expect("cleared ids mutex")
            .push(session_id.to_string());
        Ok(())
    }
}

/// In-memory `SessionHostCallbacks` mock recording every callback.
#[derive(Default)]
pub struct MockSessionHostCallbacks {
    /// Recorded `(session_id, event)` pairs.
    pub events: Mutex<Vec<(String, SessionEventRecord)>>,
    /// Recorded session updates.
    pub updates: Mutex<Vec<AgentSessionRecord>>,
    /// Recorded `(session_id, signal)` pairs.
    pub signals: Mutex<Vec<(String, TurnSignal)>>,
    /// Recorded permission requests.
    pub permission_requests: Mutex<Vec<(String, PermissionAuthRequest)>>,
    /// Recorded filesystem authorization requests.
    pub fs_requests: Mutex<Vec<(String, FsAuthRequest)>>,
    permission_response: Mutex<Option<PermissionAuthResponse>>,
    fs_decision: Mutex<Option<FsAuthDecision>>,
}

impl MockSessionHostCallbacks {
    /// Creates a callback mock with default cancelled/denied answers.
    pub fn new() -> Self {
        Self::default()
    }

    /// Overrides the permission response returned to the runtime.
    pub fn set_permission_response(&self, response: PermissionAuthResponse) {
        *self
            .permission_response
            .lock()
            .expect("permission response mutex") = Some(response);
    }

    /// Overrides the filesystem decision returned to the runtime.
    pub fn set_fs_decision(&self, decision: FsAuthDecision) {
        *self.fs_decision.lock().expect("fs decision mutex") = Some(decision);
    }
}

#[async_trait::async_trait]
impl SessionHostCallbacks for MockSessionHostCallbacks {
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

    async fn authorize_permission(
        &self,
        session_id: &str,
        request: PermissionAuthRequest,
    ) -> AgentsResult<PermissionAuthResponse> {
        self.permission_requests
            .lock()
            .expect("permission requests mutex")
            .push((session_id.to_string(), request));
        let response = self
            .permission_response
            .lock()
            .expect("permission response mutex")
            .clone()
            .unwrap_or_else(|| PermissionAuthResponse {
                outcome: json!({"outcome": "cancelled"}),
                _meta: None,
            });
        Ok(response)
    }

    async fn authorize_fs(
        &self,
        session_id: &str,
        request: FsAuthRequest,
    ) -> AgentsResult<FsAuthDecision> {
        self.fs_requests
            .lock()
            .expect("fs requests mutex")
            .push((session_id.to_string(), request));
        let decision = self
            .fs_decision
            .lock()
            .expect("fs decision mutex")
            .clone()
            .unwrap_or(FsAuthDecision::Deny {
                reason: Some("denied".to_string()),
            });
        Ok(decision)
    }
}
