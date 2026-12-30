//! Validation, target snapshots and public diff computation for settings
//! proposals.
//!
//! Every card targets exactly one `(scope, target_id)` and may contain only
//! the eleven operations of decision D5 applicable to that scope. Validation
//! runs over public domain facades (read-only); actual writes belong to
//! `AssistantWorkflows` on Level 3. Freshness snapshots are recomputed through
//! owner repositories inside a supplied transaction.

use std::collections::BTreeMap;

use plangent_platform::db::sqlite::SqliteTransaction;
use plangent_projects::models::{GroupRepoLink, GroupRepoLinkCopyRule, Project, ProjectKind};
use plangent_settings::models::{
    AgentRecord, FeedbackSettingKey, FeedbackSettings, FeedbackSettingsPatch,
    FeedbackSettingsScope, LibraryItemType, PartialGitSettings, FEEDBACK_SETTING_FIELDS,
    GIT_SETTING_FIELDS,
};
use plangent_settings::services::feedback_settings::{
    feedback_settings_key, parse_stored_feedback_settings, resolve_feedback_settings_state,
};
use plangent_settings::services::git_settings::{GIT_SETTINGS_KEY, PROJECT_ONLY_KEYS};
use plangent_settings::Settings;
use serde_json::{json, Map, Value};

use crate::api::Assistant;
use crate::models::{
    AgentUpdatePatch, AssistantError, AssistantResult, CreateSettingsProposalInput,
    ProposalFreshness, SettingsChangeOp, SettingsDiffEntry, SettingsProposalScope,
    SettingsProposalStatus, SettingsProposalView, StoredSettingsProposal,
};
use crate::redaction::{redact_change_op, redact_diff_entry, validate_extra_env_patch};

pub(crate) trait StateSource {
    fn project(&self, id: &str) -> AssistantResult<Option<Project>>;
    fn repo_links(&self, group_id: &str) -> AssistantResult<Vec<GroupRepoLink>>;
    fn agent(&self, id: &str) -> AssistantResult<Option<AgentRecord>>;
    fn app_setting(&self, key: &str) -> AssistantResult<String>;
    fn global_git_settings(&self) -> AssistantResult<PartialGitSettings>;
    fn feedback_own(
        &self,
        scope: SettingsProposalScope,
        target_id: Option<&str>,
    ) -> AssistantResult<FeedbackSettingsPatch>;
}

pub(crate) struct FacadeState<'a> {
    pub assistant: &'a Assistant,
}

impl<'a> StateSource for FacadeState<'a> {
    fn project(&self, id: &str) -> AssistantResult<Option<Project>> {
        Ok(self.assistant.projects.get_project(id)?)
    }

    fn repo_links(&self, group_id: &str) -> AssistantResult<Vec<GroupRepoLink>> {
        Ok(self.assistant.projects.list_group_repo_links(group_id)?)
    }

    fn agent(&self, id: &str) -> AssistantResult<Option<AgentRecord>> {
        Ok(self.assistant.settings.get_agent(id)?)
    }

    fn app_setting(&self, key: &str) -> AssistantResult<String> {
        Ok(self.assistant.settings.read_setting(key)?.value)
    }

    fn global_git_settings(&self) -> AssistantResult<PartialGitSettings> {
        Ok(self.assistant.settings.global_git_settings()?)
    }

    fn feedback_own(
        &self,
        scope: SettingsProposalScope,
        target_id: Option<&str>,
    ) -> AssistantResult<FeedbackSettingsPatch> {
        let feedback_scope = feedback_scope_for(scope)?;
        Ok(self
            .assistant
            .settings
            .get_feedback_settings(feedback_scope, target_id)?
            .own)
    }
}

pub(crate) struct TxState<'a, 'tx> {
    pub assistant: &'a Assistant,
    pub tx: &'a SqliteTransaction<'tx>,
}

impl<'a, 'tx> StateSource for TxState<'a, 'tx> {
    fn project(&self, id: &str) -> AssistantResult<Option<Project>> {
        Ok(self.assistant.projects_repo.get_in_tx(self.tx, id)?)
    }

    fn repo_links(&self, group_id: &str) -> AssistantResult<Vec<GroupRepoLink>> {
        Ok(self
            .assistant
            .projects_repo
            .list_group_repo_links_in_tx(self.tx, group_id)?)
    }

    fn agent(&self, id: &str) -> AssistantResult<Option<AgentRecord>> {
        Ok(self.assistant.agents_repo.get_in_tx(self.tx, id)?)
    }

    fn app_setting(&self, key: &str) -> AssistantResult<String> {
        Ok(self
            .assistant
            .settings_repo
            .read_in_tx(self.tx, key)?
            .map(|setting| setting.value)
            .unwrap_or_default())
    }

    fn global_git_settings(&self) -> AssistantResult<PartialGitSettings> {
        let Some(setting) = self
            .assistant
            .settings_repo
            .read_in_tx(self.tx, GIT_SETTINGS_KEY)?
        else {
            return Ok(PartialGitSettings::default());
        };
        let value = serde_json::from_str::<Value>(&setting.value).unwrap_or(Value::Null);
        Ok(Settings::parse_stored_git_settings(&value))
    }

    fn feedback_own(
        &self,
        scope: SettingsProposalScope,
        target_id: Option<&str>,
    ) -> AssistantResult<FeedbackSettingsPatch> {
        let feedback_scope = feedback_scope_for(scope)?;
        let key = feedback_settings_key(feedback_scope, target_id)?;
        let Some(setting) = self.assistant.settings_repo.read_in_tx(self.tx, &key)? else {
            return Ok(FeedbackSettingsPatch::default());
        };
        Ok(parse_stored_feedback_settings(&setting.value))
    }
}

struct CapturedTarget<'a> {
    assistant: &'a Assistant,
    scope: SettingsProposalScope,
    target_id: Option<String>,
    target_name: Option<String>,
    project: Option<Project>,
    repo_links: Vec<GroupRepoLink>,
    initial_repo_links: Vec<GroupRepoLink>,
    agent: Option<AgentRecord>,
    app_settings: BTreeMap<String, String>,
    global_git_settings: PartialGitSettings,
    feedback_own: FeedbackSettingsPatch,
    feedback_global_own: FeedbackSettingsPatch,
    feedback_group_own: FeedbackSettingsPatch,
}

fn capture_target<'a>(
    assistant: &'a Assistant,
    source: &dyn StateSource,
    scope: SettingsProposalScope,
    target_id: Option<&str>,
) -> AssistantResult<CapturedTarget<'a>> {
    let mut target = CapturedTarget {
        assistant,
        scope,
        target_id: target_id.map(str::to_string),
        target_name: None,
        project: None,
        repo_links: Vec::new(),
        initial_repo_links: Vec::new(),
        agent: None,
        app_settings: BTreeMap::new(),
        global_git_settings: PartialGitSettings::default(),
        feedback_own: FeedbackSettingsPatch::default(),
        feedback_global_own: FeedbackSettingsPatch::default(),
        feedback_group_own: FeedbackSettingsPatch::default(),
    };
    match scope {
        SettingsProposalScope::Global => {
            target.target_name = Some("Глобальные настройки".to_string());
            for key in ["command_slots", "agent_cli_install", "improvement-notes"] {
                target
                    .app_settings
                    .insert(key.to_string(), source.app_setting(key)?);
            }
            target.global_git_settings = source.global_git_settings()?;
            target.feedback_own = source.feedback_own(SettingsProposalScope::Global, None)?;
        }
        SettingsProposalScope::Group => {
            let id = target_id.unwrap_or_default();
            let project = source
                .project(id)?
                .filter(|project| project.kind == ProjectKind::Group)
                .ok_or_else(|| AssistantError::validation("Group target not found"))?;
            target.target_name = Some(project.name.clone());
            target.repo_links = source.repo_links(id)?;
            target.feedback_own = source.feedback_own(SettingsProposalScope::Group, Some(id))?;
            target.feedback_global_own =
                source.feedback_own(SettingsProposalScope::Global, None)?;
            target.project = Some(project);
        }
        SettingsProposalScope::Project => {
            let id = target_id.unwrap_or_default();
            let project = source
                .project(id)?
                .filter(|project| project.kind == ProjectKind::Project)
                .ok_or_else(|| AssistantError::validation("Project target not found"))?;
            target.target_name = Some(project.name.clone());
            target.feedback_own = source.feedback_own(SettingsProposalScope::Project, Some(id))?;
            target.feedback_global_own =
                source.feedback_own(SettingsProposalScope::Global, None)?;
            if let Some(group_id) = project
                .group_id
                .as_deref()
                .filter(|value| !value.is_empty())
            {
                target.feedback_group_own =
                    source.feedback_own(SettingsProposalScope::Group, Some(group_id))?;
            }
            target.project = Some(project);
        }
        SettingsProposalScope::Source => {
            let id = target_id.unwrap_or_default();
            let source_record = source
                .project(id)?
                .filter(|project| project.kind == ProjectKind::Source)
                .ok_or_else(|| AssistantError::validation("Source target not found"))?;
            target.target_name = Some(source_record.name.clone());
            target.project = Some(source_record);
        }
        SettingsProposalScope::Agent => {
            let id = target_id.unwrap_or_default();
            let agent = source
                .agent(id)?
                .ok_or_else(|| AssistantError::validation("Agent target not found"))?;
            target.target_name = Some(agent.name.clone());
            target.agent = Some(agent);
        }
    }
    target.initial_repo_links = target.repo_links.clone();
    Ok(target)
}

