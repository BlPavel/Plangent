//! JavaScript exports of the chat domain module.
//!
//! `NativeChat` connects the Node.js chat contexts and event subscribers to the
//! Level 2 `plangent-chat` facade owned by the shared runtime. Contexts register
//! isolated `resolveProfile` / `prepareTurn` / `prepareCommand` callbacks; the
//! event sink and application-tool recognizer are installed once and kept in
//! process-wide bridge state so a runtime rebuild (for example after a vault
//! change) reuses them automatically.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::thread::ThreadId;
use std::time::Duration;

use napi::bindgen_prelude::{Env, FromNapiValue, Function, FunctionRef, Promise, Unknown};
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi::Status;
use plangent_agents::models::{AgentSessionRecord, SessionPatch};
use plangent_chat::models::{
    ChatError, ChatEvent, ChatProfile, ChatResult, ChatServiceConfig, CommandExecutionContext,
    DynamicTurnContext, SendPromptOptions, SessionCommandInput, TurnContextRequest,
};
use plangent_chat::ports::{
    ApplicationToolRecognizer, ChatContext, ChatEventSink, ContextKeyResolver,
};
use plangent_chat::ChatService;
use plangent_commands::{CommandLogQuery, PermissionPolicy};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::bridge::NativeCallResult;
use crate::runtime::current_runtime;

/// Weak callback delivering one JSON payload string and ignoring its result.
type EventCallback = ThreadsafeFunction<String, Unknown<'static>, String, Status, false, true>;
/// Weak callback delivering one JSON payload string and awaiting a Promise of
/// a JSON response string.
type AsyncJsCallback = ThreadsafeFunction<String, Promise<String>, String, Status, false, true>;

fn js_error_message(error: napi::Error) -> String {
    if error.reason.is_empty() {
        error.to_string()
    } else {
        error.reason
    }
}

/// Synchronous JavaScript callback (`JSON string -> value`).
///
/// Calls made on the Node.js thread go directly through the stored function
/// reference; calls from a Tokio worker are queued to the JS thread through a
/// weak threadsafe function and block the worker until the JavaScript callback
/// returns. JavaScript callbacks must never block on the calling worker in a
/// way that creates a lock cycle.
pub(crate) struct SyncJsCallback<R: FromNapiValue + Send + 'static> {
    env: usize,
    thread_id: ThreadId,
    function: FunctionRef<String, R>,
    threadsafe: ThreadsafeFunction<String, R, String, Status, false, true>,
}

impl<R: FromNapiValue + Send + 'static> SyncJsCallback<R> {
    pub(crate) fn new(function: Function<'static, String, R>, env: Env) -> Result<Self, String> {
        let env_ptr = env.raw() as usize;
        let thread_id = std::thread::current().id();
        let function_ref = function.create_ref().map_err(js_error_message)?;
        let threadsafe = function
            .build_threadsafe_function::<String>()
            .weak::<true>()
            .build_callback(|context| Ok(context.value))
            .map_err(js_error_message)?;
        Ok(Self {
            env: env_ptr,
            thread_id,
            function: function_ref,
            threadsafe,
        })
    }

    pub(crate) fn call(&self, payload: String) -> Result<R, String> {
        if std::thread::current().id() == self.thread_id {
            let env = Env::from_raw(self.env as napi::sys::napi_env);
            self.function
                .borrow_back(&env)
                .map_err(js_error_message)?
                .call(payload)
                .map_err(js_error_message)
        } else {
            let (sender, receiver) = std::sync::mpsc::channel();
            let status = self.threadsafe.call_with_return_value(
                payload,
                ThreadsafeFunctionCallMode::NonBlocking,
                move |result, _env| {
                    let _ = sender.send(result.map_err(js_error_message));
                    Ok(())
                },
            );
            if status != Status::Ok {
                return Err(format!(
                    "JavaScript callback could not be scheduled: {status:?}"
                ));
            }
            match receiver.recv_timeout(Duration::from_secs(60)) {
                Ok(result) => result,
                Err(_) => Err("Timed out waiting for the JavaScript callback".to_string()),
            }
        }
    }
}

