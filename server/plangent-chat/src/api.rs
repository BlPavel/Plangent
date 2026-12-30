//! Public facade of the chat domain: context registry, session lifecycle,
//! prompt dispatch and queueing, permissions, cancellation and snapshots.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use plangent_agents::models::{
    AgentSessionRecord, AgentsError, CreateSessionInput, FsAuthDecision, FsAuthRequest,
    LiveSessionInfo, PermissionAuthRequest, PermissionAuthResponse, SessionEventRecord,
    SessionPatch, TurnSignal,
};
use plangent_agents::repositories::SessionHostCallbacks;
use plangent_agents::sessions::select_session_mode;
use plangent_agents::Agents;
use plangent_commands::{
    CommandLogQuery, CommandLogSlice, Commands, PermissionPolicy, RestrictionAction,
};
use plangent_projects::{ProjectKind, Projects};
use plangent_settings::Settings;
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use crate::agent_bridge::AgentBridge;
use crate::message_builder::{
    build_prompt_blocks, content_text, reference_block, PromptBuildInput,
};
use crate::models::{
    ChatCommandSummary, ChatError, ChatEvent, ChatProfile, ChatResult, ChatServiceConfig,
    ChatSnapshot, DiscussionMode, DynamicTurnContext, PendingPermission, PolicyMode,
    SendPromptOptions, SessionAvailability, TurnContextRequest,
};
use crate::policy;
use crate::ports::{ApplicationToolRecognizer, ChatContext, ChatEventSink, ContextKeyResolver};
use crate::recovery::ToolFailureKind;
use crate::shell_execution;
use crate::turn_state::{PermissionResolution, TurnStates};

/// In-memory dispatch metadata of a turn.
#[derive(Debug, Clone, Default)]
pub(crate) struct TurnMeta {
    /// Identifier of the turn this metadata belongs to.
    pub turn_id: String,
    /// Git actions are approved for this turn.
    pub git_for_turn: bool,
    /// The turn publishes `DeveloperMessage` with the persisted user content.
    pub capture_developer_message: bool,
    /// The runtime turn has reached `on_turn_start`.
    pub runtime_started: bool,
    /// Cancelled or closed before the runtime turn started.
    pub aborted: bool,
}

/// Shared state behind the [`ChatService`] handle.
pub(crate) struct Inner {
    pub(crate) agents: Arc<Agents>,
    pub(crate) commands: Arc<Commands>,
    pub(crate) settings: Arc<Settings>,
    pub(crate) projects: Arc<Projects>,
    pub(crate) resolver: Arc<dyn ContextKeyResolver>,
    pub(crate) config: RwLock<ChatServiceConfig>,
    contexts: RwLock<HashMap<String, Arc<dyn ChatContext>>>,
    pub(crate) recognizer: RwLock<Option<Arc<dyn ApplicationToolRecognizer>>>,
    event_sink: RwLock<Option<Arc<dyn ChatEventSink>>>,
    pub(crate) turn_states: TurnStates,
    turn_gate: Mutex<()>,
    turn_meta: Mutex<HashMap<String, TurnMeta>>,
    dynamic_contexts: Mutex<HashMap<String, DynamicTurnContext>>,
    previous_statuses: Mutex<HashMap<String, String>>,
}

/// Result of preparing the launch context of a turn.
pub(crate) struct PreparedTurn {
    pub launch: plangent_agents::TurnLaunchContext,
    pub dynamic: DynamicTurnContext,
}

/// Public facade of `plangent-chat`.
#[derive(Clone)]
pub struct ChatService {
    pub(crate) inner: Arc<Inner>,
}