fn build_snapshot_from_captured(target: &CapturedTarget<'_>) -> AssistantResult<Value> {
    match target.scope {
        SettingsProposalScope::Global => {
            let app_settings = json!({
                "command_slots": target.app_settings.get("command_slots").cloned().unwrap_or_default(),
                "agent_cli_install": target.app_settings.get("agent_cli_install").cloned().unwrap_or_default(),
                "improvement-notes": target.app_settings.get("improvement-notes").cloned().unwrap_or_default(),
            });
            let git_settings = serde_json::to_value(&target.global_git_settings)?;
            let feedback_settings = serde_json::to_value(&target.feedback_own)?;
            Ok(json!({
                "scope": "global",
                "app_settings": app_settings,
                "git_settings": git_settings,
                "feedback_settings": feedback_settings,
            }))
        }
        SettingsProposalScope::Group => {
            let id = target
                .target_id
                .as_deref()
                .ok_or_else(|| AssistantError::validation("target_id is required"))?;
            let project = target
                .project
                .as_ref()
                .ok_or_else(|| AssistantError::not_found("Group not found"))?;
            Ok(json!({
                "scope": "group",
                "target_id": id,
                "project": project_snapshot_fields(project),
                "git_settings": serde_json::to_value(
                    Settings::parse_stored_git_settings(&project.git_settings)
                )?,
                "feedback_settings": serde_json::to_value(&target.feedback_own)?,
                "repo_links": serde_json::to_value(&target.initial_repo_links)?,
            }))
        }
        SettingsProposalScope::Project => {
            let id = target
                .target_id
                .as_deref()
                .ok_or_else(|| AssistantError::validation("target_id is required"))?;
            let project = target
                .project
                .as_ref()
                .ok_or_else(|| AssistantError::not_found("Project not found"))?;
            Ok(json!({
                "scope": "project",
                "target_id": id,
                "project": project_snapshot_fields(project),
                "git_settings": serde_json::to_value(
                    Settings::parse_stored_git_settings(&project.git_settings)
                )?,
                "feedback_settings": serde_json::to_value(&target.feedback_own)?,
            }))
        }
        SettingsProposalScope::Source => {
            let id = target
                .target_id
                .as_deref()
                .ok_or_else(|| AssistantError::validation("target_id is required"))?;
            let project = target
                .project
                .as_ref()
                .ok_or_else(|| AssistantError::not_found("Source not found"))?;
            Ok(json!({
                "scope": "source",
                "target_id": id,
                "source": source_snapshot_fields(project),
            }))
        }
        SettingsProposalScope::Agent => {
            let id = target
                .target_id
                .as_deref()
                .ok_or_else(|| AssistantError::validation("target_id is required"))?;
            let agent = target
                .agent
                .as_ref()
                .ok_or_else(|| AssistantError::not_found("Agent not found"))?;
            Ok(json!({
                "scope": "agent",
                "target_id": id,
                "agent": agent_snapshot_fields(agent),
            }))
        }
    }
}

pub(crate) fn feedback_scope_for(
    scope: SettingsProposalScope,
) -> AssistantResult<FeedbackSettingsScope> {
    match scope {
        SettingsProposalScope::Global => Ok(FeedbackSettingsScope::Global),
        SettingsProposalScope::Group => Ok(FeedbackSettingsScope::Group),
        SettingsProposalScope::Project => Ok(FeedbackSettingsScope::Project),
        _ => Err(AssistantError::validation(format!(
            "scope {} does not support feedback settings",
            scope.as_str()
        ))),
    }
}

fn project_snapshot_fields(project: &Project) -> Value {
    json!({
        "name": project.name,
        "key": project.key,
        "group_id": project.group_id,
        "description": project.description,
        "default_agent_id": project.default_agent_id,
        "hide_from_git": project.hide_from_git,
        "config": project.config,
    })
}

fn source_snapshot_fields(project: &Project) -> Value {
    json!({
        "name": project.name,
        "key": project.key,
        "group_id": project.group_id,
        "description": project.description,
        "connection_id": project.connection_id,
        "docs_config": project.docs_config,
        "docs_selection": project.docs_selection,
    })
}

fn agent_snapshot_fields(agent: &AgentRecord) -> Value {
    json!({
        "name": agent.name,
        "model": agent.model,
        "reasoning_effort": agent.reasoning_effort,
        "use_proxy": agent.use_proxy,
        "active": agent.active,
    })
}

pub(crate) fn build_snapshot(
    source: &dyn StateSource,
    scope: SettingsProposalScope,
    target_id: Option<&str>,
) -> AssistantResult<Value> {
    match scope {
        SettingsProposalScope::Global => {
            let app_settings = json!({
                "command_slots": source.app_setting("command_slots")?,
                "agent_cli_install": source.app_setting("agent_cli_install")?,
                "improvement-notes": source.app_setting("improvement-notes")?,
            });
            let git_settings = serde_json::to_value(source.global_git_settings()?)?;
            let feedback_settings = serde_json::to_value(source.feedback_own(scope, None)?)?;
            Ok(json!({
                "scope": "global",
                "app_settings": app_settings,
                "git_settings": git_settings,
                "feedback_settings": feedback_settings,
            }))
        }
        SettingsProposalScope::Group => {
            let id =
                target_id.ok_or_else(|| AssistantError::validation("target_id is required"))?;
            let project = source
                .project(id)?
                .filter(|project| project.kind == ProjectKind::Group)
                .ok_or_else(|| AssistantError::not_found("Group not found"))?;
            Ok(json!({
                "scope": "group",
                "target_id": id,
                "project": project_snapshot_fields(&project),
                "git_settings": serde_json::to_value(
                    Settings::parse_stored_git_settings(&project.git_settings)
                )?,
                "feedback_settings": serde_json::to_value(source.feedback_own(scope, Some(id))?)?,
                "repo_links": serde_json::to_value(source.repo_links(id)?)?,
            }))
        }
        SettingsProposalScope::Project => {
            let id =
                target_id.ok_or_else(|| AssistantError::validation("target_id is required"))?;
            let project = source
                .project(id)?
                .filter(|project| project.kind == ProjectKind::Project)
                .ok_or_else(|| AssistantError::not_found("Project not found"))?;
            Ok(json!({
                "scope": "project",
                "target_id": id,
                "project": project_snapshot_fields(&project),
                "git_settings": serde_json::to_value(
                    Settings::parse_stored_git_settings(&project.git_settings)
                )?,
                "feedback_settings": serde_json::to_value(source.feedback_own(scope, Some(id))?)?,
            }))
        }
        SettingsProposalScope::Source => {
            let id =
                target_id.ok_or_else(|| AssistantError::validation("target_id is required"))?;
            let project = source
                .project(id)?
                .filter(|project| project.kind == ProjectKind::Source)
                .ok_or_else(|| AssistantError::not_found("Source not found"))?;
            Ok(json!({
                "scope": "source",
                "target_id": id,
                "source": source_snapshot_fields(&project),
            }))
        }
        SettingsProposalScope::Agent => {
            let id =
                target_id.ok_or_else(|| AssistantError::validation("target_id is required"))?;
            let agent = source
                .agent(id)?
                .ok_or_else(|| AssistantError::not_found("Agent not found"))?;
            Ok(json!({
                "scope": "agent",
                "target_id": id,
                "agent": agent_snapshot_fields(&agent),
            }))
        }
    }
}

