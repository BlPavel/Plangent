//! Feedback («Замечания») settings: validation, inheritance and storage.
//!
//! Settings live in `app_settings` under `feedback_settings` (global) and
//! `feedback_settings:<scopeId>` (group or project). The service owns the
//! `project → group → global → default` chain, patch validation and reset
//! semantics, and exposes transaction-only helpers operating strictly on the
//! supplied `SqliteTransaction`.

use std::collections::BTreeMap;

use plangent_platform::db::sqlite::SqliteTransaction;
use serde_json::Value;

use crate::models::{
    FeedbackAgentSelection, FeedbackSettingKey, FeedbackSettingSource, FeedbackSettings,
    FeedbackSettingsPatch, FeedbackSettingsScope, FeedbackSettingsState, SaveFeedbackSettingsInput,
    SettingsError, SettingsResult,
};
use crate::repositories::SettingsRepository;

/// Prefix of the feedback settings keys in `app_settings`.
pub const FEEDBACK_SETTINGS_KEY_PREFIX: &str = "feedback_settings";

fn validation(message: impl Into<String>) -> SettingsError {
    SettingsError::Validation {
        message: message.into(),
    }
}

fn not_found(message: impl Into<String>) -> SettingsError {
    SettingsError::NotFound {
        message: message.into(),
    }
}

fn assert_scope(scope: FeedbackSettingsScope, scope_id: Option<&str>) -> SettingsResult<()> {
    if scope != FeedbackSettingsScope::Global {
        match scope_id {
            Some(id) if !id.trim().is_empty() => {}
            _ => {
                return Err(validation(
                    "scopeId is required for scoped feedback settings",
                ))
            }
        }
    }
    Ok(())
}

/// `app_settings` key of one feedback settings level.
pub fn feedback_settings_key(
    scope: FeedbackSettingsScope,
    scope_id: Option<&str>,
) -> SettingsResult<String> {
    assert_scope(scope, scope_id)?;
    Ok(match scope {
        FeedbackSettingsScope::Global => FEEDBACK_SETTINGS_KEY_PREFIX.to_string(),
        FeedbackSettingsScope::Group | FeedbackSettingsScope::Project => {
            format!(
                "{FEEDBACK_SETTINGS_KEY_PREFIX}:{}",
                scope_id.unwrap_or_default()
            )
        }
    })
}

fn json_integer(value: &Value) -> Option<i64> {
    if let Some(integer) = value.as_i64() {
        return Some(integer);
    }
    let float = value.as_f64()?;
    if float.is_finite() && float.fract() == 0.0 && float >= i64::MIN as f64 {
        Some(float as i64)
    } else {
        None
    }
}

fn parse_agent_selection_strict(
    key: &str,
    value: &Value,
) -> SettingsResult<Option<FeedbackAgentSelection>> {
    if value.is_null() {
        return Ok(None);
    }
    let Some(selection) = value.as_object() else {
        return Err(validation(format!(
            "{key} must be an agent selection or null"
        )));
    };
    for field in selection.keys() {
        if field != "agent_id" && field != "model" && field != "effort" {
            return Err(validation(format!("Unknown field {field} in {key}")));
        }
    }
    let agent_id = match selection.get("agent_id") {
        Some(Value::String(text)) if !text.trim().is_empty() => text.clone(),
        _ => {
            return Err(validation(format!(
                "{key}.agent_id must be a non-empty string"
            )))
        }
    };
    let model = match selection.get("model") {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err(validation(format!("{key}.model must be a string"))),
    };
    let effort = match selection.get("effort") {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err(validation(format!("{key}.effort must be a string"))),
    };
    Ok(Some(FeedbackAgentSelection {
        agent_id,
        model,
        effort,
    }))
}

