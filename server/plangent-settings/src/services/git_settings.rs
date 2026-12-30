//! Hierarchical Git settings: defaults, validation, storage and inheritance.

use plangent_platform::db::sqlite::SqliteTransaction;
use plangent_projects::models::ProjectKind;
use plangent_projects::Projects;
use plangent_utils::regex::{validate_user_pattern, PatternFlags};

use serde_json::Value;

use crate::models::{
    AppSetting, GitSettings, PartialGitSettings, ResolvedGitSettings, SettingSource, SettingsError,
    SettingsResult, WorkspacePort,
};
use crate::repositories::SettingsRepository;

/// Key of the app-wide Git settings row in `app_settings`.
pub const GIT_SETTINGS_KEY: &str = "git-settings";

/// Settings that no longer exist; older projects still carry them, so they are
/// dropped instead of rejected.
pub const LEGACY_GIT_SETTING_KEYS: [&str; 4] = [
    "branch_template",
    "mr_target_branch",
    "mr_description_template",
    "mr_labels",
];

/// A group has no repository: the base branch and the people on merge
/// requests are each project's own.
pub const PROJECT_ONLY_KEYS: [&str; 4] = [
    "base_branch",
    "mr_assignees",
    "mr_reviewers",
    "review_skill_id",
];

/// Built-in Git settings.
pub fn default_git_settings() -> GitSettings {
    GitSettings::default()
}

/// Drops project-only fields from group settings.
pub fn without_project_only(settings: &PartialGitSettings) -> PartialGitSettings {
    let mut filtered = settings.clone();
    filtered.base_branch = None;
    filtered.mr_assignees = None;
    filtered.mr_reviewers = None;
    filtered.review_skill_id = None;
    filtered
}

/// Parses a `NAME=PORT` entry of `workspace_ports`.
pub fn parse_port_setting(entry: &str) -> SettingsResult<WorkspacePort> {
    let invalid = || SettingsError::Validation {
        message: format!("Invalid workspace port: {entry}"),
    };
    let trimmed = entry.trim();
    let (name, port) = trimmed.split_once('=').ok_or_else(invalid)?;
    let mut name_chars = name.chars();
    let first = name_chars.next().ok_or_else(invalid)?;
    if !(first.is_ascii_alphabetic() || first == '_')
        || !name_chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        return Err(invalid());
    }
    if port.is_empty() || port.len() > 5 || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    let port: u16 = port.parse().map_err(|_| invalid())?;
    if port == 0 {
        return Err(invalid());
    }
    Ok(WorkspacePort {
        name: name.to_string(),
        port,
    })
}

fn validation(message: impl Into<String>) -> SettingsError {
    SettingsError::Validation {
        message: message.into(),
    }
}

fn string_field(key: &str, value: &Value) -> SettingsResult<String> {
    value
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| validation(format!("Invalid git setting: {key}")))
}

fn bool_field(key: &str, value: &Value) -> SettingsResult<bool> {
    value
        .as_bool()
        .ok_or_else(|| validation(format!("Invalid git setting: {key}")))
}

fn string_array(
    value: &Value,
    check: impl Fn(&str) -> SettingsResult<()>,
) -> SettingsResult<Vec<String>> {
    let invalid = || validation("Invalid forbidden patterns");
    let items = value.as_array().ok_or_else(invalid)?;
    if items.len() > 100 {
        return Err(invalid());
    }
    let mut strings = Vec::with_capacity(items.len());
    for item in items {
        let text = item.as_str().ok_or_else(invalid)?;
        if text.chars().count() > 1000 {
            return Err(invalid());
        }
        check(text)?;
        strings.push(text.to_string());
    }
    Ok(strings)
}

fn check_workspace_copy_pattern(pattern: &str, link: bool) -> SettingsResult<()> {
    if pattern.is_empty()
        || pattern.starts_with('/')
        || pattern.contains(['\\', ':'])
        || pattern
            .split('/')
            .any(|segment| segment == ".." || segment == ".git")
    {
        return Err(validation("Invalid workspace copy pattern"));
    }
    if link && pattern.contains(['*', '?', '{', '[']) {
        return Err(validation(format!(
            "Invalid workspace dependency folder: {pattern}"
        )));
    }
    Ok(())
}