pub(crate) fn check_freshness(
    assistant: &Assistant,
    tx: &SqliteTransaction<'_>,
    proposal: &StoredSettingsProposal,
) -> AssistantResult<ProposalFreshness> {
    let source = TxState { assistant, tx };
    let current = match build_snapshot(
        &source,
        proposal.public.scope,
        proposal.public.target_id.as_deref(),
    ) {
        Ok(snapshot) => snapshot,
        Err(AssistantError::NotFound { message }) => {
            return Ok(ProposalFreshness::Stale {
                reason: format!("Target not found: {message}"),
            });
        }
        Err(error) => return Err(error),
    };
    if current == proposal.before_snapshot {
        Ok(ProposalFreshness::Fresh)
    } else {
        Ok(ProposalFreshness::Stale {
            reason: "Настройки цели изменились после создания предложения".to_string(),
        })
    }
}

fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '_' | '-'))
}

fn validate_unique_key(
    assistant: &Assistant,
    key: &str,
    current_id: Option<&str>,
) -> AssistantResult<()> {
    if !valid_key(key) {
        return Err(AssistantError::validation(
            "Ключ: латиница в нижнем регистре, цифры, «-», «.» и «_»",
        ));
    }
    if let Some(taken) = assistant.projects.get_project_by_key(key)? {
        if Some(taken.id.as_str()) != current_id {
            return Err(AssistantError::validation(format!(
                "Ключ «{key}» уже занят: {}",
                taken.name
            )));
        }
    }
    Ok(())
}

fn validate_copy_path(value: &str, field: &str) -> AssistantResult<()> {
    if value.trim().is_empty() {
        return Err(AssistantError::validation(format!(
            "{field} must be a non-empty path"
        )));
    }
    if value.contains('\0') {
        return Err(AssistantError::validation(format!("{field} is invalid")));
    }
    let normalized = value.replace('\\', "/");
    let bytes = normalized.as_bytes();
    let windows_absolute = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if normalized.starts_with('/') || windows_absolute {
        return Err(AssistantError::validation(format!(
            "{field} must be a relative path"
        )));
    }
    for segment in normalized.split('/') {
        if segment == ".." {
            return Err(AssistantError::validation(format!(
                "{field} must not contain .."
            )));
        }
        if segment.eq_ignore_ascii_case(".git") {
            return Err(AssistantError::validation(format!(
                "{field} must not point to .git"
            )));
        }
    }
    Ok(())
}

fn validate_copy_files(rules: &[GroupRepoLinkCopyRule]) -> AssistantResult<()> {
    for (index, rule) in rules.iter().enumerate() {
        validate_copy_path(&rule.from, &format!("copy_files[{index}].from"))?;
        validate_copy_path(&rule.to, &format!("copy_files[{index}].to"))?;
    }
    Ok(())
}

fn validate_git_references(
    assistant: &Assistant,
    settings: &PartialGitSettings,
) -> AssistantResult<()> {
    let agent_fields = [
        settings.git_agent_id.as_deref(),
        settings.review_agent_id.as_deref(),
        settings.fixer_agent_id.as_deref(),
        settings.conflict_agent_id.as_deref(),
        settings.orchestrator_agent_id.as_deref(),
        settings.queue_agent_id.as_deref(),
    ];
    for agent_id in agent_fields.into_iter().flatten() {
        if agent_id.is_empty() {
            continue;
        }
        let agent = assistant.settings.get_agent(agent_id)?;
        match agent {
            Some(agent) if agent.active => {}
            Some(_) => {
                return Err(AssistantError::validation(format!(
                    "Agent is inactive: {agent_id}"
                )))
            }
            None => {
                return Err(AssistantError::validation(format!(
                    "Agent not found: {agent_id}"
                )))
            }
        }
    }
    if let Some(skill_id) = settings
        .review_skill_id
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        let item = assistant.settings.get_library_item(skill_id)?;
        if !matches!(
            item,
            Some(item) if item.item_type == LibraryItemType::ReviewSkill
        ) {
            return Err(AssistantError::validation(format!(
                "Review skill not found: {skill_id}"
            )));
        }
    }
    Ok(())
}

fn validate_git_result(
    assistant: &Assistant,
    scope: SettingsProposalScope,
    settings: &PartialGitSettings,
) -> AssistantResult<()> {
    let filtered = if scope == SettingsProposalScope::Group {
        Settings::without_project_only(settings)
    } else {
        settings.clone()
    };
    let value = serde_json::to_value(&filtered)?;
    Settings::validate_git_settings(&value)?;
    validate_git_references(assistant, &filtered)?;
    Ok(())
}

fn merge_git_settings(
    current: &PartialGitSettings,
    patch: Option<&PartialGitSettings>,
    reset: &[String],
    allowed_fields: &[&str],
) -> AssistantResult<PartialGitSettings> {
    let mut object = match serde_json::to_value(current)? {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    if let Some(patch) = patch {
        match serde_json::to_value(patch)? {
            Value::Object(map) => {
                for (key, value) in map {
                    if !allowed_fields.contains(&key.as_str()) {
                        return Err(AssistantError::validation(format!(
                            "Field is not allowed here: {key}"
                        )));
                    }
                    object.insert(key, value);
                }
            }
            _ => return Err(AssistantError::validation("Invalid git settings patch")),
        }
    }
    for key in reset {
        if !allowed_fields.contains(&key.as_str()) {
            return Err(AssistantError::validation(format!(
                "Unknown git setting reset key: {key}"
            )));
        }
        object.remove(key);
    }
    let partial: PartialGitSettings = serde_json::from_value(Value::Object(object))?;
    Ok(partial)
}

fn git_field_value(partial: &Value, field: &str) -> Value {
    partial.get(field).cloned().unwrap_or(Value::Null)
}

fn git_diff(
    prefix: &str,
    before: &PartialGitSettings,
    after: &PartialGitSettings,
    fields: &[&str],
) -> AssistantResult<Vec<SettingsDiffEntry>> {
    let before_value = serde_json::to_value(before)?;
    let after_value = serde_json::to_value(after)?;
    let mut entries = Vec::new();
    for field in fields {
        let before = git_field_value(&before_value, field);
        let after = git_field_value(&after_value, field);
        if before != after {
            entries.push(SettingsDiffEntry {
                label: (*field).to_string(),
                path: format!("{prefix}.{field}"),
                before,
                after,
            });
        }
    }
    Ok(entries)
}

fn merge_diff_entries(diff: &mut Vec<SettingsDiffEntry>, entries: Vec<SettingsDiffEntry>) {
    for entry in entries {
        if let Some(existing) = diff.iter_mut().find(|item| item.path == entry.path) {
            existing.after = entry.after;
            if existing.before == existing.after {
                let path = existing.path.clone();
                diff.retain(|item| item.path != path);
            }
        } else {
            diff.push(entry);
        }
    }
}

fn target_current_git_settings(target: &CapturedTarget<'_>) -> AssistantResult<PartialGitSettings> {
    match target.scope {
        SettingsProposalScope::Global => Ok(target.global_git_settings.clone()),
        SettingsProposalScope::Group | SettingsProposalScope::Project => {
            let project = target
                .project
                .as_ref()
                .ok_or_else(|| AssistantError::validation("Target project not found"))?;
            Ok(Settings::parse_stored_git_settings(&project.git_settings))
        }
        _ => Err(AssistantError::validation(
            "Git settings are not available for this scope",
        )),
    }
}

fn set_target_git_settings(
    target: &mut CapturedTarget<'_>,
    settings: &PartialGitSettings,
) -> AssistantResult<()> {
    match target.scope {
        SettingsProposalScope::Global => {
            target.global_git_settings = settings.clone();
            Ok(())
        }
        SettingsProposalScope::Group | SettingsProposalScope::Project => {
            let project = target
                .project
                .as_mut()
                .ok_or_else(|| AssistantError::validation("Target project not found"))?;
            project.git_settings = serde_json::to_value(settings)?;
            Ok(())
        }
        _ => Err(AssistantError::validation(
            "Git settings are not available for this scope",
        )),
    }
}

fn validate_app_setting_value(key: &str, value: &str) -> AssistantResult<()> {
    match key {
        "agent_cli_install" => {
            if ["ask", "auto", "never"].contains(&value) {
                Ok(())
            } else {
                Err(AssistantError::validation("Unknown install mode"))
            }
        }
        "command_slots" => {
            let valid = value.is_empty()
                || value
                    .parse::<u32>()
                    .map(|limit| (1..=999).contains(&limit) && limit.to_string() == value)
                    .unwrap_or(false);
            if valid {
                Ok(())
            } else {
                Err(AssistantError::validation(
                    "command_slots must be empty or an integer from 1 to 999",
                ))
            }
        }
        "improvement-notes" => Ok(()),
        _ => Err(AssistantError::not_found("Unknown setting")),
    }
}

fn op_app_setting(
    target: &mut CapturedTarget<'_>,
    key: &str,
    value: &str,
) -> AssistantResult<Vec<SettingsDiffEntry>> {
    validate_app_setting_value(key, value)?;
    let before = target.app_settings.get(key).cloned().unwrap_or_default();
    target
        .app_settings
        .insert(key.to_string(), value.to_string());
    if before == value {
        return Ok(Vec::new());
    }
    Ok(vec![SettingsDiffEntry {
        label: key.to_string(),
        path: format!("app_settings.{key}"),
        before: json!(before),
        after: json!(value),
    }])
}

fn op_global_git_settings(
    target: &mut CapturedTarget<'_>,
    patch: Option<&crate::models::GitSettingsPatch>,
    reset: &[String],
) -> AssistantResult<Vec<SettingsDiffEntry>> {
    let current = target.global_git_settings.clone();
    let after = merge_git_settings(
        &current,
        patch.map(|patch| &patch.0),
        reset,
        GIT_SETTING_FIELDS,
    )?;
    validate_git_result(target.assistant, SettingsProposalScope::Global, &after)?;
    set_target_git_settings(target, &after)?;
    git_diff("global_git_settings", &current, &after, GIT_SETTING_FIELDS)
}

fn op_role_agents(
    target: &mut CapturedTarget<'_>,
    patch: Option<&crate::models::RoleAgentSettingsPatch>,
    reset: &[String],
) -> AssistantResult<Vec<SettingsDiffEntry>> {
    let scope = target.scope;
    let current = target_current_git_settings(target)?;
    let patch_partial = match patch {
        Some(patch) => Some(
            serde_json::from_value::<PartialGitSettings>(serde_json::to_value(patch)?)
                .map_err(|error| AssistantError::validation(error.to_string()))?,
        ),
        None => None,
    };
    let after = merge_git_settings(
        &current,
        patch_partial.as_ref(),
        reset,
        &crate::models::RoleAgentSettingsPatch::FIELDS,
    )?;
    let after = if scope == SettingsProposalScope::Group {
        Settings::without_project_only(&after)
    } else {
        after
    };
    validate_git_result(target.assistant, scope, &after)?;
    set_target_git_settings(target, &after)?;
    let prefix = git_settings_prefix(scope);
    git_diff(
        prefix,
        &current_for_diff(scope, &current),
        &after,
        &crate::models::RoleAgentSettingsPatch::FIELDS,
    )
}

fn op_queue_orchestrator(
    target: &mut CapturedTarget<'_>,
    patch: Option<&crate::models::QueueOrchestratorSettingsPatch>,
    reset: &[String],
) -> AssistantResult<Vec<SettingsDiffEntry>> {
    let scope = target.scope;
    let current = target_current_git_settings(target)?;
    let patch_partial = match patch {
        Some(patch) => Some(
            serde_json::from_value::<PartialGitSettings>(serde_json::to_value(patch)?)
                .map_err(|error| AssistantError::validation(error.to_string()))?,
        ),
        None => None,
    };
    let after = merge_git_settings(
        &current,
        patch_partial.as_ref(),
        reset,
        &crate::models::QueueOrchestratorSettingsPatch::FIELDS,
    )?;
    let after = if scope == SettingsProposalScope::Group {
        Settings::without_project_only(&after)
    } else {
        after
    };
    validate_git_result(target.assistant, scope, &after)?;
    set_target_git_settings(target, &after)?;
    let prefix = git_settings_prefix(scope);
    git_diff(
        prefix,
        &current_for_diff(scope, &current),
        &after,
        &crate::models::QueueOrchestratorSettingsPatch::FIELDS,
    )
}

fn git_settings_prefix(scope: SettingsProposalScope) -> &'static str {
    match scope {
        SettingsProposalScope::Group => "group.git_settings",
        SettingsProposalScope::Project => "project.git_settings",
        _ => "global_git_settings",
    }
}

