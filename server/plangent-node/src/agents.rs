//! JavaScript exports of the agents module.
//!
//! `NativeAgents` is a stateless handle to the agents facade of the shared
//! [`crate::runtime::NativeRuntime`]. Synchronous session and queue calls
//! decode JSON arguments, delegate to `plangent-agents` and return the public
//! contract JSON in a [`NativeCallResult`]; asynchronous turn, ACP, proxy, CLI
//! and limits operations return promises and run on the shared Tokio runtime.
//!
//! `configureHostCallbacks` installs the Node host callbacks through weak
//! `ThreadsafeFunction`s: event notifications are queued without blocking and
//! authorization requests await the promise returned by the JavaScript host.
//! The callbacks never keep an idle Node.js event loop alive.

use std::collections::BTreeMap;
use std::sync::Arc;

use napi::bindgen_prelude::{Function, Promise, Unknown};
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi::Status;
use plangent_agents::models::{
    AgentSessionRecord, AgentsError, AgentsResult, CreateSessionInput, FollowUpDirective,
    FollowUpQuery, FsAuthDecision, FsAuthRequest, OneShotRequest, PermissionAuthRequest,
    PermissionAuthResponse, SessionEventRecord, SessionPatch, TurnLaunchContext, TurnSignal,
};
use plangent_agents::repositories::SessionHostCallbacks;
use plangent_agents::Agents;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::bridge::NativeCallResult;
use crate::runtime::current_runtime;

/// Weak callback receiving one JSON payload argument.
type EventCallback = ThreadsafeFunction<String, Unknown<'static>, String, Status, false, true>;
type TurnSignalCallback = ThreadsafeFunction<String, bool, String, Status, false, true>;

/// Weak callback receiving one JSON payload argument and returning a promise
/// of a JSON response string.
type AsyncCallback = ThreadsafeFunction<String, Promise<String>, String, Status, false, true>;

/// Host callbacks passed from Node.js to [`AgentsModule::configure_host_callbacks`].
///
/// Each callback receives one JSON string argument:
/// - `on_session_event`: `{ "sessionId": string, "event": SessionEventRecord }`;
/// - `on_session_updated`: `{ "session": AgentSessionRecord }`;
/// - `on_turn_signal`: `{ "sessionId": string, "signal": TurnSignal }`;
/// - `on_stream_delta`: `{ "sessionId": string, "kind": string, "text": string }`;
/// - `on_queue_changed`: `{ "sessionId": string }`;
/// - `authorize_permission`: `{ "sessionId": string, "request": PermissionAuthRequest }`,
///   returning a promise of `PermissionAuthResponse` JSON;
/// - `authorize_fs`: `{ "sessionId": string, "request": FsAuthRequest }`,
///   returning a promise of `FsAuthDecision` JSON;
/// - `follow_up`: `{ "sessionId": string, "request": FollowUpQuery }`, returning
///   a promise of `FollowUpDirective` JSON;
/// - `prepare_queued_prompt`: `{ "sessionId": string, "content": string }`,
///   returning a promise of `TurnLaunchContext` JSON (or `null` to reuse the
///   previous context).
#[napi(object)]
pub struct NativeAgentHostCallbacks {
    pub on_session_event: Function<'static, String, Unknown<'static>>,
    pub on_session_updated: Function<'static, String, Unknown<'static>>,
    pub on_turn_signal: Function<'static, String, bool>,
    pub on_stream_delta: Function<'static, String, Unknown<'static>>,
    pub on_queue_changed: Function<'static, String, Unknown<'static>>,
    pub authorize_permission: Function<'static, String, Promise<String>>,
    pub authorize_fs: Function<'static, String, Promise<String>>,
    pub follow_up: Function<'static, String, Promise<String>>,
    pub prepare_queued_prompt: Function<'static, String, Promise<String>>,
}