fn async_callback(
    function: Function<'static, String, Promise<String>>,
) -> Result<AsyncJsCallback, String> {
    function
        .build_threadsafe_function::<String>()
        .weak::<true>()
        .build_callback(|context| Ok(context.value))
        .map_err(js_error_message)
}

async fn call_async_callback(
    callback: &AsyncJsCallback,
    payload: String,
) -> Result<String, String> {
    let promise = callback
        .call_async(payload)
        .await
        .map_err(js_error_message)?;
    promise.await.map_err(js_error_message)
}

fn decode<T: DeserializeOwned>(json: &str) -> ChatResult<T> {
    serde_json::from_str(json).map_err(|error| ChatError::validation(error.to_string()))
}

/// Process-wide event sink installed on every `ChatService` instance.
#[derive(Default)]
struct JsChatEventSink {
    callback: RwLock<Option<EventCallback>>,
}

impl ChatEventSink for JsChatEventSink {
    fn emit(&self, event: ChatEvent) {
        let guard = self
            .callback
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(callback) = guard.as_ref() else {
            return;
        };
        if let Ok(json) = serde_json::to_string(&event) {
            let _ = callback.call(json, ThreadsafeFunctionCallMode::NonBlocking);
        }
    }
}

/// Process-wide application-tool recognizer backed by a JavaScript callback.
#[derive(Default)]
struct JsToolRecognizer {
    callback: RwLock<Option<SyncJsCallback<bool>>>,
}

impl ApplicationToolRecognizer for JsToolRecognizer {
    fn is_application_tool(&self, tool_name: &str, tool_call: &Value) -> bool {
        let payload = json!({ "toolName": tool_name, "toolCall": tool_call }).to_string();
        self.callback
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .and_then(|callback| callback.call(payload).ok())
            .unwrap_or(false)
    }
}

/// Process-wide context-key resolver with the deterministic compatibility
/// fallback for persisted sessions.
#[derive(Default)]
struct JsContextResolver {
    callback: RwLock<Option<SyncJsCallback<String>>>,
}

fn compatibility_context_key(session: &AgentSessionRecord) -> String {
    if let Some(key) = session
        .metadata
        .get("context_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|key| !key.is_empty())
    {
        return key.to_string();
    }
    if session.role == "librarian"
        && session
            .metadata
            .get("library_section")
            .and_then(Value::as_str)
            == Some("restrictions")
    {
        return "restriction-librarian".to_string();
    }
    let has_branch_review = match session.metadata.get("branch_review") {
        Some(Value::Bool(true)) => true,
        Some(Value::String(value)) => !value.trim().is_empty(),
        _ => false,
    };
    if session.role == "chat" && has_branch_review {
        return "branch-review".to_string();
    }
    if session.role == "chat"
        && session.metadata.get("mr_private").and_then(Value::as_bool) == Some(true)
    {
        return "mr-private".to_string();
    }
    session.role.clone()
}

impl ContextKeyResolver for JsContextResolver {
    fn resolve_context_key(&self, session: &AgentSessionRecord) -> String {
        if let Some(callback) = self
            .callback
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
        {
            if let Ok(payload) = serde_json::to_string(session) {
                if let Ok(key) = callback.call(payload) {
                    let key = key.trim();
                    if !key.is_empty() {
                        return key.to_string();
                    }
                }
            }
        }
        compatibility_context_key(session)
    }
}

fn default_config() -> ChatServiceConfig {
    ChatServiceConfig {
        // The native-tool HTTP route requires a 64-hex-character bearer token.
        native_tool_bearer_token: format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        ),
        ..ChatServiceConfig::default()
    }
}

struct ChatBridgeState {
    config: ChatServiceConfig,
    contexts: HashMap<String, Arc<dyn ChatContext>>,
    event_sink: Arc<JsChatEventSink>,
    recognizer: Arc<JsToolRecognizer>,
    resolver: Arc<JsContextResolver>,
}