/// Parses and validates the structure of a stored settings patch from JSON.
///
/// Unrecognized or corrupt fields are ignored so legacy/corrupt rows never
/// break reads, matching the tolerant stored-data contract.
pub fn parse_stored_feedback_settings(raw: &str) -> FeedbackSettingsPatch {
    let Ok(Value::Object(object)) = serde_json::from_str::<Value>(raw) else {
        return FeedbackSettingsPatch::default();
    };
    let mut patch = FeedbackSettingsPatch::default();
    if let Some(value) = object.get("capture_enabled").and_then(Value::as_bool) {
        patch.capture_enabled = Some(value);
    }
    if let Some(value) = object.get("min_sample_tasks").and_then(json_integer) {
        if value >= 1 {
            patch.min_sample_tasks = Some(value);
        }
    }
    if let Some(value) = object.get("raw_buffer_days").and_then(json_integer) {
        if value >= 0 {
            patch.raw_buffer_days = Some(value);
        }
    }
    for (key, set) in [
        (
            "extractor_agent",
            &mut patch.extractor_agent as &mut Option<Option<FeedbackAgentSelection>>,
        ),
        ("analyzer_agent", &mut patch.analyzer_agent),
    ] {
        let Some(value) = object.get(key) else {
            continue;
        };
        if value.is_null() {
            *set = Some(None);
            continue;
        }
        let Some(selection) = value.as_object() else {
            continue;
        };
        let Some(Value::String(agent_id)) = selection.get("agent_id") else {
            continue;
        };
        if agent_id.trim().is_empty() {
            continue;
        }
        let model = selection
            .get("model")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let effort = selection
            .get("effort")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        *set = Some(Some(FeedbackAgentSelection {
            agent_id: agent_id.clone(),
            model,
            effort,
        }));
    }
    patch
}

/// Parses a feedback settings patch from a JSON value with strict validation.
pub fn parse_feedback_settings_patch(value: &Value) -> SettingsResult<FeedbackSettingsPatch> {
    let Some(object) = value.as_object() else {
        return Err(validation("settings must be an object"));
    };
    for key in object.keys() {
        if FeedbackSettingKey::parse(key).is_none() {
            return Err(validation(format!("Unknown feedback setting: {key}")));
        }
    }
    let mut patch = FeedbackSettingsPatch::default();
    if let Some(value) = object.get("capture_enabled") {
        patch.capture_enabled = Some(
            value
                .as_bool()
                .ok_or_else(|| validation("capture_enabled must be a boolean"))?,
        );
    }
    if let Some(value) = object.get("min_sample_tasks") {
        let Some(number) = json_integer(value).filter(|value| *value >= 1) else {
            return Err(validation("min_sample_tasks must be an integer >= 1"));
        };
        patch.min_sample_tasks = Some(number);
    }
    if let Some(value) = object.get("raw_buffer_days") {
        let Some(number) = json_integer(value).filter(|value| *value >= 0) else {
            return Err(validation("raw_buffer_days must be an integer >= 0"));
        };
        patch.raw_buffer_days = Some(number);
    }
    if let Some(value) = object.get("extractor_agent") {
        patch.extractor_agent = Some(parse_agent_selection_strict("extractor_agent", value)?);
    }
    if let Some(value) = object.get("analyzer_agent") {
        patch.analyzer_agent = Some(parse_agent_selection_strict("analyzer_agent", value)?);
    }
    Ok(patch)
}

fn parse_reset_value(value: Option<&Value>) -> SettingsResult<Vec<FeedbackSettingKey>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Some(items) = value.as_array() else {
        return Err(validation("reset must be an array"));
    };
    let mut reset = Vec::with_capacity(items.len());
    for item in items {
        let key = item
            .as_str()
            .and_then(FeedbackSettingKey::parse)
            .ok_or_else(|| {
                let rendered = match item {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                validation(format!("Unknown feedback setting: {rendered}"))
            })?;
        reset.push(key);
    }
    Ok(reset)
}

/// Parses the request body of a feedback settings save.
pub fn parse_save_feedback_settings_input(
    value: &Value,
) -> SettingsResult<SaveFeedbackSettingsInput> {
    let Some(object) = value.as_object() else {
        return Err(validation("Invalid feedback settings payload"));
    };
    let reset = parse_reset_value(object.get("reset"))?;
    let settings = match object.get("settings") {
        Some(value) => Some(parse_feedback_settings_patch(value)?),
        None => None,
    };
    Ok(SaveFeedbackSettingsInput { settings, reset })
}