fn current_for_diff(
    scope: SettingsProposalScope,
    current: &PartialGitSettings,
) -> PartialGitSettings {
    if scope == SettingsProposalScope::Group {
        Settings::without_project_only(current)
    } else {
        current.clone()
    }
}

fn feedback_values_with_own(
    target: &CapturedTarget<'_>,
    own: &FeedbackSettingsPatch,
) -> AssistantResult<FeedbackSettings> {
    let empty = FeedbackSettingsPatch::default();
    match target.scope {
        SettingsProposalScope::Global => {
            Ok(
                resolve_feedback_settings_state(FeedbackSettingsScope::Global, &empty, &empty, own)
                    .values,
            )
        }
        SettingsProposalScope::Group => Ok(resolve_feedback_settings_state(
            FeedbackSettingsScope::Group,
            &empty,
            own,
            &target.feedback_global_own,
        )
        .values),
        SettingsProposalScope::Project => Ok(resolve_feedback_settings_state(
            FeedbackSettingsScope::Project,
            own,
            &target.feedback_group_own,
            &target.feedback_global_own,
        )
        .values),
        _ => Err(AssistantError::validation(
            "Feedback settings are not available for this scope",
        )),
    }
}

fn op_feedback_settings(
    target: &mut CapturedTarget<'_>,
    settings_patch: Option<&FeedbackSettingsPatch>,
    reset: &[String],
) -> AssistantResult<Vec<SettingsDiffEntry>> {
    feedback_scope_for(target.scope)?;
    let mut reset_keys = Vec::with_capacity(reset.len());
    for key in reset {
        let parsed = FeedbackSettingKey::parse(key).ok_or_else(|| {
            AssistantError::validation(format!("Unknown feedback setting: {key}"))
        })?;
        reset_keys.push(parsed);
    }
    let normalized = match settings_patch {
        Some(patch) => {
            Some(patch.validate(&|id| Ok(target.assistant.settings.get_agent(id)?.is_some()))?)
        }
        None => None,
    };
    let current = target.feedback_own.clone();
    let mut after_own = current.clone();
    for key in &reset_keys {
        after_own.clear(*key);
    }
    if let Some(patch) = &normalized {
        after_own.apply(patch);
    }
    let before_values = feedback_values_with_own(target, &current)?;
    let after_values = feedback_values_with_own(target, &after_own)?;
    target.feedback_own = after_own;
    let before_value = serde_json::to_value(&before_values)?;
    let after_value = serde_json::to_value(&after_values)?;
    let mut entries = Vec::new();
    for field in FEEDBACK_SETTING_FIELDS {
        let before = before_value.get(field).cloned().unwrap_or(Value::Null);
        let after = after_value.get(field).cloned().unwrap_or(Value::Null);
        if before != after {
            entries.push(SettingsDiffEntry {
                label: field.to_string(),
                path: format!("feedback_settings.{field}"),
                before,
                after,
            });
        }
    }
    Ok(entries)
}