fn state_cell() -> &'static Mutex<ChatBridgeState> {
    static STATE: OnceLock<Mutex<ChatBridgeState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(ChatBridgeState {
            config: default_config(),
            contexts: HashMap::new(),
            event_sink: Arc::new(JsChatEventSink::default()),
            recognizer: Arc::new(JsToolRecognizer::default()),
            resolver: Arc::new(JsContextResolver::default()),
        })
    })
}

fn lock_state() -> MutexGuard<'static, ChatBridgeState> {
    state_cell().lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn config() -> ChatServiceConfig {
    lock_state().config.clone()
}

pub(crate) fn contexts() -> Vec<Arc<dyn ChatContext>> {
    lock_state().contexts.values().cloned().collect()
}

pub(crate) fn event_sink() -> Arc<dyn ChatEventSink> {
    lock_state().event_sink.clone()
}

pub(crate) fn recognizer() -> Arc<dyn ApplicationToolRecognizer> {
    lock_state().recognizer.clone()
}

pub(crate) fn resolver() -> Arc<dyn ContextKeyResolver> {
    lock_state().resolver.clone()
}

/// JavaScript chat context callbacks.
#[napi(object)]
pub struct NativeChatContext {
    /// `sessionJson -> profileJson`.
    pub resolve_profile: Function<'static, String, String>,
    /// `payloadJson -> Promise<dynamicContextJson>`.
    pub prepare_turn: Function<'static, String, Promise<String>>,
    /// `payloadJson -> Promise<commandContextJson>`.
    pub prepare_command: Function<'static, String, Promise<String>>,
}

struct JsChatContextBridge {
    key: String,
    resolve_profile: SyncJsCallback<String>,
    prepare_turn: AsyncJsCallback,
    prepare_command: AsyncJsCallback,
}

#[async_trait::async_trait]
impl ChatContext for JsChatContextBridge {
    fn key(&self) -> &str {
        &self.key
    }

    fn profile(&self, session: &AgentSessionRecord) -> ChatResult<ChatProfile> {
        let payload = serde_json::to_string(session)
            .map_err(|error| ChatError::internal(error.to_string()))?;
        let result = self
            .resolve_profile
            .call(payload)
            .map_err(ChatError::validation)?;
        serde_json::from_str(&result)
            .map_err(|error| ChatError::internal(format!("Invalid chat profile: {error}")))
    }

    async fn prepare_turn(
        &self,
        session: &AgentSessionRecord,
        request: TurnContextRequest,
    ) -> ChatResult<DynamicTurnContext> {
        let payload = serde_json::to_string(&json!({ "session": session, "request": request }))
            .map_err(|error| ChatError::internal(error.to_string()))?;
        let result = call_async_callback(&self.prepare_turn, payload)
            .await
            .map_err(ChatError::validation)?;
        serde_json::from_str(&result)
            .map_err(|error| ChatError::internal(format!("Invalid dynamic turn context: {error}")))
    }

    async fn prepare_command(
        &self,
        session: &AgentSessionRecord,
        cancel: CancellationToken,
    ) -> ChatResult<CommandExecutionContext> {
        let payload = serde_json::to_string(&json!({ "session": session }))
            .map_err(|error| ChatError::internal(error.to_string()))?;
        let result = tokio::select! {
            result = call_async_callback(&self.prepare_command, payload) => result,
            _ = cancel.cancelled() => Err("Aborted".to_string()),
        };
        let result = match result {
            Ok(result) => result,
            Err(message) if message == "Aborted" => {
                return Err(ChatError::conflict("The command request was cancelled"))
            }
            Err(message) => return Err(ChatError::validation(message)),
        };
        serde_json::from_str(&result).map_err(|error| {
            ChatError::internal(format!("Invalid command execution context: {error}"))
        })
    }
}