/// Resolves the `project → group → global → default` chain for preloaded
/// levels.
pub fn resolve_feedback_settings_state(
    scope: FeedbackSettingsScope,
    project: &FeedbackSettingsPatch,
    group: &FeedbackSettingsPatch,
    global: &FeedbackSettingsPatch,
) -> FeedbackSettingsState {
    fn resolve_field<T: Clone>(
        scope: FeedbackSettingsScope,
        key: FeedbackSettingKey,
        from: impl Fn(&FeedbackSettingsPatch) -> Option<T>,
        default: T,
        levels: (
            &FeedbackSettingsPatch,
            &FeedbackSettingsPatch,
            &FeedbackSettingsPatch,
        ),
        sources: &mut BTreeMap<String, FeedbackSettingSource>,
    ) -> T {
        let (project, group, global) = levels;
        match scope {
            FeedbackSettingsScope::Project => {
                if let Some(value) = from(project) {
                    sources.insert(key.as_str().to_string(), FeedbackSettingSource::Own);
                    return value;
                }
                if let Some(value) = from(group) {
                    sources.insert(key.as_str().to_string(), FeedbackSettingSource::Group);
                    return value;
                }
            }
            FeedbackSettingsScope::Group => {
                if let Some(value) = from(group) {
                    sources.insert(key.as_str().to_string(), FeedbackSettingSource::Own);
                    return value;
                }
            }
            FeedbackSettingsScope::Global => {
                if let Some(value) = from(global) {
                    sources.insert(key.as_str().to_string(), FeedbackSettingSource::Own);
                    return value;
                }
            }
        }
        if scope != FeedbackSettingsScope::Global {
            if let Some(value) = from(global) {
                sources.insert(key.as_str().to_string(), FeedbackSettingSource::Global);
                return value;
            }
        }
        sources.insert(key.as_str().to_string(), FeedbackSettingSource::Default);
        default
    }

    let levels = (project, group, global);
    let mut sources = BTreeMap::new();
    let values = FeedbackSettings {
        capture_enabled: resolve_field(
            scope,
            FeedbackSettingKey::CaptureEnabled,
            |patch| patch.capture_enabled,
            true,
            levels,
            &mut sources,
        ),
        extractor_agent: resolve_field(
            scope,
            FeedbackSettingKey::ExtractorAgent,
            |patch| patch.extractor_agent.clone(),
            None,
            levels,
            &mut sources,
        ),
        analyzer_agent: resolve_field(
            scope,
            FeedbackSettingKey::AnalyzerAgent,
            |patch| patch.analyzer_agent.clone(),
            None,
            levels,
            &mut sources,
        ),
        min_sample_tasks: resolve_field(
            scope,
            FeedbackSettingKey::MinSampleTasks,
            |patch| patch.min_sample_tasks,
            5,
            levels,
            &mut sources,
        ),
        raw_buffer_days: resolve_field(
            scope,
            FeedbackSettingKey::RawBufferDays,
            |patch| patch.raw_buffer_days,
            7,
            levels,
            &mut sources,
        ),
    };
    let own = match scope {
        FeedbackSettingsScope::Global => global.clone(),
        FeedbackSettingsScope::Group => group.clone(),
        FeedbackSettingsScope::Project => project.clone(),
    };
    FeedbackSettingsState {
        own,
        values,
        sources,
    }
}

fn read_stored_patch(
    repo: &dyn SettingsRepository,
    tx: Option<&SqliteTransaction<'_>>,
    key: &str,
) -> SettingsResult<FeedbackSettingsPatch> {
    let setting = match tx {
        Some(tx) => repo.read_in_tx(tx, key)?,
        None => repo.read(key)?,
    };
    Ok(setting
        .map(|setting| parse_stored_feedback_settings(&setting.value))
        .unwrap_or_default())
}

fn write_stored_patch(
    repo: &dyn SettingsRepository,
    tx: Option<&SqliteTransaction<'_>>,
    key: &str,
    patch: &FeedbackSettingsPatch,
) -> SettingsResult<()> {
    if patch.is_empty() {
        match tx {
            Some(tx) => {
                repo.delete_in_tx(tx, key)?;
            }
            None => {
                repo.delete(key)?;
            }
        }
        return Ok(());
    }
    let encoded = serde_json::to_string(patch).map_err(|error| SettingsError::Internal {
        message: error.to_string(),
    })?;
    match tx {
        Some(tx) => repo.write_in_tx(tx, key, &encoded),
        None => repo.write(key, &encoded),
    }
}

type GroupLookup<'a> = &'a dyn Fn(&str) -> SettingsResult<Option<Option<String>>>;
type AgentLookup<'a> = &'a dyn Fn(&str) -> SettingsResult<bool>;