fn op_project_update(
    target: &mut CapturedTarget<'_>,
    patch: &crate::models::ProjectUpdatePatch,
) -> AssistantResult<Vec<SettingsDiffEntry>> {
    let assistant = target.assistant;
    let scope = target.scope;
    let id = target
        .target_id
        .clone()
        .ok_or_else(|| AssistantError::validation("target_id is required"))?;
    let expected_kind = if scope == SettingsProposalScope::Group {
        ProjectKind::Group
    } else {
        ProjectKind::Project
    };
    let current = target
        .project
        .clone()
        .filter(|project| project.kind == expected_kind)
        .ok_or_else(|| AssistantError::validation("Target not found"))?;
    let prefix = if scope == SettingsProposalScope::Group {
        "group"
    } else {
        "project"
    };
    let mut entries = Vec::new();
    let mut changed = false;

    if let Some(name) = &patch.name {
        changed = true;
        let trimmed = name.trim().to_string();
        if trimmed.is_empty() {
            return Err(AssistantError::validation("Укажите название"));
        }
        if trimmed != current.name {
            entries.push(SettingsDiffEntry {
                label: "Название".to_string(),
                path: format!("{prefix}.name"),
                before: json!(current.name),
                after: json!(trimmed),
            });
        }
        if let Some(project) = target.project.as_mut() {
            project.name = trimmed;
        }
    }
    if let Some(key) = &patch.key {
        changed = true;
        if scope == SettingsProposalScope::Group {
            return Err(AssistantError::validation("Groups have no key"));
        }
        let Some(raw) = key else {
            return Err(AssistantError::validation("Key must not be empty"));
        };
        let key = raw.trim().to_string();
        validate_unique_key(assistant, &key, Some(&id))?;
        if current.key.as_deref() != Some(key.as_str()) {
            entries.push(SettingsDiffEntry {
                label: "@key".to_string(),
                path: format!("{prefix}.key"),
                before: json!(current.key),
                after: json!(key),
            });
        }
        if let Some(project) = target.project.as_mut() {
            project.key = Some(key);
        }
    }
    if let Some(group_id) = &patch.group_id {
        changed = true;
        if scope == SettingsProposalScope::Group {
            return Err(AssistantError::validation("Groups cannot be nested"));
        }
        let next = match group_id {
            None => None,
            Some(value) if value.trim().is_empty() => {
                return Err(AssistantError::validation("Группа не найдена"));
            }
            Some(value) => {
                if value == &id {
                    return Err(AssistantError::validation(
                        "Группа не может входить в саму себя",
                    ));
                }
                let group = assistant
                    .projects
                    .get_project(value)?
                    .filter(|project| project.kind == ProjectKind::Group)
                    .ok_or_else(|| AssistantError::validation("Группа не найдена"))?;
                Some(group.id)
            }
        };
        if current.group_id != next {
            entries.push(SettingsDiffEntry {
                label: "Группа".to_string(),
                path: format!("{prefix}.group_id"),
                before: json!(current.group_id),
                after: json!(next),
            });
        }
        if let Some(project) = target.project.as_mut() {
            project.group_id = next;
        }
    }
    if let Some(description) = &patch.description {
        changed = true;
        if description != &current.description {
            entries.push(SettingsDiffEntry {
                label: "Описание".to_string(),
                path: format!("{prefix}.description"),
                before: json!(current.description),
                after: json!(description),
            });
        }
        if let Some(project) = target.project.as_mut() {
            project.description = description.clone();
        }
    }
    if let Some(default_agent_id) = &patch.default_agent_id {
        changed = true;
        let next = match default_agent_id {
            None => None,
            Some(value) if value.trim().is_empty() => None,
            Some(value) => {
                if assistant.settings.get_agent(value)?.is_none() {
                    return Err(AssistantError::validation(format!(
                        "Agent not found: {value}"
                    )));
                }
                Some(value.clone())
            }
        };
        if current.default_agent_id != next {
            entries.push(SettingsDiffEntry {
                label: "Агент по умолчанию".to_string(),
                path: format!("{prefix}.default_agent_id"),
                before: json!(current.default_agent_id),
                after: json!(next),
            });
        }
        if let Some(project) = target.project.as_mut() {
            project.default_agent_id = next;
        }
    }
    if let Some(hide_from_git) = patch.hide_from_git {
        changed = true;
        if hide_from_git != current.hide_from_git {
            entries.push(SettingsDiffEntry {
                label: "Скрыть из Git".to_string(),
                path: format!("{prefix}.hide_from_git"),
                before: json!(current.hide_from_git),
                after: json!(hide_from_git),
            });
        }
        if let Some(project) = target.project.as_mut() {
            project.hide_from_git = hide_from_git;
        }
    }
    if let Some(extra_env) = &patch.extra_env {
        changed = true;
        validate_extra_env_patch(extra_env)?;
        let mut config = current.config.as_object().cloned().unwrap_or_default();
        let mut current_env = config
            .get("extra_env")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (key, value) in extra_env {
            let before = current_env.get(key).cloned().unwrap_or(Value::Null);
            let after = match value {
                Some(value) => Value::String(value.clone()),
                None => Value::Null,
            };
            if before != after {
                entries.push(SettingsDiffEntry {
                    label: format!("extra_env.{key}"),
                    path: format!("{prefix}.config.extra_env.{key}"),
                    before,
                    after,
                });
            }
            match value {
                Some(value) => {
                    current_env.insert(key.clone(), Value::String(value.clone()));
                }
                None => {
                    current_env.remove(key);
                }
            }
        }
        config.insert("extra_env".to_string(), Value::Object(current_env));
        if let Some(project) = target.project.as_mut() {
            project.config = Value::Object(config);
        }
    }
    if patch.git_settings.is_some() || !patch.git_settings_reset.is_empty() {
        changed = true;
        let current_own = Settings::parse_stored_git_settings(&current.git_settings);
        let merged = merge_git_settings(
            &current_own,
            patch.git_settings.as_ref().map(|patch| &patch.0),
            &patch.git_settings_reset,
            GIT_SETTING_FIELDS,
        )?;
        let after = if scope == SettingsProposalScope::Group {
            Settings::without_project_only(&merged)
        } else {
            merged
        };
        validate_git_result(assistant, scope, &after)?;
        set_target_git_settings(target, &after)?;
        let before = current_for_diff(scope, &current_own);
        let fields: Vec<&str> = if scope == SettingsProposalScope::Group {
            GIT_SETTING_FIELDS
                .iter()
                .copied()
                .filter(|field| !PROJECT_ONLY_KEYS.contains(field))
                .collect()
        } else {
            GIT_SETTING_FIELDS.to_vec()
        };
        entries.extend(git_diff(
            &format!("{prefix}.git_settings"),
            &before,
            &after,
            &fields,
        )?);
    }
    if !changed {
        return Err(AssistantError::validation("project_update has no changes"));
    }
    Ok(entries)
}

fn op_source_update(
    target: &mut CapturedTarget<'_>,
    patch: &crate::models::SourceUpdatePatch,
) -> AssistantResult<Vec<SettingsDiffEntry>> {
    let assistant = target.assistant;
    let id = target
        .target_id
        .clone()
        .ok_or_else(|| AssistantError::validation("target_id is required"))?;
    let current = target
        .project
        .clone()
        .filter(|project| project.kind == ProjectKind::Source)
        .ok_or_else(|| AssistantError::validation("Source not found"))?;
    let mut entries = Vec::new();
    let mut changed = false;

    if let Some(name) = &patch.name {
        changed = true;
        let trimmed = name.trim().to_string();
        if trimmed.is_empty() {
            return Err(AssistantError::validation("Укажите название"));
        }
        if trimmed != current.name {
            entries.push(SettingsDiffEntry {
                label: "Название".to_string(),
                path: "source.name".to_string(),
                before: json!(current.name),
                after: json!(trimmed),
            });
        }
        if let Some(source) = target.project.as_mut() {
            source.name = trimmed;
        }
    }
    if let Some(key) = &patch.key {
        changed = true;
        let Some(raw) = key else {
            return Err(AssistantError::validation("Key must not be empty"));
        };
        let key = raw.trim().to_string();
        validate_unique_key(assistant, &key, Some(&id))?;
        if current.key.as_deref() != Some(key.as_str()) {
            entries.push(SettingsDiffEntry {
                label: "@key".to_string(),
                path: "source.key".to_string(),
                before: json!(current.key),
                after: json!(key),
            });
        }
        if let Some(source) = target.project.as_mut() {
            source.key = Some(key);
        }
    }
    if let Some(group_id) = &patch.group_id {
        changed = true;
        match group_id {
            None => {
                if current.group_id.is_some() {
                    entries.push(SettingsDiffEntry {
                        label: "Группа".to_string(),
                        path: "source.group_id".to_string(),
                        before: json!(current.group_id),
                        after: Value::Null,
                    });
                }
                if let Some(source) = target.project.as_mut() {
                    source.group_id = None;
                }
            }
            Some(_) => {
                return Err(AssistantError::validation(
                    "В группу можно добавить только проект",
                ));
            }
        }
    }
    if let Some(description) = &patch.description {
        changed = true;
        if description != &current.description {
            entries.push(SettingsDiffEntry {
                label: "Описание".to_string(),
                path: "source.description".to_string(),
                before: json!(current.description),
                after: json!(description),
            });
        }
        if let Some(source) = target.project.as_mut() {
            source.description = description.clone();
        }
    }
    if let Some(connection_id) = &patch.connection_id {
        changed = true;
        let next = match connection_id {
            None => None,
            Some(value) if value.trim().is_empty() => None,
            Some(value) => {
                if assistant.integrations_repo.get_connection(value)?.is_none() {
                    return Err(AssistantError::validation(format!(
                        "Connection not found: {value}"
                    )));
                }
                Some(value.clone())
            }
        };
        if current.connection_id != next {
            entries.push(SettingsDiffEntry {
                label: "Подключение".to_string(),
                path: "source.connection_id".to_string(),
                before: json!(current.connection_id),
                after: json!(next),
            });
        }
        if let Some(source) = target.project.as_mut() {
            source.connection_id = next;
        }
    }
    if let Some(docs_config) = &patch.docs_config {
        changed = true;
        if !docs_config.is_object() {
            return Err(AssistantError::validation("Invalid docs config"));
        }
        if &current.docs_config != docs_config {
            entries.push(SettingsDiffEntry {
                label: "Настройки документации".to_string(),
                path: "source.docs_config".to_string(),
                before: current.docs_config.clone(),
                after: docs_config.clone(),
            });
        }
        if let Some(source) = target.project.as_mut() {
            source.docs_config = docs_config.clone();
        }
    }
    if let Some(docs_selection) = &patch.docs_selection {
        changed = true;
        for item in docs_selection {
            if item.id.is_empty() || item.id.chars().count() > 512 {
                return Err(AssistantError::validation("Invalid document selection"));
            }
            if let Some(excluded) = &item.excluded_ids {
                for id in excluded {
                    if id.is_empty() || id.chars().count() > 512 {
                        return Err(AssistantError::validation("Invalid document selection"));
                    }
                }
            }
        }
        let before = serde_json::to_value(&current.docs_selection)?;
        let after = serde_json::to_value(docs_selection)?;
        if before != after {
            entries.push(SettingsDiffEntry {
                label: "Выбранные разделы".to_string(),
                path: "source.docs_selection".to_string(),
                before,
                after,
            });
        }
        if let Some(source) = target.project.as_mut() {
            source.docs_selection = docs_selection.clone();
        }
    }
    if !changed {
        return Err(AssistantError::validation("source_update has no changes"));
    }
    Ok(entries)
}