/// Callbacks passed to `NativeChat.configure`.
#[napi(object)]
pub struct NativeChatConfigure {
    /// Receives one serialized `ChatEvent` JSON payload.
    pub on_chat_event: Function<'static, String, Unknown<'static>>,
    /// Receives `{ toolName, toolCall }` JSON and returns whether the tool call
    /// is one of Plangent's own MCP tools.
    pub is_application_tool: Function<'static, String, bool>,
    /// Receives a serialized session and returns its context key.
    pub resolve_context_key: Function<'static, String, String>,
    /// Client version reported to ACP adapters.
    pub client_version: String,
    /// Native-tool hook endpoint URL.
    pub native_tool_hook_url: String,
}

#[derive(Default)]
struct ChatOperations {
    tokens: Mutex<HashMap<String, CancellationToken>>,
}

impl ChatOperations {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, CancellationToken>> {
        self.tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn operations() -> &'static ChatOperations {
    static OPERATIONS: OnceLock<ChatOperations> = OnceLock::new();
    OPERATIONS.get_or_init(ChatOperations::default)
}

fn operation_token(operation_id: &str) -> Result<CancellationToken, String> {
    let token = operations().lock().get(operation_id).cloned();
    token.ok_or_else(|| format!("Unknown chat operation: {operation_id}"))
}

fn chat_failure() -> NativeCallResult {
    NativeCallResult::failure("internal", "The chat runtime is not open", 500)
}

fn current_chat() -> Option<Arc<ChatService>> {
    current_runtime().map(|runtime| runtime.chat())
}

fn call<T: Serialize>(work: impl FnOnce(&ChatService) -> ChatResult<T>) -> NativeCallResult {
    match current_chat() {
        Some(chat) => NativeCallResult::chat(work(chat.as_ref())),
        None => chat_failure(),
    }
}

/// The chat section of the addon.
#[napi(js_name = "NativeChat")]
#[derive(Default)]
pub struct ChatModule;

#[napi]
impl ChatModule {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self
    }

    /// Installs the process-wide event subscriber, application-tool recognizer,
    /// context-key resolver and launch configuration.
    #[napi]
    pub fn configure(&self, env: Env, options: NativeChatConfigure) -> NativeCallResult {
        let event_callback = match options
            .on_chat_event
            .build_threadsafe_function::<String>()
            .weak::<true>()
            .build_callback(|context| Ok(context.value))
        {
            Ok(callback) => callback,
            Err(error) => {
                return NativeCallResult::failure("validation", js_error_message(error), 400)
            }
        };
        let recognizer = match SyncJsCallback::<bool>::new(options.is_application_tool, env) {
            Ok(callback) => callback,
            Err(message) => return NativeCallResult::failure("validation", message, 400),
        };
        let resolver = match SyncJsCallback::<String>::new(options.resolve_context_key, env) {
            Ok(callback) => callback,
            Err(message) => return NativeCallResult::failure("validation", message, 400),
        };
        let config = {
            let mut state = lock_state();
            *state
                .event_sink
                .callback
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(event_callback);
            *state
                .recognizer
                .callback
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(recognizer);
            *state
                .resolver
                .callback
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(resolver);
            state.config.client_version = options.client_version;
            state.config.native_tool_hook_url = options.native_tool_hook_url;
            state.config.clone()
        };
        if let Some(runtime) = current_runtime() {
            runtime.chat().update_config(config.clone());
        }
        NativeCallResult::value(Value::Null)
    }

    /// Updates the client version and native-tool hook endpoint without
    /// rebuilding callbacks.
    #[napi]
    pub fn set_config(
        &self,
        client_version: String,
        native_tool_hook_url: String,
    ) -> NativeCallResult {
        let config = {
            let mut state = lock_state();
            state.config.client_version = client_version;
            state.config.native_tool_hook_url = native_tool_hook_url;
            state.config.clone()
        };
        if let Some(runtime) = current_runtime() {
            runtime.chat().update_config(config);
        }
        NativeCallResult::value(Value::Null)
    }

