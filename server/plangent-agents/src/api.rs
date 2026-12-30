//! Public facade of the agents domain.
//!
//! [`Agents`] assembles session storage and runtime, ACP transport/probe,
//! one-shot launches, the proxy gateway, CLI management and subscription
//! limits over caller-provided cross-domain ports. It contains no SQL and no
//! application-role orchestration: the thin Node host supplies launch contexts
//! and receives events, signals and authorization callbacks.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_settings::Settings;
use serde_json::Value;

use crate::models::{
    AcpOptionsRecord, AgentCliStatus, AgentLimits, AgentProxyCheck, AgentSessionRecord,
    AgentUpdateResult, AgentsResult, CreateSessionInput, LiveSessionInfo, OneShotRequest,
    QueuedPromptRecord, SessionEventRecord, SessionPatch, TurnLaunchContext, TurnOutcome,
    UpstreamProxyConfig,
};
use crate::repositories::sqlite::SqliteAgentSessionsRepository;
use crate::repositories::{AgentSessionsRepository, ReviewSessionCleaner, SessionHostCallbacks};
pub use crate::sessions::guard::AgentMutationGuard;
use crate::sessions::runtime::SessionsRuntime;

/// Cross-domain dependencies and environment for [`Agents`].
pub struct AgentsConfig {
    /// Session, event, queue and cached-options storage.
    pub repository: Arc<dyn AgentSessionsRepository>,
    /// Settings facade supplying agent configuration and proxy secrets.
    pub settings: Arc<Settings>,
    /// Review session reference cleaner (temporary bridge).
    pub review_cleaner: Arc<dyn ReviewSessionCleaner>,
    /// Optional thin Node host callbacks; can be configured later.
    pub callbacks: Option<Arc<dyn SessionHostCallbacks>>,
    /// Host environment used as the first layer of agent environments.
    pub base_env: BTreeMap<String, String>,
    /// Managed data directory (`agent-cli/`, `adapters/`, `antigravity/`).
    pub data_dir: PathBuf,
}

/// Alias used by callers that think in terms of dependencies.
pub type AgentsDependencies = AgentsConfig;

/// Fully assembled agents domain.
pub struct Agents {
    runtime: SessionsRuntime,
}

impl Agents {
    /// Builds the facade over explicit cross-domain ports.
    pub fn new(config: AgentsConfig) -> Self {
        Self {
            runtime: SessionsRuntime::new(
                config.repository,
                config.settings,
                config.review_cleaner,
                config.callbacks,
                config.base_env,
                config.data_dir,
            ),
        }
    }

    /// Convenience factory using the standard SQLite session repository.
    #[allow(clippy::too_many_arguments)]
    pub fn with_sqlite(
        db: SqliteDatabase,
        settings: Arc<Settings>,
        review_cleaner: Arc<dyn ReviewSessionCleaner>,
        callbacks: Option<Arc<dyn SessionHostCallbacks>>,
        base_env: BTreeMap<String, String>,
        data_dir: PathBuf,
    ) -> Self {
        Self::new(AgentsConfig {
            repository: Arc::new(SqliteAgentSessionsRepository::new(db)),
            settings,
            review_cleaner,
            callbacks,
            base_env,
            data_dir,
        })
    }

    /// Installs or replaces the Node host callbacks.
    pub fn configure_host_callbacks(&self, callbacks: Arc<dyn SessionHostCallbacks>) {
        self.runtime.set_callbacks(callbacks);
    }

    /// Alias for [`Self::configure_host_callbacks`].
    pub fn set_host_callbacks(&self, callbacks: Arc<dyn SessionHostCallbacks>) {
        self.configure_host_callbacks(callbacks);
    }

    // Initialization and shutdown

    /// Restores unfinished session statuses after an application restart.
    pub fn init_sessions(&self) -> AgentsResult<()> {
        self.runtime.init_sessions()
    }