fn validate_group_project(
    assistant: &Assistant,
    group_id: &str,
    project_id: &str,
    field: &str,
) -> AssistantResult<()> {
    if project_id.trim().is_empty() {
        return Err(AssistantError::validation(format!("{field} is required")));
    }
    let valid = assistant
        .projects
        .get_project(project_id)?
        .is_some_and(|project| {
            project.kind == ProjectKind::Project && project.group_id.as_deref() == Some(group_id)
        });
    if !valid {
        return Err(AssistantError::validation(format!(
            "{field} must reference a project of the group"
        )));
    }
    Ok(())
}

fn require_group_target(target: &CapturedTarget<'_>) -> AssistantResult<Project> {
    target
        .project
        .clone()
        .filter(|project| project.kind == ProjectKind::Group)
        .ok_or_else(|| AssistantError::validation("Group not found"))
}

#[allow(clippy::too_many_arguments)]
fn op_group_repo_link_create(
    target: &mut CapturedTarget<'_>,
    upstream_project_id: &str,
    target_project_id: &str,
    position: Option<i64>,
    copy_files: Option<&Vec<GroupRepoLinkCopyRule>>,
    after_complete: Option<&str>,
    before_start: Option<&str>,
    before_finish: Option<&str>,
) -> AssistantResult<Vec<SettingsDiffEntry>> {
    let assistant = target.assistant;
    let group_id = target
        .target_id
        .clone()
        .ok_or_else(|| AssistantError::validation("target_id is required"))?;
    let group = require_group_target(target)?;
    validate_group_project(
        assistant,
        &group.id,
        upstream_project_id,
        "upstream_project_id",
    )?;
    validate_group_project(assistant, &group.id, target_project_id, "target_project_id")?;
    if upstream_project_id == target_project_id {
        return Err(AssistantError::validation(
            "upstream_project_id and target_project_id must be different",
        ));
    }
    if let Some(position) = position {
        if position < 0 {
            return Err(AssistantError::validation(
                "position must be a non-negative integer",
            ));
        }
    }
    let copy_files = copy_files.cloned().unwrap_or_default();
    validate_copy_files(&copy_files)?;
    let duplicate = target.repo_links.iter().any(|link| {
        link.upstream_project_id == upstream_project_id
            && link.target_project_id == target_project_id
    });
    if duplicate {
        return Err(AssistantError::conflict("Repo link already exists"));
    }
    let after = json!({
        "upstream_project_id": upstream_project_id,
        "target_project_id": target_project_id,
        "position": position,
        "copy_files": copy_files,
        "after_complete": after_complete.unwrap_or_default(),
        "before_start": before_start.unwrap_or_default(),
        "before_finish": before_finish.unwrap_or_default(),
    });
    let next_index = target.repo_links.len();
    let next_position = position.unwrap_or_else(|| {
        target
            .repo_links
            .iter()
            .map(|link| link.position)
            .max()
            .map_or(0, |value| value + 1)
    });
    target.repo_links.push(GroupRepoLink {
        id: format!("pending-link-{}", next_index + 1),
        group_id,
        upstream_project_id: upstream_project_id.to_string(),
        target_project_id: target_project_id.to_string(),
        position: next_position,
        copy_files,
        after_complete: after_complete.unwrap_or_default().to_string(),
        before_start: before_start.unwrap_or_default().to_string(),
        before_finish: before_finish.unwrap_or_default().to_string(),
        created_at: String::new(),
        updated_at: String::new(),
    });
    Ok(vec![SettingsDiffEntry {
        label: "Связка репозиториев".to_string(),
        path: format!("group_repo_links.{upstream_project_id}->{target_project_id}"),
        before: Value::Null,
        after,
    }])
}

fn op_group_repo_link_update(
    target: &mut CapturedTarget<'_>,
    link_id: &str,
    patch: &plangent_projects::models::GroupRepoLinkPatch,
) -> AssistantResult<Vec<SettingsDiffEntry>> {
    let assistant = target.assistant;
    let group = require_group_target(target)?;
    let current = target
        .repo_links
        .iter()
        .find(|link| link.id == link_id && link.group_id == group.id)
        .cloned()
        .ok_or_else(|| AssistantError::validation("Repo link not found in group"))?;
    let upstream = patch
        .upstream_project_id
        .clone()
        .unwrap_or_else(|| current.upstream_project_id.clone());
    let target_project_id = patch
        .target_project_id
        .clone()
        .unwrap_or_else(|| current.target_project_id.clone());
    let position = patch.position.unwrap_or(current.position);
    if position < 0 {
        return Err(AssistantError::validation(
            "position must be a non-negative integer",
        ));
    }
    let copy_files = patch
        .copy_files
        .clone()
        .unwrap_or_else(|| current.copy_files.clone());
    validate_copy_files(&copy_files)?;
    validate_group_project(assistant, &group.id, &upstream, "upstream_project_id")?;
    validate_group_project(
        assistant,
        &group.id,
        &target_project_id,
        "target_project_id",
    )?;
    if upstream == target_project_id {
        return Err(AssistantError::validation(
            "upstream_project_id and target_project_id must be different",
        ));
    }
    let duplicate = target.repo_links.iter().any(|link| {
        link.id != current.id
            && link.upstream_project_id == upstream
            && link.target_project_id == target_project_id
    });
    if duplicate {
        return Err(AssistantError::conflict("Repo link already exists"));
    }
    let after_complete = patch
        .after_complete
        .clone()
        .unwrap_or_else(|| current.after_complete.clone());
    let before_start = patch
        .before_start
        .clone()
        .unwrap_or_else(|| current.before_start.clone());
    let before_finish = patch
        .before_finish
        .clone()
        .unwrap_or_else(|| current.before_finish.clone());

    let mut entries = Vec::new();
    let mut push = |label: &str, field: &str, before: Value, after: Value| {
        if before != after {
            entries.push(SettingsDiffEntry {
                label: label.to_string(),
                path: format!("group_repo_links.{link_id}.{field}"),
                before,
                after,
            });
        }
    };
    push(
        "upstream_project_id",
        "upstream_project_id",
        json!(current.upstream_project_id),
        json!(upstream),
    );
    push(
        "target_project_id",
        "target_project_id",
        json!(current.target_project_id),
        json!(target_project_id),
    );
    push(
        "position",
        "position",
        json!(current.position),
        json!(position),
    );
    push(
        "copy_files",
        "copy_files",
        serde_json::to_value(&current.copy_files)?,
        serde_json::to_value(&copy_files)?,
    );
    push(
        "after_complete",
        "after_complete",
        json!(current.after_complete),
        json!(after_complete),
    );
    push(
        "before_start",
        "before_start",
        json!(current.before_start),
        json!(before_start),
    );
    push(
        "before_finish",
        "before_finish",
        json!(current.before_finish),
        json!(before_finish),
    );
    if let Some(link) = target.repo_links.iter_mut().find(|link| link.id == link_id) {
        link.upstream_project_id = upstream;
        link.target_project_id = target_project_id;
        link.position = position;
        link.copy_files = copy_files;
        link.after_complete = after_complete;
        link.before_start = before_start;
        link.before_finish = before_finish;
    }
    Ok(entries)
}