fn get_feedback_settings_with(
    repo: &dyn SettingsRepository,
    tx: Option<&SqliteTransaction<'_>>,
    lookup_group: GroupLookup<'_>,
    scope: FeedbackSettingsScope,
    scope_id: Option<&str>,
) -> SettingsResult<FeedbackSettingsState> {
    assert_scope(scope, scope_id)?;
    let global = read_stored_patch(repo, tx, FEEDBACK_SETTINGS_KEY_PREFIX)?;
    let empty = FeedbackSettingsPatch::default();
    match scope {
        FeedbackSettingsScope::Global => Ok(resolve_feedback_settings_state(
            scope, &empty, &empty, &global,
        )),
        FeedbackSettingsScope::Group => {
            let key = feedback_settings_key(scope, scope_id)?;
            let group = read_stored_patch(repo, tx, &key)?;
            Ok(resolve_feedback_settings_state(
                scope, &empty, &group, &global,
            ))
        }
        FeedbackSettingsScope::Project => {
            let project_id = scope_id.unwrap_or_default();
            let key = feedback_settings_key(scope, scope_id)?;
            let project = read_stored_patch(repo, tx, &key)?;
            let Some(group_id) = lookup_group(project_id)? else {
                return Err(not_found("Project not found"));
            };
            let group = match group_id.filter(|id| !id.is_empty()) {
                Some(group_id) => {
                    let group_key = feedback_settings_key(
                        FeedbackSettingsScope::Group,
                        Some(group_id.as_str()),
                    )?;
                    read_stored_patch(repo, tx, &group_key)?
                }
                None => FeedbackSettingsPatch::default(),
            };
            Ok(resolve_feedback_settings_state(
                scope, &project, &group, &global,
            ))
        }
    }
}

fn save_feedback_settings_with(
    repo: &dyn SettingsRepository,
    tx: Option<&SqliteTransaction<'_>>,
    lookup_group: GroupLookup<'_>,
    lookup_agent: AgentLookup<'_>,
    scope: FeedbackSettingsScope,
    scope_id: Option<&str>,
    input: SaveFeedbackSettingsInput,
) -> SettingsResult<FeedbackSettingsState> {
    assert_scope(scope, scope_id)?;
    let normalized = match &input.settings {
        Some(patch) => Some(patch.validate(lookup_agent)?),
        None => None,
    };
    if scope == FeedbackSettingsScope::Project {
        let project_id = scope_id.unwrap_or_default();
        if lookup_group(project_id)?.is_none() {
            return Err(not_found("Project not found"));
        }
    }
    let key = feedback_settings_key(scope, scope_id)?;
    let mut own = read_stored_patch(repo, tx, &key)?;
    for reset_key in &input.reset {
        own.clear(*reset_key);
    }
    if let Some(patch) = &normalized {
        own.apply(patch);
    }
    write_stored_patch(repo, tx, &key, &own)?;
    get_feedback_settings_with(repo, tx, lookup_group, scope, scope_id)
}

/// Reads the effective feedback settings of a scope.
pub fn get_feedback_settings(
    repo: &dyn SettingsRepository,
    lookup_group: GroupLookup<'_>,
    scope: FeedbackSettingsScope,
    scope_id: Option<&str>,
) -> SettingsResult<FeedbackSettingsState> {
    get_feedback_settings_with(repo, None, lookup_group, scope, scope_id)
}

/// Validates and saves a feedback settings patch and returns the new state.
pub fn save_feedback_settings(
    repo: &dyn SettingsRepository,
    lookup_group: GroupLookup<'_>,
    lookup_agent: AgentLookup<'_>,
    scope: FeedbackSettingsScope,
    scope_id: Option<&str>,
    input: SaveFeedbackSettingsInput,
) -> SettingsResult<FeedbackSettingsState> {
    save_feedback_settings_with(
        repo,
        None,
        lookup_group,
        lookup_agent,
        scope,
        scope_id,
        input,
    )
}

/// Reads the effective feedback settings inside an active transaction.
pub fn get_feedback_settings_in_tx(
    repo: &dyn SettingsRepository,
    tx: &SqliteTransaction<'_>,
    lookup_group: GroupLookup<'_>,
    scope: FeedbackSettingsScope,
    scope_id: Option<&str>,
) -> SettingsResult<FeedbackSettingsState> {
    get_feedback_settings_with(repo, Some(tx), lookup_group, scope, scope_id)
}

/// Validates and saves feedback settings inside an active transaction.
pub fn save_feedback_settings_in_tx(
    repo: &dyn SettingsRepository,
    tx: &SqliteTransaction<'_>,
    lookup_group: GroupLookup<'_>,
    lookup_agent: AgentLookup<'_>,
    scope: FeedbackSettingsScope,
    scope_id: Option<&str>,
    input: SaveFeedbackSettingsInput,
) -> SettingsResult<FeedbackSettingsState> {
    save_feedback_settings_with(
        repo,
        Some(tx),
        lookup_group,
        lookup_agent,
        scope,
        scope_id,
        input,
    )
}