    /// Closes every live session, stops adapter processes and the gateway.
    pub async fn shutdown(&self) -> AgentsResult<()> {
        self.runtime.shutdown().await
    }

    // Session storage and prompt queue

    /// Creates a session row after checking that its agent still exists.
    pub fn create_session(&self, input: CreateSessionInput) -> AgentsResult<AgentSessionRecord> {
        let session = self.runtime.create_session(input)?;
        self.runtime.notify_session_updated(&session);
        Ok(session)
    }

    /// Reads one session.
    pub fn get_session(&self, id: &str) -> AgentsResult<AgentSessionRecord> {
        self.runtime.get_session(id)
    }

    /// Lists sessions, newest first, optionally scoped to one project.
    pub fn list_sessions(&self, project_id: Option<&str>) -> AgentsResult<Vec<AgentSessionRecord>> {
        self.runtime.list_sessions(project_id)
    }

    /// Lists sessions of one application role, newest first.
    pub fn list_sessions_by_role(&self, role: &str) -> AgentsResult<Vec<AgentSessionRecord>> {
        self.runtime.list_sessions_by_role(role)
    }

    /// Whether the agent's adapter supports verified tool interception.
    pub fn has_verified_tool_interception(&self, agent_id: &str) -> AgentsResult<bool> {
        self.runtime.has_verified_tool_interception(agent_id)
    }

    /// Lists sessions of one task in a project.
    pub fn list_task_sessions(
        &self,
        project_id: &str,
        task_id: &str,
    ) -> AgentsResult<Vec<AgentSessionRecord>> {
        self.runtime.list_task_sessions(project_id, task_id)
    }

    /// Updates mutable fields; `notify` emits an `on_session_updated` callback.
    pub fn update_session(
        &self,
        id: &str,
        patch: SessionPatch,
        notify: bool,
    ) -> AgentsResult<AgentSessionRecord> {
        self.runtime.update_session(id, patch, notify)
    }

    /// Closes the live adapter session and deletes the session row.
    pub async fn delete_session(&self, id: &str) -> AgentsResult<()> {
        self.runtime.delete_session(id).await
    }

    /// Appends an event with the next sequence number and notifies the host.
    pub fn add_event(
        &self,
        session_id: &str,
        event_type: &str,
        payload: Value,
    ) -> AgentsResult<SessionEventRecord> {
        self.runtime.add_event(session_id, event_type, payload)
    }

    /// Returns all events of a session ordered by sequence number.
    pub fn history(&self, session_id: &str) -> AgentsResult<Vec<SessionEventRecord>> {
        self.runtime.history(session_id)
    }

    /// Returns the latest saved `tool_call` payload with this id.
    pub fn tool_call_payload(
        &self,
        session_id: &str,
        tool_call_id: &str,
    ) -> AgentsResult<Option<Value>> {
        self.runtime.tool_call_payload(session_id, tool_call_id)
    }

    /// Lists queued prompts in enqueue order.
    pub fn queued_prompts(&self, session_id: &str) -> AgentsResult<Vec<QueuedPromptRecord>> {
        self.runtime.queued_prompts(session_id)
    }

    /// Appends a prompt to the queue.
    pub fn enqueue_prompt(
        &self,
        session_id: &str,
        content: &str,
    ) -> AgentsResult<QueuedPromptRecord> {
        self.runtime.enqueue_prompt(session_id, content)
    }

    /// Edits a queued prompt, or removes it when `content` is `None`.
    pub fn edit_queued_prompt(
        &self,
        session_id: &str,
        prompt_id: &str,
        content: Option<&str>,
    ) -> AgentsResult<()> {
        self.runtime
            .edit_queued_prompt(session_id, prompt_id, content)
    }

    // Session runtime, ACP and one-shot

    /// Ensures the session has a live adapter process without sending a prompt.
    pub async fn start_session(
        &self,
        session_id: &str,
        context: TurnLaunchContext,
    ) -> AgentsResult<LiveSessionInfo> {
        self.runtime.ensure_session(session_id, context).await
    }

