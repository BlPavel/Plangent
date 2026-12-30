//! JavaScript exports of the Assistant domain module.
//!
//! `NativeAssistant` is a stateless handle to the Level 2 `plangent-assistant`
//! facade owned by the shared runtime. The only process-wide state is the
//! boundary [`McpConfigProvider`] callback installed by Node.js, which supplies
//! session-scoped MCP servers to the native Assistant chat context.

use std::sync::{Arc, OnceLock, RwLock};

use napi::bindgen_prelude::Function;
use napi::Env;
use plangent_agents::AgentSessionRecord;
use plangent_assistant::{
    Assistant, AssistantError, AssistantResult, CreateAssistantSessionInput,
    CreateSettingsProposalInput, McpConfigProvider, SettingsProposalScope,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

use crate::bridge::NativeCallResult;
use crate::chat::SyncJsCallback;
use crate::runtime::current_runtime;

/// Process-wide MCP configuration callback.
fn mcp_callback_cell() -> &'static RwLock<Option<SyncJsCallback<String>>> {
    static CALLBACK: OnceLock<RwLock<Option<SyncJsCallback<String>>>> = OnceLock::new();
    CALLBACK.get_or_init(|| RwLock::new(None))
}

struct JsMcpConfigProvider;

impl McpConfigProvider for JsMcpConfigProvider {
    fn session_mcp_servers(&self, session: &AgentSessionRecord, http: bool) -> Vec<Value> {
        let payload = match serde_json::to_string(&json!({
            "session": session,
            "http": http,
        })) {
            Ok(payload) => payload,
            Err(_) => return Vec::new(),
        };
        let guard = mcp_callback_cell()
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(callback) = guard.as_ref() else {
            return Vec::new();
        };
        match callback.call(payload) {
            Ok(response) => serde_json::from_str::<Vec<Value>>(&response).unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }
}

/// Process-wide [`McpConfigProvider`] shared by every rebuilt runtime.
pub(crate) fn mcp_provider() -> Arc<dyn McpConfigProvider> {
    Arc::new(JsMcpConfigProvider)
}

/// Callback configuration passed to `NativeAssistant.configure`.
#[napi(object)]
pub struct NativeAssistantConfigure {
    /// Receives `{ session, http }` JSON and returns the MCP servers JSON array.
    pub mcp_config: Function<'static, String, String>,
}

fn assistant_failure() -> NativeCallResult {
    NativeCallResult::failure("internal", "The assistant runtime is not open", 500)
}

fn current_assistant() -> Option<Arc<Assistant>> {
    current_runtime().map(|runtime| runtime.assistant())
}

fn decode<T: DeserializeOwned>(json: &str) -> AssistantResult<T> {
    serde_json::from_str(json).map_err(|error| AssistantError::validation(error.to_string()))
}

fn call<T: Serialize>(work: impl FnOnce(&Assistant) -> AssistantResult<T>) -> NativeCallResult {
    match current_assistant() {
        Some(assistant) => NativeCallResult::assistant(work(assistant.as_ref())),
        None => assistant_failure(),
    }
}

/// The Assistant section of the addon.
#[napi(js_name = "NativeAssistant")]
#[derive(Default)]
pub struct AssistantModule;

#[napi]
impl AssistantModule {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self
    }

    /// Installs the process-wide MCP configuration provider callback.
    #[napi]
    pub fn configure(&self, env: Env, options: NativeAssistantConfigure) -> NativeCallResult {
        let callback = match SyncJsCallback::<String>::new(options.mcp_config, env) {
            Ok(callback) => callback,
            Err(message) => return NativeCallResult::failure("validation", message, 400),
        };
        *mcp_callback_cell()
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(callback);
        NativeCallResult::value(Value::Null)
    }

    // Sessions ---------------------------------------------------------------

    #[napi]
    pub fn list_sessions(&self) -> NativeCallResult {
        call(|assistant| assistant.list_sessions())
    }

    #[napi]
    pub fn create_session(&self, input_json: String) -> NativeCallResult {
        let input = match decode::<CreateAssistantSessionInput>(&input_json) {
            Ok(input) => input,
            Err(error) => return NativeCallResult::assistant::<Value>(Err(error)),
        };
        call(move |assistant| assistant.create_session(input))
    }

    // Help -------------------------------------------------------------------

    #[napi]
    pub fn list_help_topics(&self) -> NativeCallResult {
        call(|assistant| assistant.list_help_topics())
    }

    #[napi]
    pub fn read_help_topic(&self, topic: String) -> NativeCallResult {
        call(move |assistant| assistant.read_help_topic(&topic))
    }

    // Inspection -------------------------------------------------------------

    #[napi]
    pub fn get_overview(&self) -> NativeCallResult {
        call(|assistant| assistant.get_overview())
    }

    #[napi]
    pub fn get_target_settings(
        &self,
        scope: String,
        target_id: Option<String>,
    ) -> NativeCallResult {
        let Some(scope) = SettingsProposalScope::parse(&scope) else {
            return NativeCallResult::assistant::<Value>(Err(AssistantError::validation(format!(
                "Unknown scope: {scope}"
            ))));
        };
        call(move |assistant| assistant.get_target_settings(scope, target_id.as_deref()))
    }

    // Proposals --------------------------------------------------------------

    #[napi]
    pub fn list_proposals(&self, session_id: Option<String>) -> NativeCallResult {
        call(move |assistant| assistant.list_proposals(session_id.as_deref()))
    }

    #[napi]
    pub fn create_proposal(&self, session_id: String, input_json: String) -> NativeCallResult {
        let input = match decode::<CreateSettingsProposalInput>(&input_json) {
            Ok(input) => input,
            Err(error) => return NativeCallResult::assistant::<Value>(Err(error)),
        };
        call(move |assistant| assistant.create_proposal(&session_id, input))
    }

    #[napi]
    pub fn reject_proposal(&self, id: String) -> NativeCallResult {
        call(move |assistant| assistant.reject_proposal(&id))
    }
}