/// Validates a stored `git_settings` object.
///
/// Legacy keys are dropped; unknown keys and invalid values are rejected.
pub fn validate_git_settings(value: &Value) -> SettingsResult<PartialGitSettings> {
    let object = match value {
        Value::Object(object) => object,
        _ => return Err(validation("Invalid git settings")),
    };
    let has_explicit_fixer_policy = object.contains_key("fixer_agent_policy");
    let mut settings = PartialGitSettings::default();
    for (key, item) in object {
        if LEGACY_GIT_SETTING_KEYS.contains(&key.as_str()) {
            continue;
        }
        match key.as_str() {
            "workspace_copy_files" => {
                settings.workspace_copy_files = Some(string_array(item, |pattern| {
                    check_workspace_copy_pattern(pattern, false)
                })?);
            }
            "workspace_link_dirs" => {
                settings.workspace_link_dirs = Some(string_array(item, |pattern| {
                    check_workspace_copy_pattern(pattern, true)
                })?);
            }
            "workspace_setup_command" => {
                settings.workspace_setup_command = Some(string_field(key, item)?);
            }
            "workspace_ports" => {
                settings.workspace_ports = Some(string_array(item, |entry| {
                    parse_port_setting(entry).map(|_| ())
                })?);
            }
            "auto_review" => settings.auto_review = Some(bool_field(key, item)?),
            "commit_pattern" => {
                let pattern = string_field(key, item)?;
                if !pattern.is_empty() {
                    validate_user_pattern(&pattern, PatternFlags::COMMIT_PATTERN)
                        .map_err(validation)?;
                }
                settings.commit_pattern = Some(pattern);
            }
            "forbidden_patterns" => {
                settings.forbidden_patterns = Some(string_array(item, |pattern| {
                    validate_user_pattern(pattern, PatternFlags::FORBIDDEN).map_err(validation)
                })?);
            }
            "include_description" => {
                settings.include_description = Some(bool_field(key, item)?);
            }
            "finish_scenario" => {
                let scenario = string_field(key, item)?;
                if !["nothing", "commits", "push", "full"].contains(&scenario.as_str()) {
                    return Err(validation("Invalid finish scenario"));
                }
                settings.finish_scenario = Some(scenario);
            }
            "branch_prefixes" => {
                settings.branch_prefixes = Some(string_array(item, |_| Ok(()))?);
            }
            "base_branch" => settings.base_branch = Some(string_field(key, item)?),
            "mr_description_prompt" => {
                settings.mr_description_prompt = Some(string_field(key, item)?);
            }
            "mr_remove_branch" => settings.mr_remove_branch = Some(bool_field(key, item)?),
            "mr_squash" => settings.mr_squash = Some(bool_field(key, item)?),
            "mr_reviewers" => {
                settings.mr_reviewers = Some(string_array(item, |_| Ok(()))?);
            }
            "mr_assignees" => {
                settings.mr_assignees = Some(string_array(item, |_| Ok(()))?);
            }
            "git_agent_id" => settings.git_agent_id = Some(string_field(key, item)?),
            "git_agent_model" => settings.git_agent_model = Some(string_field(key, item)?),
            "git_agent_effort" => settings.git_agent_effort = Some(string_field(key, item)?),
            "review_agent_id" => settings.review_agent_id = Some(string_field(key, item)?),
            "review_agent_model" => {
                settings.review_agent_model = Some(string_field(key, item)?);
            }
            "review_agent_effort" => {
                settings.review_agent_effort = Some(string_field(key, item)?);
            }
            "review_skill_id" => settings.review_skill_id = Some(string_field(key, item)?),
            "fixer_agent_id" => settings.fixer_agent_id = Some(string_field(key, item)?),
            "fixer_agent_model" => {
                settings.fixer_agent_model = Some(string_field(key, item)?);
            }
            "fixer_agent_effort" => {
                settings.fixer_agent_effort = Some(string_field(key, item)?);
            }
            "fixer_agent_policy" => {
                let policy = string_field(key, item)?;
                if !["", "ask", "allow-edits", "allow-all"].contains(&policy.as_str()) {
                    return Err(validation("Invalid fixer agent policy"));
                }
                settings.fixer_agent_policy = Some(policy);
            }
            // Older settings kept the fixer permissions in the review agent role.
            "review_agent_policy" => {
                let policy = string_field(key, item)?;
                if !["", "ask", "allow-edits", "allow-all"].contains(&policy.as_str()) {
                    return Err(validation("Invalid review agent policy"));
                }
                if !has_explicit_fixer_policy {
                    settings.fixer_agent_policy = Some(policy);
                }
            }
            "conflict_agent_id" => settings.conflict_agent_id = Some(string_field(key, item)?),
            "conflict_agent_model" => {
                settings.conflict_agent_model = Some(string_field(key, item)?);
            }
            "conflict_agent_effort" => {
                settings.conflict_agent_effort = Some(string_field(key, item)?);
            }
            "conflict_mode" => {
                let mode = string_field(key, item)?;
                if !["auto", "check"].contains(&mode.as_str()) {
                    return Err(validation("Invalid conflict resolution mode"));
                }
                settings.conflict_mode = Some(mode);
            }
            "conflict_auto_start" => {
                settings.conflict_auto_start = Some(bool_field(key, item)?);
            }
            "orchestrator_enabled" => {
                settings.orchestrator_enabled = Some(bool_field(key, item)?);
            }
            "orchestrator_agent_id" => {
                settings.orchestrator_agent_id = Some(string_field(key, item)?);
            }
            "orchestrator_agent_model" => {
                settings.orchestrator_agent_model = Some(string_field(key, item)?);
            }
            "orchestrator_agent_effort" => {
                settings.orchestrator_agent_effort = Some(string_field(key, item)?);
            }
            "queue_agent_id" => {
                settings.queue_agent_id = Some(string_field(key, item)?);
            }
            "queue_agent_model" => {
                settings.queue_agent_model = Some(string_field(key, item)?);
            }
            "queue_agent_effort" => {
                settings.queue_agent_effort = Some(string_field(key, item)?);
            }
            "code_review_auto_fix" => {
                settings.code_review_auto_fix = Some(bool_field(key, item)?);
            }
            "code_review_auto_fix_iterations" => {
                let iterations = item.as_u64().filter(|value| (1..=10).contains(value));
                settings.code_review_auto_fix_iterations = Some(
                    iterations
                        .ok_or_else(|| validation("Invalid code review auto fix iterations"))?
                        as u8,
                );
            }
            "code_review_auto_fix_target" => {
                let target = string_field(key, item)?;
                if !["work", "fixer"].contains(&target.as_str()) {
                    return Err(validation("Invalid code review auto fix target"));
                }
                settings.code_review_auto_fix_target = Some(target);
            }
            "plan_auto_review" => {
                settings.plan_auto_review = Some(bool_field(key, item)?);
            }
            "plan_review_auto_fix" => {
                settings.plan_review_auto_fix = Some(bool_field(key, item)?);
            }
            "architecture_auto_review" => {
                settings.architecture_auto_review = Some(bool_field(key, item)?);
            }
            "architecture_review_auto_fix" => {
                settings.architecture_review_auto_fix = Some(bool_field(key, item)?);
            }
            "qa_auto_review" => {
                settings.qa_auto_review = Some(bool_field(key, item)?);
            }
            "qa_review_auto_fix" => {
                settings.qa_review_auto_fix = Some(bool_field(key, item)?);
            }
            _ => return Err(validation(format!("Unknown git setting: {key}"))),
        }
    }
    Ok(settings)
}