    /// Whether the session currently has a live adapter process.
    pub fn session_live(&self, session_id: &str) -> bool {
        self.runtime.session_live(session_id)
    }

    /// Runs a prompt turn on the session, serializing concurrent prompts
    /// through `agent_prompt_queue`.
    pub async fn run_turn(
        &self,
        session_id: &str,
        context: TurnLaunchContext,
    ) -> AgentsResult<TurnOutcome> {
        self.runtime.run_turn(session_id, context).await
    }

    /// Cancels the active turn and interrupts pending authorization requests.
    pub async fn cancel_session(&self, session_id: &str) -> AgentsResult<()> {
        self.runtime.cancel_session(session_id).await
    }

    /// Closes the live adapter session (process remains pooled if shared).
    pub async fn close_session(&self, session_id: &str) -> AgentsResult<()> {
        self.runtime.close_session(session_id).await
    }

    /// Sets the session model.
    pub async fn set_model(&self, session_id: &str, model: &str) -> AgentsResult<()> {
        self.runtime.set_model(session_id, model).await
    }

    /// Sets the session mode; bypass modes are rejected.
    pub async fn set_mode(&self, session_id: &str, mode: &str) -> AgentsResult<()> {
        self.runtime.set_mode(session_id, mode).await
    }

    /// Sets one ACP config option.
    pub async fn set_config(&self, session_id: &str, key: &str, value: &str) -> AgentsResult<()> {
        self.runtime.set_config(session_id, key, value).await
    }

