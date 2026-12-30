//! JavaScript exports of the settings module.
//!
//! `NativeSettings` is a stateless handle to the settings facade of the shared
//! [`crate::runtime::NativeRuntime`]. Synchronous calls decode JSON arguments,
//! delegate to `plangent-settings` and return the public contract JSON in a
//! [`NativeCallResult`]. Agent choices and proxy settings keep the camelCase
//! shapes of the existing server API (`agentId`, `hasPassword`).
//!
//! `agentProxyConnection` and `saveAgentProxy` use the configured native vault
//! unless an external vault passes synchronous callbacks; those callbacks run
//! on the calling Node.js thread without waiting for the event loop.

use napi::Env;
use plangent_builtins::{
    default_instruction_text_by_type, ARCHITECTURE_PROTOCOL, ARCHITECTURE_REVIEW_SKILL_AUTHORING,
    CODE_FIXER_PROTOCOL, PLAN_PROTOCOL_LOCKED, PLAN_REVIEW_SKILL_AUTHORING, QA_PROTOCOL,
    QA_REVIEW_SKILL_AUTHORING, REVIEW_SKILL_AUTHORING,
};
use plangent_settings::models::{
    AgentChoice, AgentChoiceInput, AgentProxySettings, AgentPurpose, CodeReviewSkillSelection,
    ExplicitAgentOverride, FeedbackSettingsScope, LibraryAvailability, LibraryItemFilter,
    LibraryItemType, LibraryScope, MaterialReviewSkillType, PartialGitSettings, ProxyConnection,
    RestrictionRuleInput, RestrictionRuleOverrides, RestrictionScope, SaveFeedbackSettingsInput,
    SavedAgentProxy, SettingsError,
};
use plangent_settings::Settings;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bridge::NativeCallResult;
use crate::integrations::vault::{NativeExternalVaultCallbacks, SyncJsVault};
use crate::runtime::current_runtime;

/// The settings section of the addon.
#[napi(js_name = "NativeSettings")]
#[derive(Default)]
pub struct SettingsModule;

fn validation(message: impl Into<String>) -> SettingsError {
    SettingsError::Validation {
        message: message.into(),
    }
}

fn decode_value(json: &str) -> Result<Value, SettingsError> {
    serde_json::from_str(json).map_err(|error| validation(error.to_string()))
}

fn decode_partial(json: &str) -> Result<PartialGitSettings, SettingsError> {
    if json.trim().is_empty() {
        return Ok(PartialGitSettings::default());
    }
    serde_json::from_str(json).map_err(|error| validation(error.to_string()))
}

fn settings_failure() -> NativeCallResult {
    NativeCallResult::failure("internal", "The settings database is not open", 500)
}

fn call<T: Serialize>(
    work: impl FnOnce(&Settings) -> plangent_settings::SettingsResult<T>,
) -> NativeCallResult {
    match current_runtime() {
        Some(runtime) => NativeCallResult::settings(work(runtime.settings().as_ref())),
        None => settings_failure(),
    }
}

// ---------------------------------------------------------------------------
// Wire DTOs keeping the existing camelCase public shapes

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentChoiceDto {
    agent_id: String,
    model: String,
    effort: String,
}