/// Nearest wins: the project, its group (without project-only fields), the
/// app-wide values, the built-in defaults.
pub fn resolve_git_settings(
    group: &PartialGitSettings,
    project: &PartialGitSettings,
    global: &PartialGitSettings,
) -> ResolvedGitSettings {
    let group = without_project_only(group);
    let mut values = default_git_settings();
    values.apply(global);
    values.apply(&group);
    values.apply(project);
    let mut sources = std::collections::BTreeMap::new();
    for field in crate::models::GIT_SETTING_FIELDS {
        let source = if project.is_set(field) {
            SettingSource::Project
        } else if group.is_set(field) {
            SettingSource::Group
        } else if global.is_set(field) {
            SettingSource::Global
        } else {
            SettingSource::Default
        };
        sources.insert((*field).to_string(), source);
    }
    ResolvedGitSettings { values, sources }
}

/// Loads stored Git settings tolerantly: valid fields survive an incompatible
/// or corrupt field, and incompatible patterns are dropped individually.
pub(crate) fn stored_git_settings(value: &Value) -> PartialGitSettings {
    let Some(object) = value.as_object() else {
        return PartialGitSettings::default();
    };
    let has_explicit_fixer_policy = object.contains_key("fixer_agent_policy");
    let mut sanitized = serde_json::Map::new();
    for (key, item) in object {
        if LEGACY_GIT_SETTING_KEYS.contains(&key.as_str()) {
            continue;
        }
        if key == "review_agent_policy" && has_explicit_fixer_policy {
            continue;
        }
        match key.as_str() {
            "commit_pattern" => {
                if let Some(pattern) = item.as_str() {
                    if pattern.is_empty()
                        || validate_user_pattern(pattern, PatternFlags::COMMIT_PATTERN).is_ok()
                    {
                        sanitized.insert(key.clone(), item.clone());
                    }
                }
            }
            "forbidden_patterns" => {
                let Some(items) = item.as_array() else {
                    continue;
                };
                if items.len() > 100
                    || !items.iter().all(|entry| {
                        entry
                            .as_str()
                            .is_some_and(|text| text.chars().count() <= 1000)
                    })
                {
                    continue;
                }
                let patterns: Vec<Value> = items
                    .iter()
                    .filter(|entry| {
                        entry.as_str().is_some_and(|text| {
                            validate_user_pattern(text, PatternFlags::FORBIDDEN).is_ok()
                        })
                    })
                    .cloned()
                    .collect();
                if !patterns.is_empty() || items.is_empty() {
                    sanitized.insert(key.clone(), Value::Array(patterns));
                }
            }
            _ => {
                let mut single = serde_json::Map::new();
                single.insert(key.clone(), item.clone());
                let Ok(parsed) = validate_git_settings(&Value::Object(single)) else {
                    continue;
                };
                let Ok(Value::Object(normalized)) = serde_json::to_value(parsed) else {
                    continue;
                };
                for (normalized_key, normalized_item) in normalized {
                    sanitized.insert(normalized_key, normalized_item);
                }
            }
        }
    }
    serde_json::from_value(Value::Object(sanitized)).unwrap_or_default()
}

fn parse_global_git_setting(setting: Option<AppSetting>) -> PartialGitSettings {
    let Some(setting) = setting else {
        return PartialGitSettings::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&setting.value) else {
        return PartialGitSettings::default();
    };
    stored_git_settings(&value)
}