struct JsSessionHostCallbacks {
    on_session_event: EventCallback,
    on_session_updated: EventCallback,
    on_turn_signal: TurnSignalCallback,
    on_stream_delta: EventCallback,
    on_queue_changed: EventCallback,
    authorize_permission: AsyncCallback,
    authorize_fs: AsyncCallback,
    follow_up: AsyncCallback,
    prepare_queued_prompt: AsyncCallback,
}

impl JsSessionHostCallbacks {
    fn new(callbacks: NativeAgentHostCallbacks) -> Result<Self, String> {
        let on_session_event = callbacks
            .on_session_event
            .build_threadsafe_function::<String>()
            .weak::<true>()
            .build_callback(|context| Ok(context.value))
            .map_err(|error| error.to_string())?;
        let on_session_updated = callbacks
            .on_session_updated
            .build_threadsafe_function::<String>()
            .weak::<true>()
            .build_callback(|context| Ok(context.value))
            .map_err(|error| error.to_string())?;
        let on_turn_signal = callbacks
            .on_turn_signal
            .build_threadsafe_function::<String>()
            .weak::<true>()
            .build_callback(|context| Ok(context.value))
            .map_err(|error| error.to_string())?;
        let authorize_permission = callbacks
            .authorize_permission
            .build_threadsafe_function::<String>()
            .weak::<true>()
            .build_callback(|context| Ok(context.value))
            .map_err(|error| error.to_string())?;
        let authorize_fs = callbacks
            .authorize_fs
            .build_threadsafe_function::<String>()
            .weak::<true>()
            .build_callback(|context| Ok(context.value))
            .map_err(|error| error.to_string())?;
        let follow_up = callbacks
            .follow_up
            .build_threadsafe_function::<String>()
            .weak::<true>()
            .build_callback(|context| Ok(context.value))
            .map_err(|error| error.to_string())?;
        let on_stream_delta = callbacks
            .on_stream_delta
            .build_threadsafe_function::<String>()
            .weak::<true>()
            .build_callback(|context| Ok(context.value))
            .map_err(|error| error.to_string())?;
        let on_queue_changed = callbacks
            .on_queue_changed
            .build_threadsafe_function::<String>()
            .weak::<true>()
            .build_callback(|context| Ok(context.value))
            .map_err(|error| error.to_string())?;
        let prepare_queued_prompt = callbacks
            .prepare_queued_prompt
            .build_threadsafe_function::<String>()
            .weak::<true>()
            .build_callback(|context| Ok(context.value))
            .map_err(|error| error.to_string())?;
        Ok(Self {
            on_session_event,
            on_session_updated,
            on_turn_signal,
            on_stream_delta,
            on_queue_changed,
            authorize_permission,
            authorize_fs,
            follow_up,
            prepare_queued_prompt,
        })
    }
}

fn json_payload<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())
}

async fn call_async_callback(callback: &AsyncCallback, payload: String) -> AgentsResult<String> {
    let promise = callback
        .call_async(payload)
        .await
        .map_err(|error| AgentsError::internal(error.to_string()))?;
    promise
        .await
        .map_err(|error| AgentsError::internal(error.to_string()))
}

#[async_trait::async_trait]
impl SessionHostCallbacks for JsSessionHostCallbacks {
    fn on_session_event(&self, session_id: &str, event: &SessionEventRecord) {
        let payload = json_payload(&serde_json::json!({
            "sessionId": session_id,
            "event": event,
        }));
        let _ = self
            .on_session_event
            .call(payload, ThreadsafeFunctionCallMode::NonBlocking);
    }

    fn on_session_updated(&self, session: &AgentSessionRecord) {
        let payload = json_payload(&serde_json::json!({ "session": session }));
        let _ = self
            .on_session_updated
            .call(payload, ThreadsafeFunctionCallMode::NonBlocking);
    }

    fn on_turn_signal(&self, session_id: &str, signal: TurnSignal) {
        let payload = json_payload(&serde_json::json!({
            "sessionId": session_id,
            "signal": signal,
        }));
        let _ = self
            .on_turn_signal
            .call(payload, ThreadsafeFunctionCallMode::NonBlocking);
    }