impl From<AgentChoice> for AgentChoiceDto {
    fn from(choice: AgentChoice) -> Self {
        Self {
            agent_id: choice.agent_id,
            model: choice.model,
            effort: choice.effort,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentProxySettingsDto {
    url: String,
    username: String,
    has_password: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    ca: Option<String>,
}

impl From<AgentProxySettings> for AgentProxySettingsDto {
    fn from(settings: AgentProxySettings) -> Self {
        Self {
            url: settings.url,
            username: settings.username,
            has_password: settings.has_password,
            ca: settings.ca,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct ProxyConnectionDto {
    url: String,
    username: String,
    password: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    ca: Option<String>,
}

impl From<ProxyConnection> for ProxyConnectionDto {
    fn from(connection: ProxyConnection) -> Self {
        Self {
            url: connection.url,
            username: connection.username,
            password: connection.password,
            ca: connection.ca,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct SavedAgentProxyDto {
    settings: AgentProxySettingsDto,
    connection: Option<ProxyConnectionDto>,
}

impl From<SavedAgentProxy> for SavedAgentProxyDto {
    fn from(saved: SavedAgentProxy) -> Self {
        Self {
            settings: saved.settings.into(),
            connection: saved.connection.map(ProxyConnectionDto::from),
        }
    }
}

#[derive(Deserialize, Default)]
struct AgentChoiceInputDto {
    #[serde(default)]
    explicit: Option<String>,
    #[serde(default)]
    saved: Option<String>,
    #[serde(default)]
    purpose: Option<AgentPurpose>,
}

impl From<AgentChoiceInputDto> for AgentChoiceInput {
    fn from(input: AgentChoiceInputDto) -> Self {
        Self {
            explicit: input.explicit,
            saved: input.saved,
            purpose: input.purpose,
        }
    }
}

#[derive(Deserialize)]
struct ExplicitOverrideDto {
    #[serde(default, rename = "agentId", alias = "agent_id")]
    agent_id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
}

impl From<ExplicitOverrideDto> for ExplicitAgentOverride {
    fn from(value: ExplicitOverrideDto) -> Self {
        Self {
            agent_id: value.agent_id,
            model: value.model,
            effort: value.effort,
        }
    }
}

fn decode_choices(json: &str) -> Result<AgentChoiceInput, SettingsError> {
    if json.trim().is_empty() {
        return Ok(AgentChoiceInput::default());
    }
    let parsed: AgentChoiceInputDto =
        serde_json::from_str(json).map_err(|error| validation(error.to_string()))?;
    Ok(parsed.into())
}

fn decode_restriction_scope(scope: &str) -> Result<RestrictionScope, SettingsError> {
    serde_json::from_value(Value::String(scope.to_string()))
        .map_err(|error| validation(error.to_string()))
}

fn decode_feedback_scope(scope: &str) -> Result<FeedbackSettingsScope, SettingsError> {
    FeedbackSettingsScope::parse(scope).ok_or_else(|| validation("Invalid feedback settings scope"))
}

fn parse_feedback_input(json: &str) -> Result<SaveFeedbackSettingsInput, SettingsError> {
    let value: Value = serde_json::from_str(json).map_err(|error| validation(error.to_string()))?;
    plangent_settings::services::feedback_settings::parse_save_feedback_settings_input(&value)
}

fn decode_restriction_input(json: &str) -> Result<RestrictionRuleInput, SettingsError> {
    serde_json::from_str(json).map_err(|error| validation(error.to_string()))
}

fn decode_restriction_overrides(
    json: Option<String>,
) -> Result<Option<RestrictionRuleOverrides>, SettingsError> {
    let Some(text) = json else {
        return Ok(None);
    };
    if text.trim().is_empty() || text.trim() == "null" {
        return Ok(None);
    }
    let parsed: RestrictionRuleOverrides =
        serde_json::from_str(&text).map_err(|error| validation(error.to_string()))?;
    Ok(Some(parsed))
}

fn decode_explicit(json: Option<String>) -> Result<Option<ExplicitAgentOverride>, SettingsError> {
    let Some(text) = json else {
        return Ok(None);
    };
    if text.trim().is_empty() || text.trim() == "null" {
        return Ok(None);
    }
    let parsed: ExplicitOverrideDto =
        serde_json::from_str(&text).map_err(|error| validation(error.to_string()))?;
    Ok(Some(parsed.into()))
}

fn decode_item_type(value: &str) -> Result<LibraryItemType, SettingsError> {
    LibraryItemType::parse(value)
        .ok_or_else(|| validation(format!("Invalid library item type: {value}")))
}

fn decode_optional_item_type(
    value: Option<String>,
) -> Result<Option<LibraryItemType>, SettingsError> {
    match value.as_deref() {
        None | Some("") => Ok(None),
        Some(value) => decode_item_type(value).map(Some),
    }
}

fn decode_scope(value: &str) -> Result<LibraryScope, SettingsError> {
    LibraryScope::parse(value).ok_or_else(|| validation(format!("Invalid library scope: {value}")))
}

fn decode_library_filter(json: &str) -> Result<LibraryItemFilter, SettingsError> {
    if json.trim().is_empty() {
        return Ok(LibraryItemFilter::default());
    }
    serde_json::from_str(json).map_err(|error| validation(error.to_string()))
}

fn decode_library_availability(json: &str) -> Result<LibraryAvailability, SettingsError> {
    serde_json::from_str(json).map_err(|error| validation(error.to_string()))
}

fn decode_code_review_selection(json: &str) -> Result<CodeReviewSkillSelection, SettingsError> {
    if json.trim().is_empty() {
        return Ok(CodeReviewSkillSelection::Default);
    }
    serde_json::from_str(json).map_err(|error| validation(error.to_string()))
}

fn decode_material_review_type(value: &str) -> Result<MaterialReviewSkillType, SettingsError> {
    serde_json::from_value(Value::String(value.to_string()))
        .map_err(|error| validation(error.to_string()))
}

#[napi]
impl SettingsModule {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self
    }

    // Agent catalog and presets ---------------------------------------------

    #[napi]
    pub fn agent_presets(&self) -> NativeCallResult {
        NativeCallResult::settings_json(&Settings::agent_presets())
    }

    #[napi]
    pub fn initialize_agent_presets(&self) -> NativeCallResult {
        call(|settings| settings.initialize_agent_presets().map(|()| Value::Null))
    }

    #[napi]
    pub fn list_agents(&self, active_only: bool) -> NativeCallResult {
        call(move |settings| settings.list_agents(active_only))
    }

    #[napi]
    pub fn list_all_agents(&self) -> NativeCallResult {
        call(|settings| settings.list_all_agents())
    }

    #[napi]
    pub fn get_agent(&self, id: String) -> NativeCallResult {
        call(move |settings| settings.get_agent(&id))
    }

    // Instruction library ---------------------------------------------------

    #[napi]
    pub fn default_instruction_text(&self, item_type: String) -> NativeCallResult {
        match default_instruction_text_by_type(&item_type) {
            Some(text) => NativeCallResult::settings_json(&text),
            None => NativeCallResult::settings_error(validation(format!(
                "Invalid instruction type: {item_type}"
            ))),
        }
    }

    #[napi]
    pub fn builtin_protocol(&self, name: String) -> NativeCallResult {
        match name.as_str() {
            "plan-protocol-locked" => NativeCallResult::settings_json(&PLAN_PROTOCOL_LOCKED),
            "code-fixer-protocol" => NativeCallResult::settings_json(&CODE_FIXER_PROTOCOL),
            "review-skill-authoring" => NativeCallResult::settings_json(&REVIEW_SKILL_AUTHORING),
            "plan-review-skill-authoring" => {
                NativeCallResult::settings_json(&PLAN_REVIEW_SKILL_AUTHORING)
            }
            "architecture-protocol" => NativeCallResult::settings_json(&ARCHITECTURE_PROTOCOL),
            "qa-protocol" => NativeCallResult::settings_json(&QA_PROTOCOL),
            "architecture-review-skill-authoring" => {
                NativeCallResult::settings_json(&ARCHITECTURE_REVIEW_SKILL_AUTHORING)
            }
            "qa-review-skill-authoring" => {
                NativeCallResult::settings_json(&QA_REVIEW_SKILL_AUTHORING)
            }
            _ => NativeCallResult::failure(
                "validation",
                format!("Unknown built-in protocol: {name}"),
                400,
            ),
        }
    }

    #[napi]
    pub fn list_library_items(&self, filter_json: String) -> NativeCallResult {
        let filter = match decode_library_filter(&filter_json) {
            Ok(filter) => filter,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| settings.list_library_items(filter))
    }

    #[napi]
    pub fn get_library_item(&self, id: String) -> NativeCallResult {
        call(move |settings| settings.get_library_item(&id))
    }

    #[napi]
    pub fn library_items_for(
        &self,
        project_id: String,
        item_type: Option<String>,
    ) -> NativeCallResult {
        let item_type = match decode_optional_item_type(item_type) {
            Ok(item_type) => item_type,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| settings.library_items_for(&project_id, item_type))
    }

    #[napi]
    pub fn resolve_instruction_text(
        &self,
        item_type: String,
        project_id: Option<String>,
    ) -> NativeCallResult {
        let item_type = match decode_item_type(&item_type) {
            Ok(item_type) => item_type,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| settings.resolve_instruction_text(item_type, project_id.as_deref()))
    }

    #[napi]
    pub fn instruction_text_state(
        &self,
        item_type: String,
        scope: String,
        project_id: Option<String>,
    ) -> NativeCallResult {
        let item_type = match decode_item_type(&item_type) {
            Ok(item_type) => item_type,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        let scope = match decode_scope(&scope) {
            Ok(scope) => scope,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| {
            settings.instruction_text_state(item_type, scope, project_id.as_deref())
        })
    }

    #[napi]
    pub fn list_review_skills(&self, item_type: String, project_id: String) -> NativeCallResult {
        let item_type = match decode_item_type(&item_type) {
            Ok(item_type) => item_type,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| settings.list_review_skills(item_type, &project_id))
    }

    #[napi]
    pub fn resolve_code_review_skill(
        &self,
        project_id: String,
        selection_json: String,
    ) -> NativeCallResult {
        let selection = match decode_code_review_selection(&selection_json) {
            Ok(selection) => selection,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| settings.resolve_code_review_skill(&project_id, selection))
    }

    #[napi]
    pub fn resolve_material_review_skill(
        &self,
        item_type: String,
        project_id: String,
        skill_id: Option<String>,
    ) -> NativeCallResult {
        let item_type = match decode_material_review_type(&item_type) {
            Ok(item_type) => item_type,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| {
            settings.resolve_material_review_skill(item_type, &project_id, skill_id.as_deref())
        })
    }

    #[napi]
    pub fn validate_library_availability(&self, input_json: String) -> NativeCallResult {
        let input = match decode_library_availability(&input_json) {
            Ok(input) => input,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| settings.validate_library_availability(input))
    }

    // General app settings --------------------------------------------------

    #[napi]
    pub fn read_setting(&self, key: String) -> NativeCallResult {
        call(move |settings| settings.read_setting(&key))
    }

    #[napi]
    pub fn write_setting(&self, key: String, value: String) -> NativeCallResult {
        call(move |settings| settings.write_setting(&key, &value).map(|()| Value::Null))
    }

    // Feedback settings -----------------------------------------------------

    #[napi]
    pub fn get_feedback_settings(
        &self,
        scope: String,
        scope_id: Option<String>,
    ) -> NativeCallResult {
        let scope = match decode_feedback_scope(&scope) {
            Ok(scope) => scope,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| settings.get_feedback_settings(scope, scope_id.as_deref()))
    }

    #[napi]
    pub fn save_feedback_settings(
        &self,
        scope: String,
        scope_id: Option<String>,
        input_json: String,
    ) -> NativeCallResult {
        let scope = match decode_feedback_scope(&scope) {
            Ok(scope) => scope,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        let input = match parse_feedback_input(&input_json) {
            Ok(input) => input,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| settings.save_feedback_settings(scope, scope_id.as_deref(), input))
    }

    // Agent restriction rules ----------------------------------------------

    #[napi]
    pub fn list_restriction_rules(
        &self,
        scope: String,
        target_id: Option<String>,
    ) -> NativeCallResult {
        let scope = match decode_restriction_scope(&scope) {
            Ok(scope) => scope,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| settings.list_restriction_rules(scope, target_id.as_deref()))
    }

    #[napi]
    pub fn effective_restriction_rules(&self, project_id: String) -> NativeCallResult {
        call(move |settings| settings.effective_restriction_rules(&project_id))
    }

    #[napi]
    pub fn create_restriction_rule(&self, input_json: String) -> NativeCallResult {
        let input = match decode_restriction_input(&input_json) {
            Ok(input) => input,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| settings.create_restriction_rule(input))
    }

    #[napi]
    pub fn update_restriction_rule(&self, id: String, input_json: String) -> NativeCallResult {
        let input = match decode_restriction_input(&input_json) {
            Ok(input) => input,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| settings.update_restriction_rule(&id, input))
    }

    #[napi]
    pub fn delete_restriction_rule(&self, id: String) -> NativeCallResult {
        call(move |settings| settings.delete_restriction_rule(&id).map(|()| Value::Null))
    }

    #[napi]
    pub fn set_restriction_rule_excluded(
        &self,
        rule_id: String,
        project_id: String,
        excluded: bool,
    ) -> NativeCallResult {
        call(move |settings| {
            settings.set_restriction_rule_excluded(&rule_id, &project_id, excluded)
        })
    }

    #[napi]
    pub fn detach_restriction_rule(
        &self,
        rule_id: String,
        project_id: String,
        overrides_json: Option<String>,
    ) -> NativeCallResult {
        let overrides = match decode_restriction_overrides(overrides_json) {
            Ok(overrides) => overrides,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| settings.detach_restriction_rule(&rule_id, &project_id, overrides))
    }

    // Hierarchical Git settings ---------------------------------------------

    #[napi]
    pub fn global_git_settings(&self) -> NativeCallResult {
        call(|settings| settings.global_git_settings())
    }

    #[napi]
    pub fn save_global_git_settings(&self, value_json: String) -> NativeCallResult {
        let value = match decode_value(&value_json) {
            Ok(value) => value,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| settings.save_global_git_settings(&value))
    }

    #[napi]
    pub fn effective_git_settings(&self, project_id: String) -> NativeCallResult {
        call(move |settings| settings.effective_git_settings(&project_id))
    }

    #[napi]
    pub fn validate_git_settings(&self, value_json: String) -> NativeCallResult {
        let value = match decode_value(&value_json) {
            Ok(value) => value,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        NativeCallResult::settings(Settings::validate_git_settings(&value))
    }

    #[napi]
    pub fn resolve_git_settings(
        &self,
        group_json: String,
        project_json: String,
        global_json: String,
    ) -> NativeCallResult {
        let group = match decode_partial(&group_json) {
            Ok(value) => value,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        let project = match decode_partial(&project_json) {
            Ok(value) => value,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        let global = match decode_partial(&global_json) {
            Ok(value) => value,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        NativeCallResult::settings_json(&Settings::resolve_git_settings(&group, &project, &global))
    }

    #[napi]
    pub fn without_project_only(&self, settings_json: String) -> NativeCallResult {
        let settings = match decode_partial(&settings_json) {
            Ok(value) => value,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        NativeCallResult::settings_json(&Settings::without_project_only(&settings))
    }

    #[napi]
    pub fn parse_port_setting(&self, entry: String) -> NativeCallResult {
        NativeCallResult::settings(Settings::parse_port_setting(&entry))
    }

    // Agent selection by role ----------------------------------------------

    #[napi]
    pub fn resolve_agent_choice(
        &self,
        project_id: String,
        choices_json: String,
    ) -> NativeCallResult {
        let choices = match decode_choices(&choices_json) {
            Ok(choices) => choices,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| {
            settings
                .resolve_agent_choice(&project_id, choices)
                .map(AgentChoiceDto::from)
        })
    }

    #[napi]
    pub fn git_agent(&self, project_id: String) -> NativeCallResult {
        call(move |settings| settings.git_agent(&project_id).map(AgentChoiceDto::from))
    }

    #[napi]
    pub fn review_agent(
        &self,
        project_id: String,
        explicit_json: Option<String>,
    ) -> NativeCallResult {
        let explicit = match decode_explicit(explicit_json) {
            Ok(explicit) => explicit,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| {
            settings
                .review_agent(&project_id, explicit)
                .map(AgentChoiceDto::from)
        })
    }

    #[napi]
    pub fn fixer_agent(
        &self,
        project_id: String,
        explicit_json: Option<String>,
    ) -> NativeCallResult {
        let explicit = match decode_explicit(explicit_json) {
            Ok(explicit) => explicit,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| {
            settings
                .fixer_agent(&project_id, explicit)
                .map(AgentChoiceDto::from)
        })
    }

    #[napi]
    pub fn conflict_agent(&self, project_id: String) -> NativeCallResult {
        call(move |settings| {
            settings
                .conflict_agent(&project_id)
                .map(AgentChoiceDto::from)
        })
    }

    #[napi]
    pub fn orchestrator_agent(
        &self,
        project_id: String,
        explicit_json: Option<String>,
    ) -> NativeCallResult {
        let explicit = match decode_explicit(explicit_json) {
            Ok(explicit) => explicit,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| {
            settings
                .orchestrator_agent(&project_id, explicit)
                .map(AgentChoiceDto::from)
        })
    }

    #[napi]
    pub fn queue_agent(
        &self,
        project_id: String,
        explicit_json: Option<String>,
    ) -> NativeCallResult {
        let explicit = match decode_explicit(explicit_json) {
            Ok(explicit) => explicit,
            Err(error) => return NativeCallResult::settings_error(error),
        };
        call(move |settings| {
            settings
                .queue_agent(&project_id, explicit)
                .map(AgentChoiceDto::from)
        })
    }

    // Agent proxy -----------------------------------------------------------

    #[napi]
    pub fn agent_proxy_settings(&self) -> NativeCallResult {
        call(|settings| {
            settings
                .agent_proxy_settings()
                .map(AgentProxySettingsDto::from)
        })
    }

    #[napi]
    pub fn agent_proxy_connection(
        &self,
        env: Env,
        sync_callbacks: Option<NativeExternalVaultCallbacks>,
    ) -> NativeCallResult {
        let runtime = match current_runtime() {
            Some(runtime) => runtime,
            None => return settings_failure(),
        };
        let settings = runtime.settings();
        match sync_callbacks {
            Some(callbacks) => match SyncJsVault::new(callbacks, env) {
                Ok(vault) => NativeCallResult::settings(
                    settings
                        .agent_proxy_connection_with(&vault)
                        .map(ProxyConnectionDto::from),
                ),
                Err(message) => NativeCallResult::failure("validation", message, 400),
            },
            None if runtime.external_vault() => vault_required(),
            None => NativeCallResult::settings(
                settings
                    .agent_proxy_connection()
                    .map(ProxyConnectionDto::from),
            ),
        }
    }
}

fn vault_required() -> NativeCallResult {
    NativeCallResult::failure(
        "vault_unavailable",
        "External secret vault callbacks are required",
        503,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn agent_choice_uses_the_camel_case_public_shape() {
        let value = serde_json::to_value(AgentChoiceDto::from(AgentChoice {
            agent_id: "agent".into(),
            model: "model".into(),
            effort: "high".into(),
        }))
        .expect("serialize");
        assert_eq!(
            value,
            json!({ "agentId": "agent", "model": "model", "effort": "high" })
        );
    }

    #[test]
    fn proxy_dtos_omit_missing_ca_and_expose_has_password() {
        let settings = serde_json::to_value(AgentProxySettingsDto::from(AgentProxySettings {
            url: "http://proxy.example:3128".into(),
            username: "alice".into(),
            has_password: true,
            ca: None,
        }))
        .expect("serialize settings");
        assert_eq!(
            settings,
            json!({
                "url": "http://proxy.example:3128",
                "username": "alice",
                "hasPassword": true
            })
        );

        let saved = serde_json::to_value(SavedAgentProxyDto::from(SavedAgentProxy {
            settings: AgentProxySettings {
                url: String::new(),
                username: String::new(),
                has_password: false,
                ca: None,
            },
            connection: Some(ProxyConnection {
                url: "https://proxy.example:443".into(),
                username: "bob".into(),
                password: "secret".into(),
                ca: Some("certificate".into()),
            }),
        }))
        .expect("serialize saved");
        assert_eq!(
            saved["settings"],
            json!({ "url": "", "username": "", "hasPassword": false })
        );
        assert_eq!(
            saved["connection"],
            json!({
                "url": "https://proxy.example:443",
                "username": "bob",
                "password": "secret",
                "ca": "certificate"
            })
        );
        assert!(saved["settings"].get("ca").is_none());
        assert!(saved["connection"].get("ca").is_some());
    }

    #[test]
    fn choice_inputs_and_explicit_overrides_decode_from_public_json() {
        let choices =
            decode_choices(r#"{"explicit":"explicit","saved":"saved","purpose":"review"}"#)
                .expect("choices");
        assert_eq!(choices.explicit.as_deref(), Some("explicit"));
        assert_eq!(choices.saved.as_deref(), Some("saved"));
        assert_eq!(choices.purpose, Some(AgentPurpose::Review));
        assert_eq!(
            decode_choices(r#"{"purpose":"fixer"}"#)
                .expect("fixer purpose")
                .purpose,
            Some(AgentPurpose::Fixer)
        );
        assert_eq!(
            decode_choices(r#"{"purpose":"queue"}"#)
                .expect("queue purpose")
                .purpose,
            Some(AgentPurpose::Queue)
        );
        assert_eq!(
            decode_choices("").expect("defaults"),
            AgentChoiceInput::default()
        );
        assert!(decode_choices(r#"{"purpose":"unknown"}"#).is_err());

        let explicit = decode_explicit(Some(
            r#"{"agentId":"agent","model":"m","effort":"low"}"#.into(),
        ))
        .expect("explicit")
        .expect("override");
        assert_eq!(explicit.agent_id.as_deref(), Some("agent"));
        assert_eq!(explicit.model.as_deref(), Some("m"));
        assert_eq!(explicit.effort.as_deref(), Some("low"));
        let snake = decode_explicit(Some(r#"{"agent_id":"agent"}"#.into()))
            .expect("snake explicit")
            .expect("override");
        assert_eq!(snake.agent_id.as_deref(), Some("agent"));
        assert!(decode_explicit(None).expect("none").is_none());
        assert!(decode_explicit(Some("null".into()))
            .expect("null")
            .is_none());
        assert!(decode_explicit(Some("{bad".into())).is_err());
    }

    #[test]
    fn restriction_inputs_and_partial_overrides_decode_from_public_json() {
        assert_eq!(
            decode_restriction_scope("project").expect("scope"),
            RestrictionScope::Project
        );
        assert!(decode_restriction_scope("unknown").is_err());

        let input = decode_restriction_input(
            r#"{
                "scope": "global",
                "target_id": null,
                "kind": "command",
                "pattern": "rm -rf",
                "match_mode": "substring",
                "action": "ask",
                "enabled": true,
                "title": "Dangerous",
                "description": ""
            }"#,
        )
        .expect("restriction input");
        assert_eq!(input.pattern, "rm -rf");

        let overrides = decode_restriction_overrides(Some(r#"{"action":"deny"}"#.into()))
            .expect("overrides")
            .expect("present overrides");
        assert_eq!(
            overrides.action,
            Some(plangent_settings::models::RestrictionAction::Deny)
        );
        assert_eq!(overrides.kind, None);
        assert!(decode_restriction_overrides(None)
            .expect("missing overrides")
            .is_none());
        assert!(decode_restriction_overrides(Some("null".into()))
            .expect("null overrides")
            .is_none());
        assert!(decode_restriction_overrides(Some("{bad".into())).is_err());
    }

    #[test]
    fn static_git_helpers_do_not_require_an_open_runtime() {
        let module = SettingsModule::new();
        let parsed = module.validate_git_settings(r#"{"auto_review":true}"#.into());
        assert!(
            parsed.ok,
            "validate failed: {:?}",
            parsed.error.map(|e| e.message)
        );
        assert_eq!(parsed.json.as_deref(), Some(r#"{"auto_review":true}"#));

        let resolved = module.resolve_git_settings(
            r#"{"auto_review":true}"#.into(),
            r#"{"auto_review":false}"#.into(),
            "{}".into(),
        );
        assert!(resolved.ok);
        let value: Value =
            serde_json::from_str(resolved.json.as_deref().expect("json")).expect("json value");
        assert_eq!(value["values"]["auto_review"], json!(false));
        assert_eq!(value["sources"]["auto_review"], json!("project"));

        let filtered =
            module.without_project_only(r#"{"base_branch":"main","auto_review":true}"#.into());
        assert_eq!(filtered.json.as_deref(), Some(r#"{"auto_review":true}"#));

        let port = module.parse_port_setting("PORT=3000".into());
        assert_eq!(port.json.as_deref(), Some(r#"{"name":"PORT","port":3000}"#));
        let invalid = module.parse_port_setting("PORT=0".into());
        assert!(!invalid.ok);
        assert_eq!(invalid.error.expect("error").code, "validation");
    }
}