    /// Registers one isolated Node.js chat context under its unique key.
    #[napi]
    pub fn register_context(
        &self,
        env: Env,
        key: String,
        context: NativeChatContext,
    ) -> NativeCallResult {
        let key = key.trim().to_string();
        if key.is_empty() {
            return NativeCallResult::failure(
                "validation",
                "Chat context key must not be empty",
                400,
            );
        }
        let resolve_profile = match SyncJsCallback::<String>::new(context.resolve_profile, env) {
            Ok(callback) => callback,
            Err(message) => return NativeCallResult::failure("validation", message, 400),
        };
        let prepare_turn = match async_callback(context.prepare_turn) {
            Ok(callback) => callback,
            Err(message) => return NativeCallResult::failure("validation", message, 400),
        };
        let prepare_command = match async_callback(context.prepare_command) {
            Ok(callback) => callback,
            Err(message) => return NativeCallResult::failure("validation", message, 400),
        };
        let bridge: Arc<dyn ChatContext> = Arc::new(JsChatContextBridge {
            key: key.clone(),
            resolve_profile,
            prepare_turn,
            prepare_command,
        });
        let runtime = current_runtime();
        {
            let mut state = lock_state();
            if state.contexts.contains_key(&key) {
                return NativeCallResult::failure(
                    "validation",
                    format!("Chat context already registered: {key}"),
                    400,
                );
            }
            state.contexts.insert(key.clone(), bridge.clone());
        }
        if let Some(runtime) = runtime {
            if let Err(error) = runtime.chat().register_context(bridge) {
                lock_state().contexts.remove(&key);
                return NativeCallResult::chat::<Value>(Err(error));
            }
        }
        NativeCallResult::value(Value::Null)
    }

    // Operation cancellation ------------------------------------------------

    /// Starts a cancellable chat operation and returns its identifier.
    #[napi]
    pub fn begin_operation(&self) -> String {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let id = format!("chat-op-{}", COUNTER.fetch_add(1, Ordering::Relaxed));
        operations()
            .lock()
            .insert(id.clone(), CancellationToken::new());
        id
    }