/// App-wide Git settings; corrupt stored JSON reads as empty settings.
pub fn global_git_settings(repo: &dyn SettingsRepository) -> SettingsResult<PartialGitSettings> {
    Ok(parse_global_git_setting(repo.read(GIT_SETTINGS_KEY)?))
}

/// App-wide Git settings read inside an active transaction.
pub fn global_git_settings_in_tx(
    repo: &dyn SettingsRepository,
    tx: &SqliteTransaction<'_>,
) -> SettingsResult<PartialGitSettings> {
    Ok(parse_global_git_setting(
        repo.read_in_tx(tx, GIT_SETTINGS_KEY)?,
    ))
}

fn encode_global_git_settings(value: &Value) -> SettingsResult<(PartialGitSettings, String)> {
    let settings = validate_git_settings(value)?;
    let encoded = serde_json::to_string(&settings).map_err(|error| SettingsError::Internal {
        message: error.to_string(),
    })?;
    Ok((settings, encoded))
}

/// Validates and stores the app-wide Git settings.
pub fn save_global_git_settings(
    repo: &dyn SettingsRepository,
    value: &Value,
) -> SettingsResult<PartialGitSettings> {
    let (settings, encoded) = encode_global_git_settings(value)?;
    repo.write(GIT_SETTINGS_KEY, &encoded)?;
    Ok(settings)
}

/// Validates and stores the app-wide Git settings inside an active transaction.
pub fn save_global_git_settings_in_tx(
    repo: &dyn SettingsRepository,
    tx: &SqliteTransaction<'_>,
    value: &Value,
) -> SettingsResult<PartialGitSettings> {
    let (settings, encoded) = encode_global_git_settings(value)?;
    repo.write_in_tx(tx, GIT_SETTINGS_KEY, &encoded)?;
    Ok(settings)
}