fn op_group_repo_link_delete(
    target: &mut CapturedTarget<'_>,
    link_id: &str,
) -> AssistantResult<Vec<SettingsDiffEntry>> {
    let group = require_group_target(target)?;
    let current = target
        .repo_links
        .iter()
        .find(|link| link.id == link_id && link.group_id == group.id)
        .cloned()
        .ok_or_else(|| AssistantError::validation("Repo link not found in group"))?;
    let initial = target
        .initial_repo_links
        .iter()
        .find(|link| link.id == link_id && link.group_id == group.id)
        .cloned()
        .unwrap_or(current);
    target.repo_links.retain(|link| link.id != link_id);
    Ok(vec![SettingsDiffEntry {
        label: "Удаление связки репозиториев".to_string(),
        path: format!("group_repo_links.{link_id}"),
        before: serde_json::to_value(initial)?,
        after: Value::Null,
    }])
}

fn op_agent_update(
    target: &mut CapturedTarget<'_>,
    patch: &AgentUpdatePatch,
) -> AssistantResult<Vec<SettingsDiffEntry>> {
    let assistant = target.assistant;
    let current = target
        .agent
        .clone()
        .ok_or_else(|| AssistantError::validation("Agent not found"))?;
    patch.to_agent_patch().validate()?;
    if let Some(name) = &patch.name {
        let duplicate = assistant
            .settings
            .list_agents(false)?
            .into_iter()
            .any(|agent| agent.id != current.id && agent.name == *name);
        if duplicate {
            return Err(AssistantError::validation(
                "Агент с таким названием уже есть",
            ));
        }
    }
    let mut entries = Vec::new();
    let mut push = |label: &str, field: &str, before: Value, after: Value| {
        if before != after {
            entries.push(SettingsDiffEntry {
                label: label.to_string(),
                path: format!("agent.{field}"),
                before,
                after,
            });
        }
    };
    if let Some(name) = &patch.name {
        push("Название", "name", json!(current.name), json!(name));
    }
    if let Some(model) = &patch.model {
        push("Модель", "model", json!(current.model), json!(model));
    }
    if let Some(effort) = &patch.reasoning_effort {
        push(
            "Глубина рассуждений",
            "reasoning_effort",
            json!(current.reasoning_effort),
            json!(effort),
        );
    }
    if let Some(use_proxy) = patch.use_proxy {
        push(
            "Использовать прокси",
            "use_proxy",
            json!(current.use_proxy),
            json!(use_proxy),
        );
    }
    if let Some(active) = patch.active {
        push("Активен", "active", json!(current.active), json!(active));
    }
    if patch.name.is_none()
        && patch.model.is_none()
        && patch.reasoning_effort.is_none()
        && patch.use_proxy.is_none()
        && patch.active.is_none()
    {
        return Err(AssistantError::validation("agent_update has no changes"));
    }
    if let Some(agent) = target.agent.as_mut() {
        if let Some(name) = &patch.name {
            agent.name = name.clone();
        }
        if let Some(model) = &patch.model {
            agent.model = model.clone();
        }
        if let Some(effort) = &patch.reasoning_effort {
            agent.reasoning_effort = effort.clone();
        }
        if let Some(use_proxy) = patch.use_proxy {
            agent.use_proxy = use_proxy;
        }
        if let Some(active) = patch.active {
            agent.active = active;
        }
    }
    Ok(entries)
}

fn check_scope_allows(scope: SettingsProposalScope, op: &SettingsChangeOp) -> AssistantResult<()> {
    let allowed = match op {
        SettingsChangeOp::AppSetting { .. } | SettingsChangeOp::GlobalGitSettings { .. } => {
            scope == SettingsProposalScope::Global
        }
        SettingsChangeOp::RoleAgentsUpdate { .. }
        | SettingsChangeOp::QueueOrchestratorUpdate { .. }
        | SettingsChangeOp::FeedbackSettingsUpdate { .. } => matches!(
            scope,
            SettingsProposalScope::Global
                | SettingsProposalScope::Group
                | SettingsProposalScope::Project
        ),
        SettingsChangeOp::ProjectUpdate { .. } => matches!(
            scope,
            SettingsProposalScope::Group | SettingsProposalScope::Project
        ),
        SettingsChangeOp::SourceUpdate { .. } => scope == SettingsProposalScope::Source,
        SettingsChangeOp::GroupRepoLinkCreate { .. }
        | SettingsChangeOp::GroupRepoLinkUpdate { .. }
        | SettingsChangeOp::GroupRepoLinkDelete { .. } => scope == SettingsProposalScope::Group,
        SettingsChangeOp::AgentUpdate { .. } => scope == SettingsProposalScope::Agent,
    };
    if !allowed {
        return Err(AssistantError::validation(format!(
            "Operation is not allowed for scope {}",
            scope.as_str()
        )));
    }
    Ok(())
}

pub(crate) struct ProposalPlan {
    pub target_name: Option<String>,
    pub snapshot: Value,
    pub diff: Vec<SettingsDiffEntry>,
}

pub(crate) fn validate_and_plan(
    assistant: &Assistant,
    input: &CreateSettingsProposalInput,
) -> AssistantResult<ProposalPlan> {
    let source = FacadeState { assistant };
    validate_and_plan_with_source(assistant, &source, input)
}

fn validate_and_plan_with_source(
    assistant: &Assistant,
    source: &dyn StateSource,
    input: &CreateSettingsProposalInput,
) -> AssistantResult<ProposalPlan> {
    if input.explanation.trim().is_empty() {
        return Err(AssistantError::validation("Explanation is required"));
    }
    if input.operations.is_empty() {
        return Err(AssistantError::validation(
            "At least one operation is required",
        ));
    }
    let target_id = match input.scope {
        SettingsProposalScope::Global => {
            if input.target_id.is_some() {
                return Err(AssistantError::validation(
                    "Global scope must not have target_id",
                ));
            }
            None
        }
        scope => {
            let Some(value) = input
                .target_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            else {
                return Err(AssistantError::validation(format!(
                    "target_id is required for scope {}",
                    scope.as_str()
                )));
            };
            Some(value.to_string())
        }
    };

    if input.scope == SettingsProposalScope::Agent && input.operations.len() != 1 {
        return Err(AssistantError::validation(
            "Agent proposals must contain exactly one agent_update operation",
        ));
    }

    let mut target = capture_target(assistant, source, input.scope, target_id.as_deref())?;
    let target_name = target.target_name.clone();
    let snapshot = build_snapshot_from_captured(&target)?;
    let mut diff: Vec<SettingsDiffEntry> = Vec::new();
    for op in &input.operations {
        check_scope_allows(input.scope, op)?;
        let entries = match op {
            SettingsChangeOp::AppSetting { key, value } => op_app_setting(&mut target, key, value)?,
            SettingsChangeOp::GlobalGitSettings { patch, reset } => {
                op_global_git_settings(&mut target, patch.as_ref(), reset)?
            }
            SettingsChangeOp::RoleAgentsUpdate { patch, reset } => {
                op_role_agents(&mut target, patch.as_ref(), reset)?
            }
            SettingsChangeOp::QueueOrchestratorUpdate { patch, reset } => {
                op_queue_orchestrator(&mut target, patch.as_ref(), reset)?
            }
            SettingsChangeOp::FeedbackSettingsUpdate { settings, reset } => {
                op_feedback_settings(&mut target, settings.as_ref(), reset)?
            }
            SettingsChangeOp::ProjectUpdate { patch } => op_project_update(&mut target, patch)?,
            SettingsChangeOp::SourceUpdate { patch } => op_source_update(&mut target, patch)?,
            SettingsChangeOp::GroupRepoLinkCreate {
                upstream_project_id,
                target_project_id,
                position,
                copy_files,
                after_complete,
                before_start,
                before_finish,
            } => op_group_repo_link_create(
                &mut target,
                upstream_project_id,
                target_project_id,
                *position,
                copy_files.as_ref(),
                after_complete.as_deref(),
                before_start.as_deref(),
                before_finish.as_deref(),
            )?,
            SettingsChangeOp::GroupRepoLinkUpdate { link_id, patch } => {
                let patch = patch.to_project_patch();
                op_group_repo_link_update(&mut target, link_id, &patch)?
            }
            SettingsChangeOp::GroupRepoLinkDelete { link_id } => {
                let entries = op_group_repo_link_delete(&mut target, link_id)?;
                let prefix = format!("group_repo_links.{link_id}.");
                diff.retain(|item| !item.path.starts_with(&prefix));
                entries
            }
            SettingsChangeOp::AgentUpdate { patch } => op_agent_update(&mut target, patch)?,
        };
        merge_diff_entries(&mut diff, entries);
    }

    Ok(ProposalPlan {
        target_name,
        snapshot,
        diff,
    })
}