    async fn on_turn_start(&self, session_id: &str, signal: TurnSignal) -> AgentsResult<()> {
        let payload = json_payload(&serde_json::json!({
            "sessionId": session_id,
            "signal": signal,
        }));
        self.on_turn_signal
            .call_async(payload)
            .await
            .map_err(|error| AgentsError::internal(error.to_string()))?;
        Ok(())
    }

    fn on_stream_delta(&self, session_id: &str, kind: &str, text: &str) {
        let payload = json_payload(&serde_json::json!({
            "sessionId": session_id,
            "kind": kind,
            "text": text,
        }));
        let _ = self
            .on_stream_delta
            .call(payload, ThreadsafeFunctionCallMode::NonBlocking);
    }

    fn on_queue_changed(&self, session_id: &str) {
        let payload = json_payload(&serde_json::json!({ "sessionId": session_id }));
        let _ = self
            .on_queue_changed
            .call(payload, ThreadsafeFunctionCallMode::NonBlocking);
    }

    async fn authorize_permission(
        &self,
        session_id: &str,
        request: PermissionAuthRequest,
    ) -> AgentsResult<PermissionAuthResponse> {
        let payload = serde_json::to_string(&serde_json::json!({
            "sessionId": session_id,
            "request": request,
        }))
        .map_err(|error| AgentsError::internal(error.to_string()))?;
        let response = call_async_callback(&self.authorize_permission, payload).await?;
        serde_json::from_str(&response).map_err(|error| {
            AgentsError::internal(format!(
                "Invalid permission authorization response: {error}"
            ))
        })
    }

    async fn authorize_fs(
        &self,
        session_id: &str,
        request: FsAuthRequest,
    ) -> AgentsResult<FsAuthDecision> {
        let payload = serde_json::to_string(&serde_json::json!({
            "sessionId": session_id,
            "request": request,
        }))
        .map_err(|error| AgentsError::internal(error.to_string()))?;
        let response = call_async_callback(&self.authorize_fs, payload).await?;
        serde_json::from_str(&response).map_err(|error| {
            AgentsError::internal(format!(
                "Invalid filesystem authorization response: {error}"
            ))
        })
    }

    async fn follow_up(
        &self,
        session_id: &str,
        query: FollowUpQuery,
    ) -> AgentsResult<FollowUpDirective> {
        let payload = serde_json::to_string(&serde_json::json!({
            "sessionId": session_id,
            "request": query,
        }))
        .map_err(|error| AgentsError::internal(error.to_string()))?;
        let response = call_async_callback(&self.follow_up, payload).await?;
        serde_json::from_str(&response)
            .map_err(|error| AgentsError::internal(format!("Invalid follow-up directive: {error}")))
    }

    async fn prepare_queued_prompt(
        &self,
        session_id: &str,
        content: &str,
    ) -> AgentsResult<Option<TurnLaunchContext>> {
        let payload = serde_json::to_string(&serde_json::json!({
            "sessionId": session_id,
            "content": content,
        }))
        .map_err(|error| AgentsError::internal(error.to_string()))?;
        let response = call_async_callback(&self.prepare_queued_prompt, payload).await?;
        let value: Value = serde_json::from_str(&response).map_err(|error| {
            AgentsError::internal(format!("Invalid queued prompt context: {error}"))
        })?;
        if value.is_null() {
            return Ok(None);
        }
        serde_json::from_value(value).map(Some).map_err(|error| {
            AgentsError::internal(format!("Invalid queued prompt context: {error}"))
        })
    }
}

fn decode<T: DeserializeOwned>(json: &str) -> AgentsResult<T> {
    serde_json::from_str(json).map_err(|error| AgentsError::validation(error.to_string()))
}

fn decode_payload(json: &str) -> AgentsResult<Value> {
    if json.trim().is_empty() {
        return Ok(Value::Null);
    }
    decode(json)
}

fn decode_env(json: &str) -> AgentsResult<BTreeMap<String, String>> {
    if json.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    decode(json)
}