/// Effective settings of a project with its group and the app-wide level.
pub fn effective_git_settings(
    repo: &dyn SettingsRepository,
    projects: &Projects,
    project_id: &str,
) -> SettingsResult<ResolvedGitSettings> {
    let project = projects
        .get_project(project_id)?
        .ok_or_else(|| SettingsError::NotFound {
            message: "Project not found".to_string(),
        })?;
    let stored = stored_git_settings(&project.git_settings);
    let own = if project.kind == ProjectKind::Group {
        without_project_only(&stored)
    } else {
        stored
    };
    let group = match project.group_id.as_deref() {
        Some(group_id) => projects
            .get_project(group_id)?
            .map(|record| stored_git_settings(&record.git_settings))
            .unwrap_or_default(),
        None => PartialGitSettings::default(),
    };
    let global = global_git_settings(repo)?;
    Ok(resolve_git_settings(&group, &own, &global))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{memory_repository, record, TestProjects};
    use serde_json::json;

    fn settings(value: Value) -> PartialGitSettings {
        validate_git_settings(&value).expect("valid git settings")
    }

    #[test]
    fn defaults_match_the_node_contract() {
        let defaults = default_git_settings();
        assert!(defaults.workspace_copy_files.is_empty());
        assert!(defaults.workspace_link_dirs.is_empty());
        assert_eq!(defaults.workspace_setup_command, "");
        assert!(defaults.workspace_ports.is_empty());
        assert!(!defaults.auto_review);
        assert_eq!(defaults.commit_pattern, "");
        assert_eq!(
            defaults.forbidden_patterns,
            vec![
                r"^Co-Authored-By:.*(Claude|anthropic)",
                r"noreply@anthropic\.com",
                r"Generated with \[?Claude Code",
                "🤖 Generated with",
            ]
        );
        assert!(!defaults.include_description);
        assert_eq!(defaults.finish_scenario, "nothing");
        assert_eq!(defaults.branch_prefixes, vec!["feature", "fix", "hotfix"]);
        assert_eq!(defaults.base_branch, "");
        assert_eq!(defaults.fixer_agent_policy, "allow-all");
        assert!(!defaults.mr_remove_branch);
        assert!(!defaults.mr_squash);
        assert!(!defaults.orchestrator_enabled);
        assert!(!defaults.code_review_auto_fix);
        assert_eq!(defaults.code_review_auto_fix_iterations, 1);
        assert_eq!(defaults.code_review_auto_fix_target, "work");
        assert!(!defaults.plan_auto_review);
        assert!(!defaults.plan_review_auto_fix);
        assert!(!defaults.architecture_auto_review);
        assert!(!defaults.architecture_review_auto_fix);
        assert!(!defaults.qa_auto_review);
        assert!(!defaults.qa_review_auto_fix);
        for field in crate::models::GIT_SETTING_FIELDS {
            if !matches!(
                *field,
                "forbidden_patterns" | "branch_prefixes" | "finish_scenario"
            ) {
                assert!(
                    serde_json::to_value(&defaults)
                        .expect("serialize")
                        .get(field)
                        .is_some(),
                    "default {field} must be serialized"
                );
            }
        }
        assert_eq!(crate::models::GIT_SETTING_FIELDS.len(), 48);
    }

    #[test]
    fn parse_port_setting_accepts_name_and_port() {
        let port = parse_port_setting("PORT=3001").expect("port");
        assert_eq!(port.name, "PORT");
        assert_eq!(port.port, 3001);
        assert_eq!(parse_port_setting(" _A1=1 ").expect("trimmed").name, "_A1");
        assert_eq!(parse_port_setting("A=65535").expect("max").port, 65535);
        assert_eq!(
            parse_port_setting("A=00001").expect("leading zeros").port,
            1
        );
    }

    #[test]
    fn parse_port_setting_rejects_invalid_entries() {
        for entry in [
            "",
            "PORT",
            "=3001",
            "1PORT=3001",
            "PORT=-1",
            "PORT=0",
            "PORT=65536",
            "PORT=123456",
            "PORT=12a",
            "PORT =3001",
            "PORT=3001=2",
            "PORT= 3001",
            "ПОРТ=3001",
        ] {
            let error = parse_port_setting(entry).expect_err(entry);
            assert_eq!(
                error.to_string(),
                format!("Invalid workspace port: {entry}")
            );
        }
    }

    #[test]
    fn validates_every_supported_field() {
        let mut value = json!({
            "workspace_copy_files": ["src/**"],
            "workspace_link_dirs": ["node_modules"],
            "workspace_setup_command": "npm ci",
            "workspace_ports": ["PORT=3001"],
            "auto_review": true,
            "commit_pattern": "^TASK-\\d+:",
            "forbidden_patterns": ["^Custom:"],
            "include_description": true,
            "finish_scenario": "full",
            "branch_prefixes": ["feat"],
            "base_branch": "main",
            "mr_description_prompt": "Describe",
            "mr_remove_branch": true,
            "mr_squash": true,
            "mr_reviewers": ["alice"],
            "mr_assignees": ["bob"],
            "git_agent_id": "git",
            "git_agent_model": "model",
            "git_agent_effort": "high",
            "review_agent_id": "review",
            "review_agent_model": "model",
            "review_agent_effort": "low",
            "review_skill_id": "skill",
            "fixer_agent_id": "fixer",
            "fixer_agent_model": "model",
            "fixer_agent_effort": "high",
            "fixer_agent_policy": "allow-edits",
            "conflict_agent_id": "conflict",
            "conflict_agent_model": "model",
            "conflict_agent_effort": "medium",
            "conflict_mode": "check",
            "conflict_auto_start": true,
            "orchestrator_enabled": true,
            "orchestrator_agent_id": "orchestrator",
            "orchestrator_agent_model": "model",
            "orchestrator_agent_effort": "low",
            "queue_agent_id": "queue",
            "queue_agent_model": "model",
            "queue_agent_effort": "medium",
        });
        let auto_review = json!({
            "code_review_auto_fix": true,
            "code_review_auto_fix_iterations": 5,
            "code_review_auto_fix_target": "fixer",
            "plan_auto_review": true,
            "plan_review_auto_fix": true,
            "architecture_auto_review": true,
            "architecture_review_auto_fix": true,
            "qa_auto_review": true,
            "qa_review_auto_fix": true,
        });
        value
            .as_object_mut()
            .expect("settings object")
            .extend(auto_review.as_object().expect("auto review object").clone());
        let parsed = settings(value.clone());
        for field in crate::models::GIT_SETTING_FIELDS {
            assert!(parsed.is_set(field), "{field} must be kept");
        }
        assert_eq!(
            serde_json::to_value(&parsed).expect("serialize"),
            value,
            "validated settings keep every value"
        );
    }

    #[test]
    fn validates_auto_review_settings_bounds_and_target() {
        for value in [
            json!({ "code_review_auto_fix_iterations": 0 }),
            json!({ "code_review_auto_fix_iterations": 11 }),
            json!({ "code_review_auto_fix_iterations": -1 }),
            json!({ "code_review_auto_fix_iterations": 1.5 }),
            json!({ "code_review_auto_fix_iterations": "2" }),
            json!({ "code_review_auto_fix_target": "author" }),
            json!({ "code_review_auto_fix_target": "" }),
            json!({ "code_review_auto_fix": "true" }),
            json!({ "plan_auto_review": 1 }),
            json!({ "plan_review_auto_fix": "yes" }),
            json!({ "architecture_auto_review": [] }),
            json!({ "architecture_review_auto_fix": {} }),
            json!({ "qa_auto_review": null }),
            json!({ "qa_review_auto_fix": 0 }),
        ] {
            assert!(
                validate_git_settings(&value).is_err(),
                "{value} must be rejected"
            );
        }
        for iterations in 1..=10 {
            let parsed = settings(json!({ "code_review_auto_fix_iterations": iterations }));
            assert_eq!(
                parsed.code_review_auto_fix_iterations,
                Some(iterations as u8)
            );
        }
        for target in ["work", "fixer"] {
            let parsed = settings(json!({ "code_review_auto_fix_target": target }));
            assert_eq!(parsed.code_review_auto_fix_target.as_deref(), Some(target));
        }
    }

    #[test]
    fn auto_review_settings_inherit_through_global_group_and_project() {
        let global = settings(json!({
            "code_review_auto_fix": true,
            "code_review_auto_fix_iterations": 4,
            "code_review_auto_fix_target": "fixer",
            "plan_auto_review": true,
            "plan_review_auto_fix": true,
            "architecture_auto_review": true,
            "architecture_review_auto_fix": true,
            "qa_auto_review": true,
            "qa_review_auto_fix": true,
        }));
        let group = settings(json!({
            "code_review_auto_fix_iterations": 7,
            "plan_review_auto_fix": false,
            "architecture_auto_review": false,
            "qa_review_auto_fix": false,
        }));
        let project = settings(json!({
            "code_review_auto_fix_target": "work",
            "qa_auto_review": false,
        }));
        let resolved = resolve_git_settings(&group, &project, &global);

        assert!(resolved.values.code_review_auto_fix);
        assert_eq!(
            resolved.sources["code_review_auto_fix"],
            SettingSource::Global
        );
        assert_eq!(resolved.values.code_review_auto_fix_iterations, 7);
        assert_eq!(
            resolved.sources["code_review_auto_fix_iterations"],
            SettingSource::Group
        );
        assert_eq!(resolved.values.code_review_auto_fix_target, "work");
        assert_eq!(
            resolved.sources["code_review_auto_fix_target"],
            SettingSource::Project
        );
        assert!(resolved.values.plan_auto_review);
        assert_eq!(resolved.sources["plan_auto_review"], SettingSource::Global);
        assert!(!resolved.values.plan_review_auto_fix);
        assert_eq!(
            resolved.sources["plan_review_auto_fix"],
            SettingSource::Group
        );
        assert!(!resolved.values.architecture_auto_review);
        assert_eq!(
            resolved.sources["architecture_auto_review"],
            SettingSource::Group
        );
        assert!(resolved.values.architecture_review_auto_fix);
        assert_eq!(
            resolved.sources["architecture_review_auto_fix"],
            SettingSource::Global
        );
        assert!(!resolved.values.qa_auto_review);
        assert_eq!(resolved.sources["qa_auto_review"], SettingSource::Project);
        assert!(!resolved.values.qa_review_auto_fix);
        assert_eq!(resolved.sources["qa_review_auto_fix"], SettingSource::Group);
    }

    #[test]
    fn maps_the_legacy_review_policy_to_the_fixer_policy() {
        let parsed = settings(json!({
            "review_agent_id": "review",
            "review_agent_policy": "ask",
        }));
        assert_eq!(parsed.review_agent_id.as_deref(), Some("review"));
        assert_eq!(parsed.fixer_agent_policy.as_deref(), Some("ask"));
        assert!(!parsed.is_set("review_agent_policy"));

        let explicit = settings(json!({
            "review_agent_policy": "ask",
            "fixer_agent_policy": "allow-all",
        }));
        assert_eq!(explicit.fixer_agent_policy.as_deref(), Some("allow-all"));

        let repo = memory_repository();
        repo.write(
            GIT_SETTINGS_KEY,
            r#"{"review_agent_policy":"ask","auto_review":true}"#,
        )
        .expect("write raw");
        let loaded = global_git_settings(repo.as_ref()).expect("loaded");
        assert_eq!(loaded.fixer_agent_policy.as_deref(), Some("ask"));
        assert_eq!(loaded.auto_review, Some(true));

        repo.write(
            GIT_SETTINGS_KEY,
            r#"{"review_agent_policy":"ask","fixer_agent_policy":"allow-all","auto_review":true}"#,
        )
        .expect("write raw");
        let loaded = global_git_settings(repo.as_ref()).expect("loaded");
        assert_eq!(loaded.fixer_agent_policy.as_deref(), Some("allow-all"));
        assert_eq!(loaded.auto_review, Some(true));
    }

    #[test]
    fn drops_legacy_keys_instead_of_rejecting_them() {
        let parsed = settings(json!({
            "branch_template": "feature/{key}",
            "mr_target_branch": "main",
            "mr_description_template": "template",
            "mr_labels": ["label"],
            "base_branch": "develop",
        }));
        assert_eq!(parsed.base_branch.as_deref(), Some("develop"));
        assert!(!parsed.is_set("branch_template"));
    }

    #[test]
    fn rejects_unknown_keys_and_non_objects() {
        for value in [
            json!(null),
            json!([]),
            json!("settings"),
            json!({ "unknown": true }),
        ] {
            assert!(validate_git_settings(&value).is_err(), "{value}");
        }
    }

    #[test]
    fn rejects_invalid_types_and_values() {
        for value in [
            json!({ "auto_review": "true" }),
            json!({ "auto_review": 1 }),
            json!({ "auto_review": null }),
            json!({ "base_branch": 1 }),
            json!({ "finish_scenario": "sometimes" }),
            json!({ "fixer_agent_policy": "everything" }),
            json!({ "review_agent_policy": "everything" }),
        ] {
            assert!(
                validate_git_settings(&value).is_err(),
                "{value} must be rejected"
            );
        }
    }

    #[test]
    fn accepts_rust_inline_flags_in_message_patterns() {
        let parsed = settings(json!({
            "commit_pattern": "(?i)^fix",
            "forbidden_patterns": ["(?i)secret"],
        }));
        assert_eq!(parsed.commit_pattern.as_deref(), Some("(?i)^fix"));
        assert_eq!(
            parsed.forbidden_patterns.as_deref(),
            Some(&["(?i)secret".to_string()][..])
        );
        assert!(
            validate_git_settings(&json!({ "forbidden_patterns": ["(?<=TASK-)\\d+"] })).is_err()
        );
    }

    #[test]
    fn rejects_invalid_arrays_patterns_and_ports() {
        let long = "x".repeat(1001);
        let many = vec!["a".to_string(); 101];
        for value in [
            json!({ "forbidden_patterns": "one" }),
            json!({ "forbidden_patterns": [1] }),
            json!({ "forbidden_patterns": [long] }),
            json!({ "forbidden_patterns": many }),
            json!({ "forbidden_patterns": ["["] }),
            json!({ "commit_pattern": "(" }),
            json!({ "workspace_ports": ["PORT=0"] }),
            json!({ "workspace_ports": ["PORT=none"] }),
            json!({ "workspace_copy_files": ["/absolute"] }),
            json!({ "workspace_copy_files": ["../outside"] }),
            json!({ "workspace_copy_files": ["a/.git/config"] }),
            json!({ "workspace_copy_files": ["a\\b"] }),
            json!({ "workspace_copy_files": ["C:/x"] }),
            json!({ "workspace_copy_files": [""] }),
            json!({ "workspace_link_dirs": ["node_*"] }),
        ] {
            assert!(
                validate_git_settings(&value).is_err(),
                "{value} must be rejected"
            );
        }
    }

    #[test]
    fn without_project_only_removes_project_fields() {
        let original = settings(json!({
            "base_branch": "main",
            "mr_assignees": ["a"],
            "mr_reviewers": ["b"],
            "review_skill_id": "skill",
            "orchestrator_enabled": true,
            "git_agent_id": "agent",
        }));
        let filtered = without_project_only(&original);
        assert!(!filtered.is_set("base_branch"));
        assert!(!filtered.is_set("mr_assignees"));
        assert!(!filtered.is_set("mr_reviewers"));
        assert!(!filtered.is_set("review_skill_id"));
        assert!(filtered.is_set("orchestrator_enabled"));
        assert!(filtered.is_set("git_agent_id"));
        assert!(original.is_set("base_branch"), "the input is unchanged");
    }

    #[test]
    fn resolve_uses_project_group_global_and_default_sources() {
        let global = settings(json!({
            "base_branch": "main",
            "auto_review": true,
            "git_agent_id": "global-agent",
        }));
        let group = settings(json!({
            "base_branch": "group-main",
            "auto_review": false,
            "git_agent_id": "group-agent",
            "orchestrator_enabled": true,
        }));
        let project = settings(json!({
            "git_agent_id": "project-agent",
            "orchestrator_enabled": false,
        }));
        let resolved = resolve_git_settings(&group, &project, &global);
        assert_eq!(resolved.values.git_agent_id, "project-agent");
        assert_eq!(resolved.sources["git_agent_id"], SettingSource::Project);
        assert!(!resolved.values.auto_review);
        assert_eq!(resolved.sources["auto_review"], SettingSource::Group);
        assert!(!resolved.values.orchestrator_enabled);
        assert_eq!(
            resolved.sources["orchestrator_enabled"],
            SettingSource::Project
        );
        assert_eq!(resolved.values.base_branch, "main");
        assert_eq!(resolved.sources["base_branch"], SettingSource::Global);
        assert_eq!(resolved.values.finish_scenario, "nothing");
        assert_eq!(resolved.sources["finish_scenario"], SettingSource::Default);
        assert_eq!(resolved.sources.len(), 48);
    }

    #[test]
    fn group_project_only_fields_are_ignored() {
        let group = settings(json!({
            "base_branch": "group-main",
            "mr_reviewers": ["group-reviewer"],
            "review_skill_id": "group-skill",
            "mr_assignees": ["group-assignee"],
        }));
        let resolved = resolve_git_settings(
            &group,
            &PartialGitSettings::default(),
            &PartialGitSettings::default(),
        );
        assert_eq!(resolved.values.base_branch, "");
        assert_eq!(resolved.sources["base_branch"], SettingSource::Default);
        assert!(resolved.values.mr_reviewers.is_empty());
        assert_eq!(resolved.values.review_skill_id, "");
    }

    #[test]
    fn empty_and_false_project_values_override_inherited_ones() {
        let global = settings(json!({
            "auto_review": true,
            "git_agent_id": "global-agent",
            "git_agent_model": "global-model",
        }));
        let project = settings(json!({
            "auto_review": false,
            "git_agent_id": "",
            "git_agent_model": "",
        }));
        let resolved = resolve_git_settings(&PartialGitSettings::default(), &project, &global);
        assert!(!resolved.values.auto_review);
        assert_eq!(resolved.values.git_agent_id, "");
        assert_eq!(resolved.values.git_agent_model, "");
        assert_eq!(resolved.sources["git_agent_id"], SettingSource::Project);
    }

    #[test]
    fn global_settings_round_trip_and_corrupt_rows_read_as_empty() {
        let repo = memory_repository();
        assert_eq!(
            global_git_settings(repo.as_ref()).unwrap(),
            PartialGitSettings::default()
        );

        let saved = save_global_git_settings(
            repo.as_ref(),
            &json!({
                "auto_review": true,
                "base_branch": "main",
            }),
        )
        .expect("save");
        assert_eq!(saved.auto_review, Some(true));
        assert_eq!(global_git_settings(repo.as_ref()).unwrap(), saved);

        repo.write(GIT_SETTINGS_KEY, "not json").expect("write raw");
        assert_eq!(
            global_git_settings(repo.as_ref()).unwrap(),
            PartialGitSettings::default()
        );
        repo.write(GIT_SETTINGS_KEY, r#"{"unknown":1}"#)
            .expect("write raw");
        assert_eq!(
            global_git_settings(repo.as_ref()).unwrap(),
            PartialGitSettings::default()
        );
    }

    #[test]
    fn incompatible_stored_patterns_do_not_reset_other_global_fields() {
        let repo = memory_repository();
        repo.write(
            GIT_SETTINGS_KEY,
            &json!({
                "forbidden_patterns": ["(?<=TASK-)\\d+", "(?i)^Custom"],
                "commit_pattern": "(?<=X)Y",
                "auto_review": true,
                "base_branch": "main",
                "git_agent_id": "global-agent",
                "mr_squash": true,
                "mr_reviewers": ["alice"],
            })
            .to_string(),
        )
        .expect("write raw");
        let loaded = global_git_settings(repo.as_ref()).expect("loaded");
        assert_eq!(loaded.auto_review, Some(true));
        assert_eq!(loaded.base_branch.as_deref(), Some("main"));
        assert_eq!(loaded.git_agent_id.as_deref(), Some("global-agent"));
        assert_eq!(loaded.mr_squash, Some(true));
        assert_eq!(loaded.mr_reviewers, Some(vec!["alice".to_string()]));
        assert_eq!(
            loaded.forbidden_patterns,
            Some(vec!["(?i)^Custom".to_string()])
        );
        assert_eq!(loaded.commit_pattern, None);

        repo.write(
            GIT_SETTINGS_KEY,
            r#"{"forbidden_patterns":["(?<=X)Y"],"auto_review":true}"#,
        )
        .expect("write raw");
        let loaded = global_git_settings(repo.as_ref()).expect("loaded");
        assert_eq!(loaded.auto_review, Some(true));
        assert_eq!(loaded.forbidden_patterns, None);
    }

    #[test]
    fn save_global_rejects_invalid_values() {
        let repo = memory_repository();
        let error = save_global_git_settings(repo.as_ref(), &json!({ "auto_review": "yes" }))
            .expect_err("invalid");
        assert!(matches!(error, SettingsError::Validation { .. }));
    }

    #[test]
    fn effective_settings_inherit_from_project_group_and_global() {
        let repo = memory_repository();
        save_global_git_settings(
            repo.as_ref(),
            &json!({
                "auto_review": true,
                "base_branch": "main",
                "mr_reviewers": ["global-reviewer"],
            }),
        )
        .expect("global");

        let projects = TestProjects::new();
        projects.insert(record(
            "group",
            true,
            None,
            settings(json!({
                "auto_review": false,
                "git_agent_id": "group-agent",
                "base_branch": "group-main",
                "mr_reviewers": ["group-reviewer"],
            })),
            Some("group-default"),
        ));
        projects.insert(record(
            "project",
            false,
            Some("group"),
            settings(json!({
                "git_agent_id": "project-agent",
            })),
            Some("project-default"),
        ));

        let resolved =
            effective_git_settings(repo.as_ref(), &projects, "project").expect("effective");
        assert_eq!(resolved.values.git_agent_id, "project-agent");
        assert!(!resolved.values.auto_review);
        assert_eq!(resolved.values.base_branch, "main");
        assert_eq!(resolved.values.mr_reviewers, vec!["global-reviewer"]);
        assert_eq!(resolved.sources["auto_review"], SettingSource::Group);
        assert_eq!(resolved.sources["base_branch"], SettingSource::Global);
    }

    #[test]
    fn effective_settings_of_a_group_drop_project_only_fields() {
        let repo = memory_repository();
        let projects = TestProjects::new();
        projects.insert(record(
            "group",
            true,
            None,
            settings(json!({
                "base_branch": "group-main",
                "mr_assignees": ["group-person"],
                "orchestrator_enabled": true,
            })),
            None,
        ));
        let resolved =
            effective_git_settings(repo.as_ref(), &projects, "group").expect("effective");
        assert_eq!(resolved.values.base_branch, "");
        assert!(resolved.values.mr_assignees.is_empty());
        assert!(resolved.values.orchestrator_enabled);
    }

    #[test]
    fn effective_settings_require_the_project() {
        let repo = memory_repository();
        let projects = TestProjects::new();
        let error =
            effective_git_settings(repo.as_ref(), &projects, "missing").expect_err("missing");
        assert!(matches!(error, SettingsError::NotFound { .. }));
        assert_eq!(error.to_string(), "Project not found");
    }
}