    /// Hands the session to another agent, preserving history for context.
    pub async fn switch_agent(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> AgentsResult<AgentSessionRecord> {
        self.runtime.switch_agent(session_id, agent_id).await
    }

    /// Whether a prompt turn or session start/load is running for the session.
    pub fn session_turn_active(&self, session_id: &str) -> bool {
        self.runtime.session_turn_active(session_id)
    }

    /// Accumulated unflushed streaming text of a live session.
    pub fn session_streaming(&self, session_id: &str) -> Option<crate::models::StreamingSnapshot> {
        self.runtime.session_streaming(session_id)
    }

    /// Maps an adapter ACP session id back to a Plangent session id.
    pub fn resolve_session_by_acp_id(&self, acp_session_id: &str) -> Option<String> {
        self.runtime.resolve_session_by_acp_id(acp_session_id)
    }

    /// Reads cached ACP options only when the configured launch still matches.
    pub fn cached_agent_options(&self, agent_id: &str) -> AgentsResult<Option<AcpOptionsRecord>> {
        self.runtime.cached_agent_options(agent_id)
    }

    /// Probes fresh ACP options and updates the cache.
    pub async fn probe_agent_options(
        &self,
        agent_id: &str,
        refresh: bool,
        client_version: &str,
    ) -> AgentsResult<AcpOptionsRecord> {
        self.runtime
            .probe_agent_options(agent_id, refresh, client_version)
            .await
    }

    /// Runs one bounded isolated ACP prompt and returns the assistant text.
    pub async fn run_one_shot(&self, request: OneShotRequest) -> AgentsResult<String> {
        self.runtime.run_one_shot(request).await
    }

    /// Classifies a native harness tool call for the shared policy.
    pub fn describe_native_tool(&self, harness: &str, tool_name: &str, input: &Value) -> Value {
        self.runtime.describe_native_tool(harness, tool_name, input)
    }

    // Agent Proxy gateway

    /// Replaces the upstream proxy configuration and drops active tunnels.
    pub fn reconfigure_proxy(&self, connection: Option<UpstreamProxyConfig>) {
        self.runtime.reconfigure_proxy(connection);
    }

    /// Returns the stable loopback gateway URL.
    pub async fn local_proxy_url(&self) -> AgentsResult<String> {
        self.runtime.local_proxy_url().await
    }

    /// Checks connectivity to the diagnostic targets through the proxy.
    pub async fn check_agent_proxy(&self) -> AgentsResult<AgentProxyCheck> {
        self.runtime.check_agent_proxy().await
    }

    /// Resolves the complete effective environment for one agent.
    pub async fn resolved_agent_env(
        &self,
        agent_id: &str,
        extra_env: &BTreeMap<String, String>,
    ) -> AgentsResult<BTreeMap<String, String>> {
        self.runtime.resolved_agent_env(agent_id, extra_env).await
    }

    // CLI / pinned adapters / subscription limits

    /// Current availability and install state of an agent CLI.
    pub async fn cli_status(&self, agent_id: &str) -> AgentsResult<AgentCliStatus> {
        self.runtime.cli_status(agent_id).await
    }

    /// Installs the agent's managed npm CLI.
    pub async fn install_agent_cli(&self, agent_id: &str) -> AgentsResult<()> {
        self.runtime.install_agent_cli(agent_id).await
    }

    /// Updates the agent CLI and pinned ACP adapter.
    pub async fn update_agent_cli(&self, agent_id: &str) -> AgentsResult<AgentUpdateResult> {
        self.runtime.update_agent_cli(agent_id).await
    }

    /// Reads subscription limits of an agent.
    pub async fn agent_limits(
        &self,
        agent_id: &str,
        force: bool,
        client_version: &str,
    ) -> AgentsResult<AgentLimits> {
        self.runtime
            .agent_limits(agent_id, force, client_version)
            .await
    }

    // Public coordination hooks for `AgentWorkflows`

    /// Replaces the upstream proxy configuration and drops active tunnels.
    pub fn on_proxy_config_changed(
        &self,
        connection: Option<UpstreamProxyConfig>,
    ) -> AgentsResult<()> {
        self.runtime.reconfigure_proxy(connection);
        Ok(())
    }

    /// Acquires the exclusive mutation lock after refusing active work with
    /// HTTP 409 and closing idle sessions of the agent.
    pub async fn prepare_agent_mutation(&self, agent_id: &str) -> AgentsResult<AgentMutationGuard> {
        self.runtime.acquire_agent_mutation_guard(agent_id).await
    }

    /// Records the deleted agent name, clears option cache and CLI state.
    pub fn on_agent_deleted(&self, agent_id: &str, display_name: &str) -> AgentsResult<()> {
        self.runtime.handle_agent_deleted(agent_id, display_name)
    }

    /// Resets caches affected by changed agent connection/install fields.
    pub fn on_agent_updated(
        &self,
        agent_id: &str,
        connection_changed: bool,
        install_changed: bool,
    ) -> AgentsResult<()> {
        self.runtime
            .handle_agent_updated(agent_id, connection_changed, install_changed)
    }

    /// Acquires the exclusive mutation lock after refusing active work with
    /// HTTP 409 and closing idle sessions of the agent.
    pub async fn acquire_agent_mutation_guard(
        &self,
        agent_id: &str,
    ) -> AgentsResult<AgentMutationGuard> {
        self.runtime.acquire_agent_mutation_guard(agent_id).await
    }

    /// Records the deleted agent name, clears option cache and CLI state.
    pub fn handle_agent_deleted(&self, agent_id: &str, display_name: &str) -> AgentsResult<()> {
        self.runtime.handle_agent_deleted(agent_id, display_name)
    }

    /// Resets caches affected by changed agent connection/install fields.
    pub fn handle_agent_updated(
        &self,
        agent_id: &str,
        connection_changed: bool,
        install_changed: bool,
    ) -> AgentsResult<()> {
        self.runtime
            .handle_agent_updated(agent_id, connection_changed, install_changed)
    }

    /// Runs one idle sweep explicitly (primarily for tests/manual pumps).
    pub async fn stop_idle_sessions(&self, now_ms: Option<i64>) {
        self.runtime.stop_idle_sessions(now_ms).await;
    }
}

pub use crate::sessions::guard::AgentMutationGuard as MutationGuard;
