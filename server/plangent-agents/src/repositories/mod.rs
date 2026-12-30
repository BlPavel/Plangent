//! Storage and boundary contracts of the agents domain.
//!
//! `AgentSessionsRepository` owns the `agent_sessions`,
//! `agent_session_events`, `agent_prompt_queue` and `agent_acp_options`
//! tables; the SQLite implementation lives in [`sqlite`]. Agent configuration
//! and proxy settings are read directly through `plangent-settings`, and
//! process-tree termination uses `plangent-terminals` directly. The remaining
//! traits are compact Rust ↔ Node boundaries implemented at the composition
//! level (`plangent-node`): review clears its session references, and the thin
//! Node host receives events, signals and authorization requests.

pub mod sqlite;

use std::collections::BTreeMap;

use serde_json::Value;

use crate::models::{
    AgentSessionRecord, AgentsResult, CreateSessionInput, FollowUpDirective, FollowUpQuery,
    FsAuthDecision, FsAuthRequest, PermissionAuthRequest, PermissionAuthResponse,
    QueuedPromptRecord, SessionEventRecord, SessionPatch, TurnLaunchContext, TurnSignal,
};

/// Storage of agent sessions, events, prompt queues and cached ACP options.
pub trait AgentSessionsRepository: Send + Sync {
    /// Restores unfinished session statuses after an application restart.
    ///
    /// Must not create or migrate schema: production DDL is owned by the Node
    /// migrations; standalone tests call `sqlite::init_sqlite_schema` first.
    fn init_sessions(&self) -> AgentsResult<()>;

    /// Inserts a new session in `starting` status and returns the stored row.
    fn create_session(&self, input: &CreateSessionInput) -> AgentsResult<AgentSessionRecord>;

    /// Reads one session; missing sessions are `NotFound`.
    fn get_session(&self, id: &str) -> AgentsResult<AgentSessionRecord>;

    /// Lists sessions, newest first, optionally scoped to one project.
    fn list_sessions(&self, project_id: Option<&str>) -> AgentsResult<Vec<AgentSessionRecord>>;

    /// Lists sessions of one application role, newest first.
    fn list_sessions_by_role(&self, role: &str) -> AgentsResult<Vec<AgentSessionRecord>>;

    /// Lists sessions of one task in a project, newest first.
    fn list_task_sessions(
        &self,
        project_id: &str,
        task_id: &str,
    ) -> AgentsResult<Vec<AgentSessionRecord>>;

    /// Updates mutable fields and returns the refreshed session.
    fn update_session(&self, id: &str, patch: &SessionPatch) -> AgentsResult<AgentSessionRecord>;

    /// Deletes a session and asks the review domain to clear its reference.
    ///
    /// The cleaner is invoked outside any database transaction of this
    /// repository because the composition bridge uses the same shared
    /// connection.
    fn delete_session(&self, id: &str, cleaner: &dyn ReviewSessionCleaner) -> AgentsResult<()>;

    /// Atomically appends an event with the next sequence number.
    fn add_event(
        &self,
        session_id: &str,
        event_type: &str,
        payload: Value,
    ) -> AgentsResult<SessionEventRecord>;

    /// Returns all events of a session ordered by sequence number.
    fn history(&self, session_id: &str) -> AgentsResult<Vec<SessionEventRecord>>;

    /// Returns the payload of the latest `tool_call` event with this id.
    fn tool_call_payload(
        &self,
        session_id: &str,
        tool_call_id: &str,
    ) -> AgentsResult<Option<Value>>;

    /// Lists queued prompts in enqueue order.
    fn queued_prompts(&self, session_id: &str) -> AgentsResult<Vec<QueuedPromptRecord>>;

    /// Appends a prompt to the queue.
    fn enqueue_prompt(&self, session_id: &str, content: &str) -> AgentsResult<QueuedPromptRecord>;

    /// Edits a queued prompt, or removes it when `content` is `None`.
    fn edit_queued_prompt(
        &self,
        session_id: &str,
        prompt_id: &str,
        content: Option<&str>,
    ) -> AgentsResult<()>;

    /// Reads the cached ACP options JSON for an agent.
    fn read_agent_options(&self, agent_id: &str) -> AgentsResult<Option<String>>;

    /// Writes or replaces the cached ACP options JSON.
    fn write_agent_options(
        &self,
        agent_id: &str,
        options: &str,
        updated_at: i64,
    ) -> AgentsResult<()>;

    /// Clears cached ACP options of one agent.
    fn clear_agent_options(&self, agent_id: &str) -> AgentsResult<()>;

    /// Records `deletedAgentName` in the metadata of every session of the agent.
    fn set_deleted_agent_name(&self, agent_id: &str, display_name: &str) -> AgentsResult<()>;
}

/// Temporary bridge that clears `code_review_round.session_id` on review tables
/// while the review domain remains in Node.js.
pub trait ReviewSessionCleaner: Send + Sync {
    /// Clears references to the deleted session.
    fn clear_session_reference(&self, session_id: &str) -> AgentsResult<()>;
}

/// Callbacks from the Rust runtime into the thin Node orchestrator.
#[async_trait::async_trait]
pub trait SessionHostCallbacks: Send + Sync {
    /// Delivers a persisted session event to WebSocket / internal subscribers.
    fn on_session_event(&self, session_id: &str, event: &SessionEventRecord);

    /// Reports a session state change (status, reason, metadata).
    fn on_session_updated(&self, session: &AgentSessionRecord);

    /// Emits a turn lifecycle signal (`turn_end`, `error-state`).
    fn on_turn_signal(&self, session_id: &str, signal: TurnSignal);

    /// Waits for the host to initialize its state before sending the prompt.
    async fn on_turn_start(&self, session_id: &str, signal: TurnSignal) -> AgentsResult<()> {
        self.on_turn_signal(session_id, signal);
        Ok(())
    }

    /// Delivers one live text chunk before the message is flushed to storage.
    fn on_stream_delta(&self, _session_id: &str, _kind: &str, _text: &str) {}

    /// Reports that the runtime changed a session's prompt queue.
    fn on_queue_changed(&self, _session_id: &str) {}

    /// Prepares a fresh launch context for a queued prompt dequeued by the
    /// runtime. `Ok(None)` keeps the runtime's previous context (used by
    /// standalone tests without a Node host).
    async fn prepare_queued_prompt(
        &self,
        _session_id: &str,
        _content: &str,
    ) -> AgentsResult<Option<TurnLaunchContext>> {
        Ok(None)
    }

    /// Requests permission authorization for an ACP `session/request_permission`.
    async fn authorize_permission(
        &self,
        session_id: &str,
        request: PermissionAuthRequest,
    ) -> AgentsResult<PermissionAuthResponse>;

    /// Requests authorization for an ACP filesystem operation on an already
    /// resolved physical path.
    async fn authorize_fs(
        &self,
        session_id: &str,
        request: FsAuthRequest,
    ) -> AgentsResult<FsAuthDecision>;

    /// Decides whether a prompt attempt needs one internal follow-up prompt
    /// or a silent-failure notice. Defaults to finishing the turn directly.
    async fn follow_up(
        &self,
        _session_id: &str,
        _query: FollowUpQuery,
    ) -> AgentsResult<FollowUpDirective> {
        Ok(FollowUpDirective::None)
    }
}

/// Convenience map type used by environment layers in tests and callers.
pub type EnvMap = BTreeMap<String, String>;