impl Inner {
    pub(crate) fn config(&self) -> ChatServiceConfig {
        self.config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn context_for_key(&self, key: &str) -> ChatResult<Arc<dyn ChatContext>> {
        self.contexts
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(key)
            .cloned()
            .ok_or_else(|| ChatError::unknown_context(key))
    }

    pub(crate) fn context_for_session(
        &self,
        session: &AgentSessionRecord,
    ) -> ChatResult<Arc<dyn ChatContext>> {
        let key = self.resolver.resolve_context_key(session);
        self.context_for_key(&key)
    }

    pub(crate) fn session_with_context(
        &self,
        id: &str,
    ) -> ChatResult<(AgentSessionRecord, Arc<dyn ChatContext>)> {
        let session = self.agents.get_session(id)?;
        let context = self.context_for_session(&session)?;
        Ok((session, context))
    }

    pub(crate) fn emit(&self, event: ChatEvent) {
        let sink = self
            .event_sink
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(sink) = sink {
            sink.emit(event);
        }
    }

    pub(crate) fn dynamic_context(&self, session_id: &str) -> Option<DynamicTurnContext> {
        self.dynamic_contexts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(session_id)
            .cloned()
    }

    pub(crate) fn set_dynamic_context(&self, session_id: &str, context: DynamicTurnContext) {
        self.dynamic_contexts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(session_id.to_string(), context);
    }

    /// Publishes the dynamic context only when `turn_id` is still the active
    /// turn of the session; a late preparation of a cancelled turn is ignored.
    pub(crate) fn set_dynamic_context_if_turn(
        &self,
        session_id: &str,
        turn_id: &str,
        context: DynamicTurnContext,
    ) -> bool {
        let _gate = self.turn_gate_lock();
        if !self.turn_states.is_turn_active(session_id, turn_id)
            || self
                .turn_states
                .is_current_turn_cancelled(session_id, turn_id)
        {
            return false;
        }
        self.set_dynamic_context(session_id, context);
        true
    }

    pub(crate) fn turn_meta(&self, session_id: &str) -> Option<TurnMeta> {
        self.turn_meta
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(session_id)
            .cloned()
    }

    pub(crate) fn set_turn_meta(&self, session_id: &str, meta: TurnMeta) {
        self.turn_meta
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(session_id.to_string(), meta);
    }

    pub(crate) fn mark_runtime_started(&self, session_id: &str, turn_id: &str) -> bool {
        let _gate = self.turn_gate_lock();
        if !self.turn_states.is_turn_active(session_id, turn_id)
            || self
                .turn_states
                .is_current_turn_cancelled(session_id, turn_id)
        {
            return false;
        }
        let mut meta = self
            .turn_meta
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match meta.get_mut(session_id) {
            Some(entry) if entry.turn_id == turn_id && !entry.aborted => {
                entry.runtime_started = true;
                true
            }
            _ => false,
        }
    }

    pub(crate) fn turn_gate_lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.turn_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn remember_status(&self, session_id: &str, status: &str) -> Option<String> {
        self.previous_statuses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(session_id.to_string(), status.to_string())
    }

    pub(crate) fn forget_session(&self, session_id: &str) {
        self.previous_statuses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(session_id);
    }

    pub(crate) fn emit_permission_cancelled(
        &self,
        session_id: &str,
        permissions: &[PendingPermission],
    ) {
        if permissions.is_empty() {
            return;
        }
        for permission in permissions {
            let _ = self.agents.add_event(
                session_id,
                "permission_result",
                json!({"permissionId": permission.permission_id, "cancelled": true}),
            );
        }
        self.clear_awaiting_permission_metadata(session_id);
    }

    pub(crate) fn clear_awaiting_permission_metadata(&self, session_id: &str) {
        let Ok(current) = self.agents.get_session(session_id) else {
            return;
        };
        let Some(mut metadata) = current.metadata.as_object().cloned() else {
            return;
        };
        if metadata.remove("awaiting_permission").is_none() {
            return;
        }
        let _ = self.agents.update_session(
            session_id,
            SessionPatch {
                metadata: Some(Value::Object(metadata)),
                ..SessionPatch::default()
            },
            true,
        );
    }

    pub(crate) fn resume_after_permissions(&self, session_id: &str) {
        let Ok(current) = self.agents.get_session(session_id) else {
            return;
        };
        let active = self.turn_states.is_active(session_id);
        let desired_status = if active { "thinking" } else { "ready" };
        let mut metadata = current.metadata.as_object().cloned().unwrap_or_default();
        let metadata_changed = metadata.remove("awaiting_permission").is_some();
        if current.status == desired_status && current.reason.is_empty() && !metadata_changed {
            return;
        }
        let _ = self.agents.update_session(
            session_id,
            SessionPatch {
                status: Some(desired_status.to_string()),
                reason: Some(String::new()),
                metadata: metadata_changed.then_some(Value::Object(metadata)),
                ..SessionPatch::default()
            },
            true,
        );
    }

    fn finish_active_turn_locked(&self, session_id: &str) -> bool {
        let was_active = self.turn_states.is_active(session_id);
        let cancelled = self.turn_states.finish_turn(session_id);
        self.turn_meta
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(session_id);
        self.dynamic_contexts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(session_id);
        self.emit_permission_cancelled(session_id, &cancelled);
        was_active
    }

    pub(crate) fn finish_active_turn(&self, session_id: &str) -> bool {
        let _gate = self.turn_gate_lock();
        self.finish_active_turn_locked(session_id)
    }

    /// Finishes the session's turn only when it is still `turn_id`, so a late
    /// failure of a cancelled preparation cannot clear a newer turn.
    pub(crate) fn finish_active_turn_if_turn(&self, session_id: &str, turn_id: &str) -> bool {
        let _gate = self.turn_gate_lock();
        let Some(cancelled) = self.turn_states.finish_turn_if(session_id, turn_id) else {
            return false;
        };
        {
            let mut meta = self
                .turn_meta
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if meta
                .get(session_id)
                .is_some_and(|entry| entry.turn_id == turn_id)
            {
                meta.remove(session_id);
            }
        }
        self.dynamic_contexts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(session_id);
        self.emit_permission_cancelled(session_id, &cancelled);
        true
    }

    pub(crate) fn turn_pending(&self, session_id: &str) -> bool {
        if self.turn_states.is_active(session_id) || self.agents.session_turn_active(session_id) {
            return true;
        }
        if self.turn_states.is_turn_cancelled(session_id) {
            return false;
        }
        match self.agents.get_session(session_id) {
            Ok(session) if session.status == "ready" => {
                self.agents.session_live(session_id)
                    && self
                        .agents
                        .queued_prompts(session_id)
                        .map(|prompts| !prompts.is_empty())
                        .unwrap_or(false)
            }
            _ => false,
        }
    }
}

fn verified_interception_error(agent_id: &str) -> ChatError {
    ChatError::validation(format!(
        "Агент «{agent_id}» не поддерживает проверку файловых операций. Выберите другого агента."
    ))
}

fn metadata_object(metadata: &Value) -> ChatResult<Map<String, Value>> {
    match metadata {
        Value::Null => Ok(Map::new()),
        Value::Object(map) => Ok(map.clone()),
        _ => Err(ChatError::validation(
            "Session metadata must be a JSON object",
        )),
    }
}

fn pseudo_session_from_input(input: &CreateSessionInput, metadata: Value) -> AgentSessionRecord {
    AgentSessionRecord {
        id: String::new(),
        project_id: input.project_id.clone(),
        task_id: input.task_id.clone(),
        step_ids: input.step_ids.clone(),
        role: input.role.clone(),
        agent_id: input.agent_id.clone(),
        model: input.model.clone(),
        acp_session_id: None,
        title: input.title.clone().unwrap_or_default(),
        status: "starting".to_string(),
        reason: String::new(),
        policy: input.policy.clone(),
        metadata,
        created_at: String::new(),
        updated_at: String::new(),
        last_message_at: None,
    }
}

fn serialize_queued_prompt(content: &[Value], options: SendPromptOptions) -> String {
    if options.git_for_turn || options.from_developer {
        let mut value = json!({"content": content});
        if options.git_for_turn {
            value["gitForTurn"] = Value::Bool(true);
        }
        if options.from_developer {
            value["fromDeveloper"] = Value::Bool(true);
        }
        value.to_string()
    } else {
        Value::Array(content.to_vec()).to_string()
    }
}

fn parse_queued_prompt(content: &str) -> (Vec<Value>, bool, bool) {
    match serde_json::from_str::<Value>(content) {
        Ok(Value::Array(blocks)) => (blocks, false, false),
        Ok(Value::Object(mut map)) => {
            let git_for_turn = map
                .get("gitForTurn")
                .or_else(|| map.get("git_for_turn"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let from_developer = map
                .get("fromDeveloper")
                .or_else(|| map.get("from_developer"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let blocks = map
                .remove("content")
                .and_then(|value| value.as_array().cloned())
                .unwrap_or_default();
            (blocks, git_for_turn, from_developer)
        }
        _ => (Vec::new(), false, false),
    }
}

fn select_best_mode(
    session: &AgentSessionRecord,
    profile: &ChatProfile,
    policy: PermissionPolicy,
) -> Option<String> {
    let metadata = session.metadata.as_object();
    let mut modes: Vec<String> = Vec::new();
    if let Some(options) = metadata
        .and_then(|map| map.get("configOptions"))
        .and_then(Value::as_array)
    {
        if let Some(option) = options.iter().find(|option| {
            option.get("category").and_then(Value::as_str) == Some("mode")
                || option.get("id").and_then(Value::as_str) == Some("mode")
        }) {
            if let Some(choices) = option.get("options").and_then(Value::as_array) {
                for choice in choices {
                    if let Some(nested) = choice.get("options").and_then(Value::as_array) {
                        for item in nested {
                            if let Some(value) = item.get("value").and_then(Value::as_str) {
                                modes.push(value.to_string());
                            }
                        }
                    } else if let Some(value) = choice.get("value").and_then(Value::as_str) {
                        modes.push(value.to_string());
                    }
                }
            }
        }
    }
    if modes.is_empty() {
        if let Some(available) = metadata
            .and_then(|map| map.get("modes"))
            .and_then(|modes| modes.get("availableModes"))
            .and_then(Value::as_array)
        {
            for mode in available {
                if let Some(id) = mode.get("id").and_then(Value::as_str) {
                    modes.push(id.to_string());
                }
            }
        }
    }
    let read_only = matches!(profile.policy_mode, PolicyMode::FixedReadOnly)
        || policy == PermissionPolicy::ReadOnly;
    let discuss = match profile.discussion_mode {
        DiscussionMode::Always => true,
        DiscussionMode::Never => false,
        DiscussionMode::WhenReadOnly => read_only,
    };
    select_session_mode(
        &modes,
        policy::policy_string(policy),
        None,
        discuss,
        profile.ignore_readonly_preferred_mode,
    )
}

impl ChatService {
    /// Builds the chat facade over the shared domains.
    pub fn new(
        agents: Arc<Agents>,
        commands: Arc<Commands>,
        settings: Arc<Settings>,
        projects: Arc<Projects>,
        context_key_resolver: Arc<dyn ContextKeyResolver>,
        config: ChatServiceConfig,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                agents,
                commands,
                settings,
                projects,
                resolver: context_key_resolver,
                config: RwLock::new(config),
                contexts: RwLock::new(HashMap::new()),
                recognizer: RwLock::new(None),
                event_sink: RwLock::new(None),
                turn_states: TurnStates::new(),
                turn_gate: Mutex::new(()),
                turn_meta: Mutex::new(HashMap::new()),
                dynamic_contexts: Mutex::new(HashMap::new()),
                previous_statuses: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Registers one isolated context under its unique key.
    pub fn register_context(&self, context: Arc<dyn ChatContext>) -> ChatResult<()> {
        let key = context.key().trim();
        if key.is_empty() {
            return Err(ChatError::validation("Chat context key must not be empty"));
        }
        let mut contexts = self
            .inner
            .contexts
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if contexts.contains_key(key) {
            return Err(ChatError::validation(format!(
                "Chat context already registered: {key}"
            )));
        }
        contexts.insert(key.to_string(), context);
        Ok(())
    }

    /// Replaces the service-wide launch configuration (client version and
    /// native-tool hook endpoint).
    pub fn update_config(&self, config: ChatServiceConfig) {
        *self
            .inner
            .config
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = config;
    }

    /// Returns the current service-wide launch configuration.
    pub fn config(&self) -> ChatServiceConfig {
        self.inner.config()
    }

    /// Installs Plangent's application tool recognizer.
    pub fn set_tool_recognizer(&self, recognizer: Arc<dyn ApplicationToolRecognizer>) {
        *self
            .inner
            .recognizer
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(recognizer);
    }

    /// Installs the outbound event subscriber.
    pub fn set_event_sink(&self, sink: Arc<dyn ChatEventSink>) {
        *self
            .inner
            .event_sink
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(sink);
    }

    /// Returns the `SessionHostCallbacks` implementation for `Agents`.
    pub fn agent_bridge(self: &Arc<Self>) -> Arc<dyn SessionHostCallbacks> {
        Arc::new(AgentBridge::new(Arc::downgrade(&self.inner)))
    }

    /// Creates a session after validating the profile, policy and adapter
    /// interception requirements.
    pub fn create_session(&self, input: CreateSessionInput) -> ChatResult<AgentSessionRecord> {
        let mut input = input;
        let mut metadata = metadata_object(&input.metadata)?;
        let probe = pseudo_session_from_input(&input, Value::Object(metadata.clone()));
        let key = self.inner.resolver.resolve_context_key(&probe);
        let context = self.inner.context_for_key(&key)?;
        if self.inner.settings.get_agent(&input.agent_id)?.is_none() {
            return Err(ChatError::validation(
                "Агент удалён или не найден. Выберите другого агента.",
            ));
        }
        let profile = context.profile(&probe)?;
        if matches!(profile.policy_mode, PolicyMode::FixedReadOnly) {
            input.policy = "read-only".to_string();
        } else if policy::parse_policy(&input.policy).is_none() {
            if let PolicyMode::Configurable { default_policy } = &profile.policy_mode {
                input.policy = policy::policy_string(*default_policy).to_string();
            }
        }
        if profile.require_verified_fs_interception
            && !self
                .inner
                .agents
                .has_verified_tool_interception(&input.agent_id)?
        {
            return Err(verified_interception_error(&input.agent_id));
        }
        metadata.insert("context_key".to_string(), Value::String(key));
        input.metadata = Value::Object(metadata);
        let session = self.inner.agents.create_session(input)?;
        Ok(session)
    }

    /// Updates mutable session fields with profile checks.
    pub fn update_session(
        &self,
        id: &str,
        patch: SessionPatch,
        notify: bool,
    ) -> ChatResult<AgentSessionRecord> {
        let session = self.inner.agents.get_session(id)?;
        let context = self.inner.context_for_session(&session)?;
        let profile = context.profile(&session)?;
        if matches!(profile.policy_mode, PolicyMode::FixedReadOnly) {
            if let Some(policy) = patch.policy.as_deref() {
                if policy != "read-only" {
                    return Err(ChatError::validation("This chat is read-only"));
                }
            }
        }
        if profile.require_verified_fs_interception {
            if let Some(agent_id) = patch.agent_id.as_deref() {
                if !self.inner.agents.has_verified_tool_interception(agent_id)? {
                    return Err(verified_interception_error(agent_id));
                }
            }
        }
        let updated = self.inner.agents.update_session(id, patch, notify)?;
        Ok(updated)
    }

    /// Updates the title reported by the adapter when the context allows it.
    pub fn update_agent_title(&self, id: &str, title: &str) -> ChatResult<()> {
        let normalized = title
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(120)
            .collect::<String>();
        if normalized.is_empty() {
            return Ok(());
        }
        let lower = normalized.to_ascii_lowercase();
        if lower.starts_with("do not commit")
            && lower
                .chars()
                .nth("do not commit".len())
                .is_none_or(|character| !character.is_ascii_alphanumeric() && character != '_')
        {
            return Ok(());
        }
        let session = self.inner.agents.get_session(id)?;
        let context = self.inner.context_for_session(&session)?;
        let profile = context.profile(&session)?;
        if !profile.auto_title {
            return Ok(());
        }
        let metadata = session.metadata.as_object().cloned().unwrap_or_default();
        let source = metadata.get("titleSource").and_then(Value::as_str);
        if matches!(source, Some("manual") | Some("custom")) || session.title == normalized {
            return Ok(());
        }
        let mut updated_metadata = metadata;
        updated_metadata.insert(
            "titleSource".to_string(),
            Value::String("agent".to_string()),
        );
        self.inner.agents.update_session(
            id,
            SessionPatch {
                title: Some(normalized),
                metadata: Some(Value::Object(updated_metadata)),
                ..SessionPatch::default()
            },
            true,
        )?;
        Ok(())
    }

    /// Closes the live session, removes in-memory state and deletes the row.
    pub async fn delete_session(&self, id: &str) -> ChatResult<()> {
        let session = self.inner.agents.get_session(id)?;
        let _ = self.inner.turn_states.remove_session(id);
        self.inner
            .turn_meta
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(id);
        self.inner
            .dynamic_contexts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(id);
        self.inner.forget_session(id);
        self.inner.agents.delete_session(id).await?;
        self.inner.emit(ChatEvent::SessionDeleted {
            session_id: id.to_string(),
            project_id: session.project_id,
            task_id: session.task_id,
        });
        Ok(())
    }

    /// Ensures the session has a live adapter process.
    pub async fn start_session(&self, id: &str) -> ChatResult<LiveSessionInfo> {
        let session = self.inner.agents.get_session(id)?;
        let context = self.inner.context_for_session(&session)?;
        let profile = context.profile(&session)?;
        if self.inner.settings.get_agent(&session.agent_id)?.is_none() {
            return Err(ChatError::validation(
                "Агент удалён или не найден. Выберите другого агента.",
            ));
        }
        if profile.require_verified_fs_interception
            && !self
                .inner
                .agents
                .has_verified_tool_interception(&session.agent_id)?
        {
            return Err(verified_interception_error(&session.agent_id));
        }
        let prepared = self
            .prepare_turn_launch(&session, &context, &profile, Vec::new(), false, true)
            .await?;
        if !self.inner.agents.session_live(id) {
            self.inner.agents.update_session(
                id,
                SessionPatch {
                    status: Some("starting".to_string()),
                    reason: Some(String::new()),
                    ..SessionPatch::default()
                },
                true,
            )?;
        }
        self.inner.set_dynamic_context(id, prepared.dynamic.clone());
        let info = self.inner.agents.start_session(id, prepared.launch).await?;
        Ok(info)
    }

    async fn prepare_turn_launch(
        &self,
        session: &AgentSessionRecord,
        context: &Arc<dyn ChatContext>,
        profile: &ChatProfile,
        content_blocks: Vec<Value>,
        git_for_turn: bool,
        for_boot: bool,
    ) -> ChatResult<PreparedTurn> {
        let config = self.inner.config();
        let metadata = session.metadata.as_object();
        let needs_context = metadata
            .and_then(|map| map.get("needsContext"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let briefed = metadata
            .and_then(|map| map.get("briefed"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mcp_http = self.mcp_http_supported(session);
        let text = content_text(&content_blocks);
        let request = TurnContextRequest {
            session_id: session.id.clone(),
            for_boot,
            prompt_text: if for_boot {
                String::new()
            } else {
                text.clone()
            },
            git_for_turn,
            needs_context,
            briefed,
            mcp_http,
        };
        let dynamic = context.prepare_turn(session, request).await?;
        let policy = policy::effective_policy(session, profile);
        let read_only = matches!(profile.policy_mode, PolicyMode::FixedReadOnly)
            || policy == PermissionPolicy::ReadOnly;
        let discuss = match profile.discussion_mode {
            DiscussionMode::Always => true,
            DiscussionMode::Never => false,
            DiscussionMode::WhenReadOnly => read_only,
        };
        let turn_end_reason = if policy == PermissionPolicy::ReadOnly {
            profile.turn_end.readonly_reason.clone()
        } else {
            profile.turn_end.reason.clone()
        };
        let deny_file_globs = policy::deny_file_globs(self, session)?;
        let make_launch = |content_blocks: Vec<Value>,
                           prompt_blocks: Option<Vec<Value>>,
                           git_for_turn: bool,
                           briefing: bool| {
            plangent_agents::TurnLaunchContext {
                cwd: dynamic.cwd.clone(),
                extra_env: dynamic.extra_env.clone(),
                mcp_servers: dynamic.mcp_servers.clone(),
                native_tool_hook_url: Some(config.native_tool_hook_url.clone()),
                native_tool_bearer_token: Some(config.native_tool_bearer_token.clone()),
                deny_file_globs: deny_file_globs.clone(),
                content_blocks,
                prompt_blocks,
                git_for_turn,
                discuss,
                ignore_readonly_preferred_mode: profile.ignore_readonly_preferred_mode,
                briefing,
                idle_policy: profile.idle_policy,
                turn_end_status: profile.turn_end.status.clone(),
                turn_end_reason: turn_end_reason.clone(),
                auto_title: profile.auto_title,
                client_version: config.client_version.clone(),
            }
        };
        if for_boot {
            return Ok(PreparedTurn {
                launch: make_launch(Vec::new(), None, false, false),
                dynamic,
            });
        }
        let query = dynamic
            .reference_query_text
            .clone()
            .unwrap_or_else(|| text.clone());
        let references = reference_block(&self.inner.projects, session, &query)?;
        let transcript_events = if needs_context {
            self.inner.agents.history(&session.id)?
        } else {
            Vec::new()
        };
        let built = build_prompt_blocks(&PromptBuildInput {
            profile,
            policy,
            content: &content_blocks,
            dynamic: &dynamic,
            needs_context,
            transcript_events: &transcript_events,
            references: references.as_deref(),
        });
        let send_briefing = dynamic.marks_briefed && !dynamic.system_blocks.is_empty();
        let mut metadata_map = session.metadata.as_object().cloned().unwrap_or_default();
        let mut metadata_changed = false;
        if needs_context
            && metadata_map.insert("needsContext".to_string(), Value::Bool(false))
                != Some(Value::Bool(false))
        {
            metadata_changed = true;
        }
        if send_briefing
            && metadata_map.insert("briefed".to_string(), Value::Bool(true))
                != Some(Value::Bool(true))
        {
            metadata_changed = true;
        }
        if metadata_changed {
            self.inner.agents.update_session(
                &session.id,
                SessionPatch {
                    metadata: Some(Value::Object(metadata_map)),
                    ..SessionPatch::default()
                },
                true,
            )?;
        }
        Ok(PreparedTurn {
            launch: make_launch(
                content_blocks,
                Some(built.prompt_blocks),
                git_for_turn,
                built.briefing,
            ),
            dynamic,
        })
    }

    fn mcp_http_supported(&self, session: &AgentSessionRecord) -> bool {
        if let Some(value) = session
            .metadata
            .pointer("/agentCapabilities/mcpCapabilities/http")
            .and_then(Value::as_bool)
        {
            return value;
        }
        if let Ok(Some(options)) = self.inner.agents.cached_agent_options(&session.agent_id) {
            if let Some(value) = options
                .capabilities
                .as_ref()
                .and_then(|capabilities| capabilities.get("mcpHttp"))
                .and_then(Value::as_bool)
            {
                return value;
            }
        }
        true
    }

    /// Sends a user message or enqueues it when a turn is already active.
    pub async fn send_prompt(
        &self,
        id: &str,
        content: Vec<Value>,
        options: SendPromptOptions,
    ) -> ChatResult<()> {
        let (session, context) = self.inner.session_with_context(id)?;
        let profile = context.profile(&session)?;
        if profile.require_verified_fs_interception
            && !self
                .inner
                .agents
                .has_verified_tool_interception(&session.agent_id)?
        {
            return Err(verified_interception_error(&session.agent_id));
        }
        let queued_payload = serialize_queued_prompt(&content, options);
        let mut queued = false;
        let mut active_turn_id = None;
        {
            let _gate = self.inner.turn_gate_lock();
            if self.inner.turn_states.is_active(id) || self.inner.agents.session_turn_active(id) {
                self.inner.agents.enqueue_prompt(id, &queued_payload)?;
                queued = true;
            } else {
                self.inner
                    .turn_states
                    .mark_pending_developer_capture(id, false);
                let active = self.inner.turn_states.begin_turn(id, options.git_for_turn);
                self.inner.set_turn_meta(
                    id,
                    TurnMeta {
                        turn_id: active.turn_id.clone(),
                        git_for_turn: options.git_for_turn,
                        capture_developer_message: options.from_developer,
                        runtime_started: false,
                        aborted: false,
                    },
                );
                active_turn_id = Some(active.turn_id);
            }
        }
        if queued {
            self.inner.emit(ChatEvent::QueueChanged {
                session_id: id.to_string(),
            });
            return Ok(());
        }
        let Some(turn_id) = active_turn_id else {
            return Err(ChatError::internal("Active turn was not recorded"));
        };
        let prepared = match self
            .prepare_turn_launch(
                &session,
                &context,
                &profile,
                content,
                options.git_for_turn,
                false,
            )
            .await
        {
            Ok(prepared) => prepared,
            Err(error) => {
                self.inner.finish_active_turn_if_turn(id, &turn_id);
                return Err(error);
            }
        };
        if !self
            .inner
            .set_dynamic_context_if_turn(id, &turn_id, prepared.dynamic.clone())
        {
            return Ok(());
        }
        let service = self.clone();
        let session_id = id.to_string();
        let launch = prepared.launch;
        tokio::spawn(async move {
            if !service.inner.mark_runtime_started(&session_id, &turn_id) {
                service
                    .inner
                    .finish_active_turn_if_turn(&session_id, &turn_id);
                return;
            }
            if !service
                .inner
                .turn_states
                .is_turn_active(&session_id, &turn_id)
                || service
                    .inner
                    .turn_states
                    .is_current_turn_cancelled(&session_id, &turn_id)
            {
                service
                    .inner
                    .finish_active_turn_if_turn(&session_id, &turn_id);
                return;
            }
            let result = service.inner.agents.run_turn(&session_id, launch).await;
            if let Err(error) = result {
                if service
                    .inner
                    .finish_active_turn_if_turn(&session_id, &turn_id)
                {
                    service.inner.emit(ChatEvent::ErrorState {
                        session_id: session_id.clone(),
                        reason: error.to_string(),
                    });
                    service.schedule_idle(&session_id);
                }
            }
        });
        Ok(())
    }

    /// Parses a queued prompt and prepares a fresh launch context for it.
    pub(crate) async fn prepare_queued_prompt(
        &self,
        session_id: &str,
        content: &str,
    ) -> ChatResult<plangent_agents::TurnLaunchContext> {
        let (blocks, git_for_turn, from_developer) = parse_queued_prompt(content);
        let (session, context) = self.inner.session_with_context(session_id)?;
        let profile = context.profile(&session)?;
        self.inner
            .turn_states
            .mark_pending_developer_capture(session_id, from_developer);
        let prepared = self
            .prepare_turn_launch(&session, &context, &profile, blocks, git_for_turn, false)
            .await?;
        self.inner
            .set_dynamic_context(session_id, prepared.dynamic.clone());
        let turn_id = self
            .inner
            .turn_states
            .turn_id(session_id)
            .unwrap_or_default();
        self.inner.set_turn_meta(
            session_id,
            TurnMeta {
                turn_id,
                git_for_turn,
                capture_developer_message: false,
                runtime_started: false,
                aborted: false,
            },
        );
        Ok(prepared.launch)
    }

    /// Cancels the active turn and every pending confirmation.
    pub async fn cancel_session(&self, id: &str) -> ChatResult<()> {
        let (had_active, cancelled_turn_id) = {
            let _gate = self.inner.turn_gate_lock();
            let had_active = self.inner.turn_states.is_active(id);
            let cancelled_turn_id = self.inner.turn_states.turn_id(id);
            let cancelled = self.inner.turn_states.cancel_turn(id);
            self.inner.emit_permission_cancelled(id, &cancelled);
            let runtime_started = self
                .inner
                .turn_meta(id)
                .filter(|meta| cancelled_turn_id.as_deref() == Some(meta.turn_id.as_str()))
                .map(|meta| meta.runtime_started)
                .unwrap_or(false);
            if had_active && !runtime_started {
                self.inner.finish_active_turn_locked(id);
            }
            (had_active, cancelled_turn_id)
        };
        let result = self.inner.agents.cancel_session(id).await;
        if let Some(turn_id) = cancelled_turn_id.as_deref() {
            if self.inner.turn_states.is_turn_active(id, turn_id)
                && !self.inner.agents.session_turn_active(id)
            {
                self.inner.finish_active_turn_if_turn(id, turn_id);
            }
        }
        match result {
            Ok(()) => Ok(()),
            Err(_) if had_active => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Cancels the active turn and pending confirmations, closes the live
    /// session, clears in-memory turn state and publishes the state update.
    pub async fn close_session(&self, id: &str) -> ChatResult<()> {
        let was_active = self.inner.turn_states.is_active(id);
        let cancelled = self.inner.turn_states.remove_session(id);
        self.inner.emit_permission_cancelled(id, &cancelled);
        self.inner
            .turn_meta
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(id);
        self.inner
            .dynamic_contexts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(id);
        self.inner.agents.close_session(id).await?;
        if let Ok(session) = self.inner.agents.get_session(id) {
            let busy = matches!(session.status.as_str(), "starting" | "thinking" | "waiting");
            if busy {
                self.inner.agents.update_session(
                    id,
                    SessionPatch {
                        status: Some("ready".to_string()),
                        reason: Some(String::new()),
                        ..SessionPatch::default()
                    },
                    true,
                )?;
            } else {
                self.inner.emit(ChatEvent::SessionUpdated { session });
            }
        }
        if was_active {
            self.inner.emit(ChatEvent::TurnEnded {
                session_id: id.to_string(),
            });
            self.schedule_idle(id);
        }
        Ok(())
    }

    /// Switches the session to another agent between turns.
    pub async fn switch_agent(&self, id: &str, agent_id: &str) -> ChatResult<AgentSessionRecord> {
        let session = self.inner.agents.get_session(id)?;
        let context = self.inner.context_for_session(&session)?;
        let profile = context.profile(&session)?;
        if !profile.allow_agent_switch {
            return Err(ChatError::validation(
                "Agent switching is not available in this chat",
            ));
        }
        if session.agent_id == agent_id {
            if profile.require_verified_fs_interception
                && !self.inner.agents.has_verified_tool_interception(agent_id)?
            {
                return Err(verified_interception_error(agent_id));
            }
            return Ok(session);
        }
        let agent = self
            .inner
            .settings
            .get_agent(agent_id)?
            .ok_or_else(|| ChatError::not_found("Агент не найден"))?;
        if profile.require_verified_fs_interception
            && !self.inner.agents.has_verified_tool_interception(agent_id)?
        {
            return Err(verified_interception_error(agent_id));
        }
        if self.inner.turn_states.is_active(id)
            || self.inner.agents.session_turn_active(id)
            || matches!(session.status.as_str(), "thinking" | "starting" | "waiting")
        {
            return Err(ChatError::conflict("Дождитесь окончания хода"));
        }
        self.close_session(id).await?;
        let fresh = self.inner.agents.get_session(id)?;
        let mut kept = fresh.metadata.as_object().cloned().unwrap_or_default();
        for key in [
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
        ] {
            kept.remove(key);
        }
        let has_history = self
            .inner
            .agents
            .history(id)?
            .iter()
            .any(|event| event.event_type == "user" || event.event_type == "assistant");
        kept.insert("briefed".to_string(), Value::Bool(false));
        kept.insert("needsContext".to_string(), Value::Bool(has_history));
        let updated = self.inner.agents.update_session(
            id,
            SessionPatch {
                agent_id: Some(agent.id.clone()),
                model: Some(agent.model.clone()),
                acp_session_id: Some(String::new()),
                status: Some("ready".to_string()),
                reason: Some(String::new()),
                metadata: Some(Value::Object(kept)),
                ..SessionPatch::default()
            },
            true,
        )?;
        if has_history {
            self.inner.agents.add_event(
                id,
                "notice",
                json!({
                    "text": format!(
                        "Агент сменён на «{}». История чата уйдёт ему со следующим сообщением.",
                        agent.name
                    )
                }),
            )?;
        }
        let _ = self.start_session(id).await;
        Ok(updated)
    }

    /// Switches a discussion session to an execution policy and selects a
    /// matching safe adapter mode.
    pub async fn enable_execution(&self, id: &str, policy: PermissionPolicy) -> ChatResult<()> {
        let session = self.inner.agents.get_session(id)?;
        let context = self.inner.context_for_session(&session)?;
        let profile = context.profile(&session)?;
        if matches!(profile.policy_mode, PolicyMode::FixedReadOnly) {
            return Err(ChatError::validation("This chat is read-only"));
        }
        self.start_session(id).await?;
        if self.inner.turn_states.is_active(id) || self.inner.agents.session_turn_active(id) {
            return Err(ChatError::conflict("Дождитесь окончания обсуждения"));
        }
        let session = self.inner.agents.get_session(id)?;
        let selected = select_best_mode(&session, &profile, policy);
        if let Some(mode) = &selected {
            self.inner.agents.set_mode(id, mode).await?;
        }
        let mut metadata = session.metadata.as_object().cloned().unwrap_or_default();
        match selected {
            Some(mode) => {
                metadata.insert("preferredMode".to_string(), Value::String(mode));
            }
            None => {
                metadata.remove("preferredMode");
            }
        }
        self.inner.agents.update_session(
            id,
            SessionPatch {
                policy: Some(policy::policy_string(policy).to_string()),
                status: Some("ready".to_string()),
                reason: Some(String::new()),
                metadata: Some(Value::Object(metadata)),
                ..SessionPatch::default()
            },
            true,
        )?;
        Ok(())
    }

    /// Sets the session model.
    pub async fn set_model(&self, id: &str, model: &str) -> ChatResult<()> {
        self.inner.agents.set_model(id, model).await?;
        Ok(())
    }

    /// Sets the session mode.
    pub async fn set_mode(&self, id: &str, mode: &str) -> ChatResult<()> {
        self.inner.agents.set_mode(id, mode).await?;
        Ok(())
    }

    /// Sets one ACP config option.
    pub async fn set_config(&self, id: &str, config_id: &str, value: &str) -> ChatResult<()> {
        self.inner.agents.set_config(id, config_id, value).await?;
        Ok(())
    }

    /// Answers a pending confirmation card.
    pub fn answer_permission(
        &self,
        id: &str,
        permission_id: &str,
        option_id: &str,
    ) -> ChatResult<()> {
        let pending = self
            .inner
            .turn_states
            .permission(id, permission_id)
            .ok_or_else(|| ChatError::validation("Запрос разрешения устарел"))?;
        let selected = pending
            .options
            .iter()
            .find(|option| option.get("optionId").and_then(Value::as_str) == Some(option_id))
            .ok_or_else(|| ChatError::validation("Запрос разрешения устарел"))?;
        let kind = selected.get("kind").and_then(Value::as_str).unwrap_or("");
        let rejected = kind.starts_with("reject");
        if rejected {
            if let Some(rule) = pending.restriction_rule.as_ref() {
                let reason = policy::restriction_rejected_reason(&rule.title);
                self.inner.turn_states.set_tool_failure(
                    id,
                    Some(
                        crate::recovery::ToolFailure::new(ToolFailureKind::RestrictionDeny)
                            .with_reason(Some(reason)),
                    ),
                );
                if rule.action == RestrictionAction::Ask {
                    self.inner
                        .turn_states
                        .record_rejected_rule(id, &rule.id, &rule.title);
                }
            } else {
                self.inner.turn_states.set_tool_failure(
                    id,
                    Some(crate::recovery::ToolFailure::new(
                        ToolFailureKind::ShellPermission,
                    )),
                );
            }
        }
        let resolved = self.inner.turn_states.answer_permission(
            id,
            permission_id,
            PermissionResolution::Selected {
                option_id: option_id.to_string(),
            },
        );
        if resolved.is_none() {
            return Err(ChatError::validation("Запрос разрешения устарел"));
        }
        let _ = self.inner.agents.add_event(
            id,
            "permission_result",
            json!({"permissionId": permission_id, "optionId": option_id}),
        );
        if !self.inner.turn_states.has_pending_permissions(id) {
            self.inner.resume_after_permissions(id);
        }
        Ok(())
    }

    /// Title of an `ask` restriction rejected in the running turn.
    pub fn rejected_restriction_rule(&self, id: &str, rule_id: &str) -> Option<String> {
        self.inner.turn_states.rejected_rule_title(id, rule_id)
    }

    /// Authorizes a `git_action` call for the active turn.
    pub async fn authorize_git_action(
        &self,
        id: &str,
        title: &str,
        cancel: CancellationToken,
    ) -> ChatResult<bool> {
        if cancel.is_cancelled()
            || !self.inner.turn_states.is_active(id)
            || self.inner.turn_states.is_cancelled(id)
        {
            return Ok(false);
        }
        let session = self.inner.agents.get_session(id)?;
        let context = self.inner.context_for_session(&session)?;
        let profile = context.profile(&session)?;
        if !profile.allow_git_for_turn {
            return Ok(false);
        }
        let Some(project_id) = session.project_id.as_deref() else {
            return Ok(false);
        };
        let Some(project) = self.inner.projects.get_project(project_id)? else {
            return Ok(false);
        };
        if project.kind != ProjectKind::Project {
            return Ok(false);
        }
        self.inner
            .turn_states
            .note_routing_tool_use(id, ToolFailureKind::GitRouting);
        let turn_id = self.inner.turn_states.turn_id(id);
        let git_for_turn = self
            .inner
            .turn_meta(id)
            .map(|meta| meta.git_for_turn)
            .unwrap_or(false);
        if git_for_turn {
            let _ = self
                .inner
                .agents
                .add_event(id, "notice", json!({"text": title}));
            return Ok(true);
        }
        let allowed = policy::ask_allow_reject(self, id, title, None, Some(&cancel)).await?;
        let same_turn = self.inner.turn_states.is_active(id)
            && !self.inner.turn_states.is_cancelled(id)
            && self.inner.turn_states.turn_id(id) == turn_id
            && !cancel.is_cancelled();
        Ok(allowed && same_turn)
    }

    /// Checks a native harness `PreToolUse` hook call for one session.
    pub async fn check_native_tool(
        &self,
        id: &str,
        bearer_token: &str,
        input: Value,
        cancel: CancellationToken,
    ) -> ChatResult<Option<crate::models::NativeToolDecision>> {
        policy::check_native_tool(self, id, bearer_token, input, cancel).await
    }

    /// Resolves the session from a shared-process hook envelope and checks it.
    pub async fn check_native_tool_by_request(
        &self,
        bearer_token: &str,
        input: Value,
        cancel: CancellationToken,
    ) -> ChatResult<Option<crate::models::NativeToolDecision>> {
        policy::check_native_tool_by_request(self, bearer_token, input, cancel).await
    }

    /// Runs a command through `run_command` in the active turn.
    pub async fn run_session_command(
        &self,
        id: &str,
        input: crate::models::SessionCommandInput,
        cancel: CancellationToken,
    ) -> ChatResult<crate::models::SessionCommandOutcome> {
        shell_execution::run_session_command(self, id, input, cancel).await
    }

    /// Reads a slice of a finished command's full log.
    pub fn read_session_command_output(
        &self,
        id: &str,
        query: CommandLogQuery,
    ) -> ChatResult<CommandLogSlice> {
        shell_execution::read_session_command_output(self, id, query)
    }

    /// Captures a snapshot of the session, queue, streaming and permissions.
    pub fn snapshot(&self, id: &str) -> ChatResult<ChatSnapshot> {
        if let Ok(session) = self.inner.agents.get_session(id) {
            if session.status == "error"
                && (self.inner.turn_states.is_active(id)
                    || self.inner.turn_states.has_pending_permissions(id))
            {
                self.inner.finish_active_turn(id);
            }
        } else {
            let _ = self.inner.turn_states.remove_session(id);
            self.inner
                .turn_meta
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(id);
            self.inner
                .dynamic_contexts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(id);
        }
        let (session, context) = self.inner.session_with_context(id)?;
        let profile = context.profile(&session)?;
        let commands = profile
            .slash_commands
            .iter()
            .map(|command| ChatCommandSummary {
                name: command.name.clone(),
                description: command.description.clone(),
                source: "plangent".to_string(),
            })
            .collect();
        let queue = self.inner.agents.queued_prompts(id)?;
        let streaming = self.inner.agents.session_streaming(id);
        let permissions = self.inner.turn_states.pending_permissions(id);
        Ok(ChatSnapshot {
            session,
            commands,
            queue,
            streaming,
            permissions,
        })
    }

    /// Computes the session availability flags.
    pub fn availability(&self, id: &str) -> ChatResult<SessionAvailability> {
        let session = self.inner.agents.get_session(id)?;
        let booting = session.status == "starting";
        let busy = booting
            || matches!(session.status.as_str(), "starting" | "thinking" | "waiting")
            || self.inner.turn_states.is_active(id)
            || self.inner.agents.session_turn_active(id);
        let load_session = session
            .metadata
            .pointer("/agentCapabilities/loadSession")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let resumable = self.inner.agents.session_live(id)
            || session.acp_session_id.as_deref().is_none_or(str::is_empty)
            || load_session;
        Ok(SessionAvailability {
            busy,
            resumable,
            available: !busy,
            booting,
        })
    }

    /// Whether a turn is running in memory or in the runtime.
    pub fn turn_active(&self, id: &str) -> bool {
        self.inner.turn_states.is_active(id) || self.inner.agents.session_turn_active(id)
    }

    /// Whether the session has a live adapter process.
    pub fn is_live(&self, id: &str) -> bool {
        self.inner.agents.session_live(id)
    }

    /// Waits until no turn or dispatchable queued prompt remains.
    pub async fn wait_for_turn_end(&self, id: &str) {
        loop {
            if !self.inner.turn_pending(id) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// Runs one idle sweep explicitly.
    pub async fn stop_idle_sessions(&self, now_ms: Option<i64>) {
        self.inner.agents.stop_idle_sessions(now_ms).await;
        self.inner
            .dynamic_contexts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|session_id, _| self.inner.agents.session_live(session_id));
    }

    pub(crate) fn schedule_idle(&self, session_id: &str) {
        let service = self.clone();
        let id = session_id.to_string();
        tokio::spawn(async move {
            tokio::task::yield_now().await;
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            if !service.inner.turn_pending(&id) {
                service.inner.emit(ChatEvent::TurnIdle { session_id: id });
            }
        });
    }

    /// Cancels all in-memory turns and shuts down the agents runtime.
    pub async fn shutdown(&self) -> ChatResult<()> {
        let mut ids: Vec<String> = self
            .inner
            .turn_meta
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .keys()
            .cloned()
            .collect();
        for id in self
            .inner
            .dynamic_contexts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .keys()
        {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        for id in ids {
            let cancelled = self.inner.turn_states.remove_session(&id);
            self.inner.emit_permission_cancelled(&id, &cancelled);
            self.inner
                .turn_meta
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&id);
            self.inner
                .dynamic_contexts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&id);
        }
        self.inner.agents.shutdown().await?;
        Ok(())
    }

    /// Delivers a persisted event recorded by the runtime to subscribers and
    /// updates recovery state. Used by the agent bridge.
    pub(crate) fn handle_session_event(&self, session_id: &str, event: &SessionEventRecord) {
        let active = self.inner.turn_states.is_active(session_id);
        if active {
            if (event.event_type == "assistant"
                && event
                    .payload
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.trim().is_empty()))
                || event.event_type == "content"
            {
                self.inner.turn_states.record_assistant_output(session_id);
            }
            if event.event_type == "tool_call" || event.event_type == "tool_call_update" {
                let status = event.payload.get("status").and_then(Value::as_str);
                if status == Some("completed") {
                    self.inner.turn_states.record_tool_completed(session_id);
                } else if status == Some("failed") {
                    let details = serde_json::to_string(&json!([
                        event
                            .payload
                            .get("rawOutput")
                            .cloned()
                            .unwrap_or(Value::Null),
                        event.payload.get("content").cloned().unwrap_or(Value::Null),
                    ]))
                    .unwrap_or_default();
                    let previous = self.inner.turn_states.tool_failure(session_id);
                    let known = |name: &str| self.is_known_application_tool_name(name);
                    if let Some(failure) =
                        crate::recovery::classify_failure(&details, previous.as_ref(), &known)
                    {
                        self.inner
                            .turn_states
                            .set_tool_failure(session_id, Some(failure));
                    }
                }
            }
        }
        self.inner.emit(ChatEvent::SessionEvent {
            session_id: session_id.to_string(),
            event: event.clone(),
        });
        if event.event_type == "turn_end" {
            self.inner.finish_active_turn(session_id);
        }
    }

    pub(crate) fn is_known_application_tool_name(&self, name: &str) -> bool {
        let recognizer = self
            .inner
            .recognizer
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        recognizer.is_some_and(|recognizer| recognizer.is_application_tool(name, &Value::Null))
    }

    pub(crate) fn handle_session_updated(&self, session: &AgentSessionRecord) {
        let previous = self.inner.remember_status(&session.id, &session.status);
        if session.status == "thinking" && previous.as_deref() != Some("thinking") {
            self.inner.emit(ChatEvent::Thinking {
                session_id: session.id.clone(),
            });
        }
        self.inner.emit(ChatEvent::SessionUpdated {
            session: session.clone(),
        });
    }

    pub(crate) fn handle_stream_delta(&self, session_id: &str, kind: &str, text: &str) {
        if session_id.is_empty() || kind.is_empty() || text.is_empty() {
            return;
        }
        self.inner.emit(ChatEvent::StreamDelta {
            session_id: session_id.to_string(),
            stream_kind: kind.to_string(),
            text: text.to_string(),
        });
    }

    pub(crate) fn handle_queue_changed(&self, session_id: &str) {
        if session_id.is_empty() {
            return;
        }
        self.inner.emit(ChatEvent::QueueChanged {
            session_id: session_id.to_string(),
        });
    }

    pub(crate) fn handle_turn_start(&self, session_id: &str, signal: TurnSignal) -> ChatResult<()> {
        let TurnSignal::TurnStart { text, git_for_turn } = signal else {
            return Ok(());
        };
        let capture = if let Some(turn_id) = self.inner.turn_states.turn_id(session_id) {
            let mut meta = self.inner.turn_meta(session_id).unwrap_or(TurnMeta {
                turn_id: turn_id.clone(),
                git_for_turn,
                capture_developer_message: false,
                runtime_started: true,
                aborted: false,
            });
            meta.turn_id = turn_id;
            let capture = meta.capture_developer_message;
            meta.runtime_started = true;
            self.inner.set_turn_meta(session_id, meta);
            capture
        } else {
            let Some(mut meta) = self.inner.turn_meta(session_id) else {
                let service = self.clone();
                let id = session_id.to_string();
                tokio::spawn(async move {
                    let _ = service.inner.agents.cancel_session(&id).await;
                });
                return Ok(());
            };
            let active = self.inner.turn_states.begin_turn(session_id, git_for_turn);
            meta.turn_id = active.turn_id.clone();
            meta.git_for_turn = git_for_turn;
            meta.capture_developer_message = active.capture_developer_message;
            meta.runtime_started = true;
            meta.aborted = false;
            self.inner.set_turn_meta(session_id, meta);
            active.capture_developer_message
        };
        self.inner.emit(ChatEvent::TurnStarted {
            session_id: session_id.to_string(),
            text: text.clone(),
        });
        if capture {
            let history = self.inner.agents.history(session_id).unwrap_or_default();
            if let Some(user_event) = history
                .iter()
                .rev()
                .find(|event| event.event_type == "user")
            {
                let content_blocks = user_event
                    .payload
                    .get("content")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let extracted = user_event
                    .payload
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| content_text(&content_blocks));
                let text_value = if extracted.is_empty() {
                    text
                } else {
                    extracted
                };
                let previous_assistant_text = history
                    .iter()
                    .filter(|event| event.seq < user_event.seq && event.event_type == "assistant")
                    .rev()
                    .find_map(|event| {
                        event
                            .payload
                            .get("text")
                            .and_then(Value::as_str)
                            .filter(|value| !value.trim().is_empty())
                            .map(str::to_string)
                    })
                    .unwrap_or_default();
                self.inner.emit(ChatEvent::DeveloperMessage {
                    session_id: session_id.to_string(),
                    seq: user_event.seq,
                    text: text_value,
                    content_blocks,
                    previous_assistant_text,
                });
            }
        }
        Ok(())
    }

    pub(crate) fn handle_turn_end_signal(&self, session_id: &str) {
        self.inner.finish_active_turn(session_id);
        self.inner.emit(ChatEvent::TurnEnded {
            session_id: session_id.to_string(),
        });
        self.schedule_idle(session_id);
    }

    pub(crate) fn handle_error_state_signal(&self, session_id: &str, reason: &str) {
        self.inner.finish_active_turn(session_id);
        self.inner.emit(ChatEvent::ErrorState {
            session_id: session_id.to_string(),
            reason: reason.to_string(),
        });
        self.schedule_idle(session_id);
    }

    /// Authorizes an ACP permission request through the policy module.
    pub(crate) async fn authorize_permission_request(
        &self,
        session_id: &str,
        request: PermissionAuthRequest,
    ) -> ChatResult<PermissionAuthResponse> {
        policy::authorize_permission(self, session_id, request).await
    }

    /// Authorizes an ACP filesystem operation through the policy module.
    pub(crate) async fn authorize_fs_request(
        &self,
        session_id: &str,
        request: FsAuthRequest,
    ) -> ChatResult<FsAuthDecision> {
        policy::authorize_fs(self, session_id, request).await
    }

    /// Handles a follow-up query with the active turn's recovery tracker.
    pub(crate) fn handle_follow_up_query(
        &self,
        session_id: &str,
        profile: &ChatProfile,
        query: &plangent_agents::FollowUpQuery,
        status: &str,
    ) -> plangent_agents::FollowUpDirective {
        let known = |name: &str| self.is_known_application_tool_name(name);
        self.inner
            .turn_states
            .handle_follow_up(session_id, profile, query, status, &known)
    }

    pub(crate) fn chat_error_to_agents(error: ChatError) -> AgentsError {
        match error {
            ChatError::Validation { message } => AgentsError::validation(message),
            ChatError::NotFound { message } => AgentsError::not_found(message),
            ChatError::Forbidden { message } => AgentsError::validation(message),
            ChatError::Conflict { message } => AgentsError::conflict(message),
            ChatError::UnknownContext { .. } | ChatError::Domain { .. } => {
                AgentsError::internal(error.to_string())
            }
            ChatError::Internal { message } => AgentsError::internal(message),
        }
    }
}