    /// Requests cancellation of an active chat operation.
    #[napi]
    pub fn cancel_operation(&self, operation_id: String) -> bool {
        match operations().lock().get(&operation_id) {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    /// Releases a finished operation token.
    #[napi]
    pub fn finish_operation(&self, operation_id: String) {
        operations().lock().remove(&operation_id);
    }

    // Sessions --------------------------------------------------------------

    #[napi]
    pub fn create_session(&self, input_json: String) -> NativeCallResult {
        let input = match decode(&input_json) {
            Ok(input) => input,
            Err(error) => return NativeCallResult::chat::<Value>(Err(error)),
        };
        call(move |chat| chat.create_session(input))
    }

    #[napi]
    pub fn update_session(&self, id: String, patch_json: String, notify: bool) -> NativeCallResult {
        let patch = match decode::<SessionPatch>(&patch_json) {
            Ok(patch) => patch,
            Err(error) => return NativeCallResult::chat::<Value>(Err(error)),
        };
        call(move |chat| chat.update_session(&id, patch, notify))
    }

    #[napi]
    pub fn update_agent_title(&self, id: String, title: String) -> NativeCallResult {
        call(move |chat| chat.update_agent_title(&id, &title).map(|()| Value::Null))
    }

    #[napi]
    pub async fn delete_session(&self, id: String) -> NativeCallResult {
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(chat.delete_session(&id).await.map(|()| Value::Null))
    }

    #[napi]
    pub async fn start_session(&self, id: String) -> NativeCallResult {
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(chat.start_session(&id).await)
    }

    #[napi]
    pub async fn send_prompt(
        &self,
        id: String,
        content_json: String,
        options_json: String,
    ) -> NativeCallResult {
        let content = match decode::<Vec<Value>>(&content_json) {
            Ok(content) => content,
            Err(error) => return NativeCallResult::chat::<Value>(Err(error)),
        };
        let options = match decode::<SendPromptOptions>(&options_json) {
            Ok(options) => options,
            Err(error) => return NativeCallResult::chat::<Value>(Err(error)),
        };
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(
            chat.send_prompt(&id, content, options)
                .await
                .map(|()| Value::Null),
        )
    }

    #[napi]
    pub async fn cancel_session(&self, id: String) -> NativeCallResult {
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(chat.cancel_session(&id).await.map(|()| Value::Null))
    }

    #[napi]
    pub async fn close_session(&self, id: String) -> NativeCallResult {
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(chat.close_session(&id).await.map(|()| Value::Null))
    }

    #[napi]
    pub async fn switch_agent(&self, id: String, agent_id: String) -> NativeCallResult {
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(chat.switch_agent(&id, &agent_id).await)
    }

    #[napi]
    pub async fn enable_execution(&self, id: String, policy: String) -> NativeCallResult {
        let policy = match serde_json::from_value::<PermissionPolicy>(json!(policy)) {
            Ok(policy) => policy,
            Err(error) => {
                return NativeCallResult::chat::<Value>(Err(ChatError::validation(
                    error.to_string(),
                )))
            }
        };
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(
            chat.enable_execution(&id, policy)
                .await
                .map(|()| Value::Null),
        )
    }

    #[napi]
    pub async fn set_model(&self, id: String, model: String) -> NativeCallResult {
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(chat.set_model(&id, &model).await.map(|()| Value::Null))
    }

    #[napi]
    pub async fn set_mode(&self, id: String, mode: String) -> NativeCallResult {
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(chat.set_mode(&id, &mode).await.map(|()| Value::Null))
    }

    #[napi]
    pub async fn set_config_option(
        &self,
        id: String,
        config_id: String,
        value: String,
    ) -> NativeCallResult {
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(
            chat.set_config(&id, &config_id, &value)
                .await
                .map(|()| Value::Null),
        )
    }

    #[napi]
    pub fn answer_permission(
        &self,
        id: String,
        permission_id: String,
        option_id: String,
    ) -> NativeCallResult {
        call(move |chat| {
            chat.answer_permission(&id, &permission_id, &option_id)
                .map(|()| Value::Null)
        })
    }

    #[napi]
    pub fn rejected_restriction_rule(&self, id: String, rule_id: String) -> NativeCallResult {
        call(move |chat| Ok(chat.rejected_restriction_rule(&id, &rule_id)))
    }

    // Authorization and commands -------------------------------------------

    #[napi]
    pub async fn authorize_git_action(
        &self,
        id: String,
        title: String,
        operation_id: String,
    ) -> NativeCallResult {
        let token = match operation_token(&operation_id) {
            Ok(token) => token,
            Err(message) => return NativeCallResult::failure("validation", message, 400),
        };
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(chat.authorize_git_action(&id, &title, token).await)
    }

    #[napi]
    pub async fn check_native_tool(
        &self,
        id: String,
        bearer_token: String,
        input_json: String,
        operation_id: String,
    ) -> NativeCallResult {
        let input = match decode::<Value>(&input_json) {
            Ok(input) => input,
            Err(error) => return NativeCallResult::chat::<Value>(Err(error)),
        };
        let token = match operation_token(&operation_id) {
            Ok(token) => token,
            Err(message) => return NativeCallResult::failure("validation", message, 400),
        };
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(
            chat.check_native_tool(&id, &bearer_token, input, token)
                .await,
        )
    }

    #[napi]
    pub async fn check_native_tool_by_request(
        &self,
        bearer_token: String,
        input_json: String,
        operation_id: String,
    ) -> NativeCallResult {
        let input = match decode::<Value>(&input_json) {
            Ok(input) => input,
            Err(error) => return NativeCallResult::chat::<Value>(Err(error)),
        };
        let token = match operation_token(&operation_id) {
            Ok(token) => token,
            Err(message) => return NativeCallResult::failure("validation", message, 400),
        };
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(
            chat.check_native_tool_by_request(&bearer_token, input, token)
                .await,
        )
    }

    #[napi]
    pub async fn run_session_command(
        &self,
        id: String,
        input_json: String,
        operation_id: String,
    ) -> NativeCallResult {
        let input = match decode::<SessionCommandInput>(&input_json) {
            Ok(input) => input,
            Err(error) => return NativeCallResult::chat::<Value>(Err(error)),
        };
        let token = match operation_token(&operation_id) {
            Ok(token) => token,
            Err(message) => return NativeCallResult::failure("validation", message, 400),
        };
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(chat.run_session_command(&id, input, token).await)
    }

    #[napi]
    pub fn read_session_command_output(&self, id: String, query_json: String) -> NativeCallResult {
        let query = match decode::<CommandLogQuery>(&query_json) {
            Ok(query) => query,
            Err(error) => return NativeCallResult::chat::<Value>(Err(error)),
        };
        call(move |chat| chat.read_session_command_output(&id, query))
    }

    // Snapshots, availability and lifecycle ---------------------------------

    #[napi]
    pub fn snapshot(&self, id: String) -> NativeCallResult {
        call(move |chat| chat.snapshot(&id))
    }

    #[napi]
    pub fn availability(&self, id: String) -> NativeCallResult {
        call(move |chat| chat.availability(&id))
    }

    #[napi]
    pub fn turn_active(&self, id: String) -> bool {
        current_chat().is_some_and(|chat| chat.turn_active(&id))
    }

    #[napi]
    pub fn is_live(&self, id: String) -> bool {
        current_chat().is_some_and(|chat| chat.is_live(&id))
    }

    #[napi]
    pub async fn wait_for_turn_end(&self, id: String) -> NativeCallResult {
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        chat.wait_for_turn_end(&id).await;
        NativeCallResult::value(Value::Null)
    }

    #[napi]
    pub async fn stop_idle_sessions(&self, now_ms: Option<i64>) -> NativeCallResult {
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        chat.stop_idle_sessions(now_ms).await;
        NativeCallResult::value(Value::Null)
    }

    #[napi]
    pub async fn shutdown(&self) -> NativeCallResult {
        let Some(chat) = current_chat() else {
            return chat_failure();
        };
        NativeCallResult::chat(chat.shutdown().await.map(|()| Value::Null))
    }
}

#[cfg(test)]
mod tests {
    use super::compatibility_context_key;
    use plangent_agents::models::AgentSessionRecord;
    use serde_json::{json, Value};

    fn session(role: &str, metadata: Value) -> AgentSessionRecord {
        serde_json::from_value(json!({
            "id": "session-1",
            "project_id": "project-1",
            "task_id": null,
            "step_ids": [],
            "role": role,
            "agent_id": "agent-1",
            "model": "mock",
            "acp_session_id": null,
            "title": "Session",
            "status": "ready",
            "reason": "",
            "policy": "read-only",
            "metadata": metadata,
            "created_at": "",
            "updated_at": "",
            "last_message_at": null
        }))
        .expect("session record")
    }

    #[test]
    fn branch_review_marker_wins_over_mr_private_for_string_and_legacy_boolean() {
        for marker in [json!("review-1"), json!(true)] {
            let record = session(
                "chat",
                json!({ "mr_private": true, "branch_review": marker }),
            );
            assert_eq!(compatibility_context_key(&record), "branch-review");
        }
        let private_only = session("chat", json!({ "mr_private": true }));
        assert_eq!(compatibility_context_key(&private_only), "mr-private");
        let empty_marker = session("chat", json!({ "mr_private": true, "branch_review": "  " }));
        assert_eq!(compatibility_context_key(&empty_marker), "mr-private");
        let declared = session(
            "chat",
            json!({ "mr_private": true, "branch_review": "review-1", "context_key": "chat" }),
        );
        assert_eq!(compatibility_context_key(&declared), "chat");
    }
}