pub(crate) fn new_stored_proposal(
    id: String,
    session_id: String,
    input: &CreateSettingsProposalInput,
    plan: ProposalPlan,
) -> StoredSettingsProposal {
    let target_id = if input.scope == SettingsProposalScope::Global {
        None
    } else {
        input
            .target_id
            .as_deref()
            .map(|value| value.trim().to_string())
    };
    let public_operations = input.operations.iter().map(redact_change_op).collect();
    let public_diff = plan.diff.iter().map(redact_diff_entry).collect();
    let public = SettingsProposalView {
        id,
        session_id,
        scope: input.scope,
        target_id,
        target_name: plan.target_name,
        explanation: input.explanation.trim().to_string(),
        operations: public_operations,
        diff: public_diff,
        status: SettingsProposalStatus::Pending,
        stale_reason: None,
        created_at: String::new(),
        updated_at: String::new(),
    };
    StoredSettingsProposal {
        public,
        before_snapshot: plan.snapshot,
        internal_operations: input.operations.clone(),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::sync::Arc;

    use plangent_agents::models::AgentSessionRecord;
    use plangent_agents::repositories::sqlite::{
        init_sqlite_schema as init_agents_schema, SqliteAgentSessionsRepository,
    };
    use plangent_agents::test_support::MockReviewSessionCleaner;
    use plangent_agents::{Agents, AgentsConfig};
    use plangent_chat::ports::ContextKeyResolver;
    use plangent_chat::{ChatService, ChatServiceConfig};
    use plangent_commands::Commands;
    use plangent_git::Git;
    use plangent_integrations::repositories::sqlite::init_sqlite_schema as init_integrations_schema;
    use plangent_integrations::Integrations;
    use plangent_platform::db::sqlite::SqliteDatabase;
    use plangent_platform::secrets::InMemoryVault;
    use plangent_projects::models::{ProjectKind, SourceType};
    use plangent_projects::repositories::sqlite::{
        init_sqlite_schema as init_projects_schema, SqliteProjectsRepository,
    };
    use plangent_projects::repositories::ActiveTasksCounter;
    use plangent_projects::{Project, Projects, ProjectsResult};
    use plangent_settings::repositories::sqlite::init_sqlite_schema as init_settings_schema;
    use plangent_settings::Settings;

    use super::*;
    use crate::models::ProjectUpdatePatch;

    struct NoTasks;

    impl ActiveTasksCounter for NoTasks {
        fn count_active_by_project(&self) -> ProjectsResult<HashMap<String, u64>> {
            Ok(HashMap::new())
        }
    }

    struct SimpleResolver;

    impl ContextKeyResolver for SimpleResolver {
        fn resolve_context_key(&self, session: &AgentSessionRecord) -> String {
            session.role.clone()
        }
    }

    fn minimal_assistant() -> Arc<Assistant> {
        let db = SqliteDatabase::open_in_memory().expect("open db");
        init_projects_schema(&db).expect("projects schema");
        init_settings_schema(&db).expect("settings schema");
        init_agents_schema(&db).expect("agents schema");
        init_integrations_schema(&db).expect("integrations schema");
        Assistant::init_sqlite_schema(&db).expect("assistant schema");
        let data_dir = std::env::temp_dir().join("plangent-assistant-proposal-test");
        let integrations = Arc::new(
            Integrations::with_sqlite(db.clone(), Arc::new(InMemoryVault::new()))
                .expect("integrations"),
        );
        let projects_repo = Arc::new(SqliteProjectsRepository::new(db.clone()));
        let projects = Arc::new(Projects::new(
            projects_repo,
            integrations,
            Git::default(),
            Arc::new(NoTasks),
            data_dir.clone(),
        ));
        let settings = Arc::new(Settings::with_sqlite(
            db.clone(),
            Arc::new(InMemoryVault::new()),
            projects.clone(),
        ));
        let agents = Arc::new(Agents::new(AgentsConfig {
            repository: Arc::new(SqliteAgentSessionsRepository::new(db.clone())),
            settings: settings.clone(),
            review_cleaner: Arc::new(MockReviewSessionCleaner::new()),
            callbacks: None,
            base_env: std::env::vars().collect(),
            data_dir: data_dir.clone(),
        }));
        let chat = Arc::new(ChatService::new(
            agents,
            Arc::new(Commands::new()),
            settings.clone(),
            projects.clone(),
            Arc::new(SimpleResolver),
            ChatServiceConfig {
                client_version: "1.0.0".to_string(),
                native_tool_hook_url: "http://127.0.0.1:3001/mcp/native-tool".to_string(),
                native_tool_bearer_token: "a".repeat(64),
            },
        ));
        Arc::new(Assistant::with_sqlite(
            db,
            chat,
            settings,
            projects,
            data_dir.join("help"),
            data_dir.join("assistant"),
        ))
    }

    fn project_with_description(description: &str) -> Project {
        Project {
            id: "project-1".to_string(),
            kind: ProjectKind::Project,
            name: "Проект".to_string(),
            key: Some("project".to_string()),
            repo_path: "/tmp/project".to_string(),
            group_id: None,
            icon: String::new(),
            description: description.to_string(),
            default_agent_id: None,
            config: json!({ "source_type": "folder" }),
            hide_from_git: false,
            clone_url: String::new(),
            host_project_path: String::new(),
            git_settings: json!({}),
            source_type: SourceType::Folder,
            connection_id: None,
            docs_config: json!({}),
            docs_selection: Vec::new(),
            sync_status: String::new(),
            last_sync_at: None,
            sync_stats: json!({}),
            created_at: String::new(),
        }
    }

    struct ChangingProjectSource {
        calls: Cell<usize>,
        before: Project,
        after: Project,
    }

    impl StateSource for ChangingProjectSource {
        fn project(&self, id: &str) -> AssistantResult<Option<Project>> {
            let call = self.calls.get();
            self.calls.set(call + 1);
            if id != self.before.id {
                return Ok(None);
            }
            Ok(Some(if call == 0 {
                self.before.clone()
            } else {
                self.after.clone()
            }))
        }

        fn repo_links(&self, _group_id: &str) -> AssistantResult<Vec<GroupRepoLink>> {
            Ok(Vec::new())
        }

        fn agent(&self, _id: &str) -> AssistantResult<Option<AgentRecord>> {
            Ok(None)
        }

        fn app_setting(&self, _key: &str) -> AssistantResult<String> {
            Ok(String::new())
        }

        fn global_git_settings(&self) -> AssistantResult<PartialGitSettings> {
            Ok(PartialGitSettings::default())
        }

        fn feedback_own(
            &self,
            _scope: SettingsProposalScope,
            _target_id: Option<&str>,
        ) -> AssistantResult<FeedbackSettingsPatch> {
            Ok(FeedbackSettingsPatch::default())
        }
    }

    #[test]
    fn proposal_plan_reads_one_target_state_for_diff_and_snapshot() {
        let assistant = minimal_assistant();
        let source = ChangingProjectSource {
            calls: Cell::new(0),
            before: project_with_description("before"),
            after: project_with_description("changed between reads"),
        };
        let input = CreateSettingsProposalInput {
            scope: SettingsProposalScope::Project,
            target_id: Some("project-1".to_string()),
            explanation: "Describe project".to_string(),
            operations: vec![SettingsChangeOp::ProjectUpdate {
                patch: ProjectUpdatePatch {
                    description: Some("after".to_string()),
                    ..ProjectUpdatePatch::default()
                },
            }],
        };
        let plan =
            validate_and_plan_with_source(&assistant, &source, &input).expect("plan proposal");
        assert_eq!(source.calls.get(), 1, "target is read once");
        assert_eq!(
            plan.snapshot["project"]["description"],
            json!("before"),
            "snapshot uses the captured target state"
        );
        let entry = plan
            .diff
            .iter()
            .find(|entry| entry.path == "project.description")
            .expect("description diff");
        assert_eq!(entry.before, json!("before"));
        assert_eq!(entry.after, json!("after"));
    }
}