fn agents_failure() -> NativeCallResult {
    NativeCallResult::failure("internal", "The agents runtime is not open", 500)
}

fn current_agents() -> Option<Arc<Agents>> {
    current_runtime().map(|runtime| runtime.agents())
}

fn call<T: Serialize>(work: impl FnOnce(&Agents) -> AgentsResult<T>) -> NativeCallResult {
    match current_agents() {
        Some(agents) => NativeCallResult::agents(work(agents.as_ref())),
        None => agents_failure(),
    }
}

/// The agents section of the addon.
#[napi(js_name = "NativeAgents")]
#[derive(Default)]
pub struct AgentsModule;

#[napi]
impl AgentsModule {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self
    }

    /// Restores interrupted session statuses after an application restart.
    #[napi]
    pub fn init_sessions(&self) -> NativeCallResult {
        call(|agents| agents.init_sessions().map(|()| Value::Null))
    }

    /// Installs the Node host callbacks receiving events, signals and
    /// authorization requests from the Rust runtime.
    #[napi]
    pub fn configure_host_callbacks(
        &self,
        callbacks: NativeAgentHostCallbacks,
    ) -> NativeCallResult {
        let bridge = match JsSessionHostCallbacks::new(callbacks) {
            Ok(bridge) => bridge,
            Err(message) => return NativeCallResult::failure("validation", message, 400),
        };
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        agents.configure_host_callbacks(Arc::new(bridge));
        NativeCallResult::value(Value::Null)
    }

    /// Closes live sessions, adapter processes and the proxy gateway.
    #[napi]
    pub async fn shutdown(&self) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(agents.shutdown().await.map(|()| Value::Null))
    }

    /// Starts or reuses the live adapter session without sending a prompt.
    #[napi]
    pub async fn start_session(
        &self,
        session_id: String,
        context_json: String,
    ) -> NativeCallResult {
        let context = match decode::<TurnLaunchContext>(&context_json) {
            Ok(context) => context,
            Err(error) => return NativeCallResult::agents_error(error),
        };
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(agents.start_session(&session_id, context).await)
    }

    /// Whether the session currently owns a live adapter process.
    #[napi]
    pub fn session_live(&self, session_id: String) -> bool {
        current_agents().is_some_and(|agents| agents.session_live(&session_id))
    }

    /// Whether the agent's adapter supports verified tool interception.
    #[napi]
    pub fn has_verified_tool_interception(&self, agent_id: String) -> NativeCallResult {
        call(move |agents| agents.has_verified_tool_interception(&agent_id))
    }

    /// Runs one idle sweep with an optional explicit clock value.
    #[napi]
    pub async fn stop_idle_sessions(&self, now_ms: Option<i64>) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        agents.stop_idle_sessions(now_ms).await;
        NativeCallResult::value(Value::Null)
    }

    // Session storage and prompt queue --------------------------------------

    #[napi]
    pub fn create_session(&self, input_json: String) -> NativeCallResult {
        let input = match decode::<CreateSessionInput>(&input_json) {
            Ok(input) => input,
            Err(error) => return NativeCallResult::agents_error(error),
        };
        call(move |agents| agents.create_session(input))
    }

    #[napi]
    pub fn get_session(&self, id: String) -> NativeCallResult {
        call(move |agents| agents.get_session(&id))
    }

    #[napi]
    pub fn list_sessions(&self, project_id: Option<String>) -> NativeCallResult {
        call(move |agents| agents.list_sessions(project_id.as_deref()))
    }

    #[napi]
    pub fn list_task_sessions(&self, project_id: String, task_id: String) -> NativeCallResult {
        call(move |agents| agents.list_task_sessions(&project_id, &task_id))
    }

    #[napi]
    pub fn update_session(&self, id: String, patch_json: String, notify: bool) -> NativeCallResult {
        let patch = match decode::<SessionPatch>(&patch_json) {
            Ok(patch) => patch,
            Err(error) => return NativeCallResult::agents_error(error),
        };
        call(move |agents| agents.update_session(&id, patch, notify))
    }

    #[napi]
    pub async fn delete_session(&self, id: String) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(agents.delete_session(&id).await.map(|()| Value::Null))
    }

    #[napi]
    pub fn add_event(
        &self,
        session_id: String,
        event_type: String,
        payload_json: String,
    ) -> NativeCallResult {
        let payload = match decode_payload(&payload_json) {
            Ok(payload) => payload,
            Err(error) => return NativeCallResult::agents_error(error),
        };
        call(move |agents| agents.add_event(&session_id, &event_type, payload))
    }

    #[napi]
    pub fn history(&self, session_id: String) -> NativeCallResult {
        call(move |agents| agents.history(&session_id))
    }

    #[napi]
    pub fn tool_call_payload(&self, session_id: String, tool_call_id: String) -> NativeCallResult {
        call(move |agents| agents.tool_call_payload(&session_id, &tool_call_id))
    }

    #[napi]
    pub fn queued_prompts(&self, session_id: String) -> NativeCallResult {
        call(move |agents| agents.queued_prompts(&session_id))
    }

    #[napi]
    pub fn enqueue_prompt(&self, session_id: String, content: String) -> NativeCallResult {
        call(move |agents| agents.enqueue_prompt(&session_id, &content))
    }

    #[napi]
    pub fn edit_queued_prompt(
        &self,
        session_id: String,
        prompt_id: String,
        content: Option<String>,
    ) -> NativeCallResult {
        call(move |agents| {
            agents
                .edit_queued_prompt(&session_id, &prompt_id, content.as_deref())
                .map(|()| Value::Null)
        })
    }

    // Session runtime, ACP and one-shot -------------------------------------

    #[napi]
    pub async fn run_turn(&self, session_id: String, context_json: String) -> NativeCallResult {
        let context = match decode::<TurnLaunchContext>(&context_json) {
            Ok(context) => context,
            Err(error) => return NativeCallResult::agents_error(error),
        };
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(agents.run_turn(&session_id, context).await)
    }

    #[napi]
    pub async fn cancel_session(&self, session_id: String) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(
            agents
                .cancel_session(&session_id)
                .await
                .map(|()| Value::Null),
        )
    }

    #[napi]
    pub async fn close_session(&self, session_id: String) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(
            agents
                .close_session(&session_id)
                .await
                .map(|()| Value::Null),
        )
    }

    #[napi]
    pub async fn set_model(&self, session_id: String, model: String) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(
            agents
                .set_model(&session_id, &model)
                .await
                .map(|()| Value::Null),
        )
    }

    #[napi]
    pub async fn set_mode(&self, session_id: String, mode: String) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(
            agents
                .set_mode(&session_id, &mode)
                .await
                .map(|()| Value::Null),
        )
    }

    #[napi]
    pub async fn set_config(
        &self,
        session_id: String,
        key: String,
        value: String,
    ) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(
            agents
                .set_config(&session_id, &key, &value)
                .await
                .map(|()| Value::Null),
        )
    }

    #[napi]
    pub async fn switch_agent(&self, session_id: String, agent_id: String) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(agents.switch_agent(&session_id, &agent_id).await)
    }

    #[napi]
    pub fn session_turn_active(&self, session_id: String) -> bool {
        current_agents().is_some_and(|agents| agents.session_turn_active(&session_id))
    }

    #[napi]
    pub fn session_streaming(&self, session_id: String) -> NativeCallResult {
        call(move |agents| Ok(agents.session_streaming(&session_id)))
    }

    #[napi]
    pub fn resolve_session_by_acp_id(&self, acp_session_id: String) -> Option<String> {
        current_agents().and_then(|agents| agents.resolve_session_by_acp_id(&acp_session_id))
    }

    #[napi]
    pub fn cached_agent_options(&self, agent_id: String) -> NativeCallResult {
        call(move |agents| agents.cached_agent_options(&agent_id))
    }

    #[napi]
    pub async fn probe_agent_options(
        &self,
        agent_id: String,
        refresh: bool,
        client_version: String,
    ) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(
            agents
                .probe_agent_options(&agent_id, refresh, &client_version)
                .await,
        )
    }

    #[napi]
    pub async fn run_one_shot(&self, request_json: String) -> NativeCallResult {
        let request = match decode::<OneShotRequest>(&request_json) {
            Ok(request) => request,
            Err(error) => return NativeCallResult::agents_error(error),
        };
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(agents.run_one_shot(request).await)
    }

    #[napi]
    pub fn describe_native_tool(
        &self,
        harness: String,
        tool_name: String,
        input_json: String,
    ) -> NativeCallResult {
        let input = match decode_payload(&input_json) {
            Ok(input) => input,
            Err(error) => return NativeCallResult::agents_error(error),
        };
        match current_agents() {
            Some(agents) => NativeCallResult::agents_json(
                &agents.describe_native_tool(&harness, &tool_name, &input),
            ),
            None => agents_failure(),
        }
    }

    // Agent Proxy gateway ---------------------------------------------------

    #[napi]
    pub async fn local_proxy_url(&self) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(agents.local_proxy_url().await)
    }

    #[napi]
    pub async fn check_agent_proxy(&self) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(agents.check_agent_proxy().await)
    }

    #[napi]
    pub async fn resolved_agent_env(
        &self,
        agent_id: String,
        extra_env_json: String,
    ) -> NativeCallResult {
        let extra_env = match decode_env(&extra_env_json) {
            Ok(extra_env) => extra_env,
            Err(error) => return NativeCallResult::agents_error(error),
        };
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(agents.resolved_agent_env(&agent_id, &extra_env).await)
    }

    // CLI / pinned adapters / subscription limits ---------------------------

    #[napi]
    pub async fn cli_status(&self, agent_id: String) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(agents.cli_status(&agent_id).await)
    }

    #[napi]
    pub async fn install_agent_cli(&self, agent_id: String) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(
            agents
                .install_agent_cli(&agent_id)
                .await
                .map(|()| Value::Null),
        )
    }

    #[napi]
    pub async fn update_agent_cli(&self, agent_id: String) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(agents.update_agent_cli(&agent_id).await)
    }

    #[napi]
    pub async fn agent_limits(
        &self,
        agent_id: String,
        force: bool,
        client_version: String,
    ) -> NativeCallResult {
        let Some(agents) = current_agents() else {
            return agents_failure();
        };
        NativeCallResult::agents(agents.agent_limits(&agent_id, force, &client_version).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_turn_context_with_mode_policy_fields() {
        let context: TurnLaunchContext = decode(
            &json!({
                "cwd": "/tmp/workspace",
                "extra_env": {},
                "mcp_servers": [],
                "native_tool_hook_url": null,
                "native_tool_bearer_token": null,
                "deny_file_globs": [],
                "content_blocks": [{"type": "text", "text": "hello"}],
                "git_for_turn": false,
                "discuss": true,
                "ignore_readonly_preferred_mode": true,
                "idle_policy": {"idle_timeout_ms": 300000, "work_finished_idle_timeout_ms": 60000},
                "turn_end_status": "waiting",
                "turn_end_reason": "stopped without report",
                "auto_title": true,
                "client_version": "1.0.0"
            })
            .to_string(),
        )
        .expect("decode context");
        assert!(context.discuss);
        assert!(context.ignore_readonly_preferred_mode);
        assert_eq!(context.idle_policy.work_finished_idle_timeout_ms, 60_000);
        assert_eq!(context.turn_end_status, "waiting");
        assert_eq!(context.turn_end_reason, "stopped without report");
        assert!(context.auto_title);
    }

    #[test]
    fn invalid_json_and_empty_env_decode_predictably() {
        let error = decode::<CreateSessionInput>("{bad").expect_err("invalid json");
        assert_eq!(error.code(), "validation");
        assert_eq!(error.status(), 400);
        assert!(decode_env("").expect("empty env").is_empty());
        assert_eq!(decode_payload("").expect("empty payload"), Value::Null);
    }
}
