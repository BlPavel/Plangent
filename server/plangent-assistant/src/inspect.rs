//! Safe inspection of Plangent configuration for the Assistant.
//!
//! Reads only public domain facades, masks secret values of agent
//! environments and `project.config.extra_env`, never decrypts the proxy
//! password or integration secrets, and never reads `restriction_rules`.

use plangent_projects::models::{Project, ProjectKind};
use plangent_settings::models::{FeedbackSettingsScope, PartialGitSettings, ResolvedGitSettings};
use plangent_settings::Settings;

use crate::api::Assistant;
use crate::models::{
    AgentInspection, AppSettingsInspection, AssistantError, AssistantResult, ConnectionMetadata,
    GroupInspection, PlangentOverview, PlangentTargetSettings, ProjectInspection,
    SafeProxyMetadata, SettingsProposalScope,
};
use crate::redaction::mask_config_value;

fn app_settings(assistant: &Assistant) -> AssistantResult<AppSettingsInspection> {
    Ok(AppSettingsInspection {
        command_slots: assistant.settings.read_setting("command_slots")?.value,
        agent_cli_install: assistant.settings.read_setting("agent_cli_install")?.value,
        improvement_notes: assistant.settings.read_setting("improvement-notes")?.value,
    })
}

fn proxy_metadata(assistant: &Assistant) -> AssistantResult<SafeProxyMetadata> {
    let settings = assistant.settings.agent_proxy_settings()?;
    Ok(SafeProxyMetadata {
        url: settings.url,
        has_password: settings.has_password,
    })
}

fn connection_metadata(assistant: &Assistant) -> AssistantResult<Vec<ConnectionMetadata>> {
    let connections = assistant.integrations_repo.list_connections()?;
    Ok(connections
        .into_iter()
        .map(|connection| ConnectionMetadata {
            id: connection.id,
            name: connection.name,
            base_url: connection.base_url,
            code_host: connection.code_host,
            credential_mode: connection.credential_mode,
            auth_strategy: connection.auth_strategy,
        })
        .collect())
}

fn global_git_settings(assistant: &Assistant) -> AssistantResult<PartialGitSettings> {
    Ok(assistant.settings.global_git_settings()?)
}

fn global_effective_git_settings(global: &PartialGitSettings) -> ResolvedGitSettings {
    Settings::resolve_git_settings(
        &PartialGitSettings::default(),
        &PartialGitSettings::default(),
        global,
    )
}

fn agent_inspections(assistant: &Assistant) -> AssistantResult<Vec<AgentInspection>> {
    Ok(assistant
        .settings
        .list_agents(false)?
        .iter()
        .map(AgentInspection::from_agent)
        .collect())
}

fn project_inspection(
    assistant: &Assistant,
    project: &Project,
) -> AssistantResult<ProjectInspection> {
    let feedback_settings = match project.kind {
        ProjectKind::Group => Some(
            assistant
                .settings
                .get_feedback_settings(FeedbackSettingsScope::Group, Some(project.id.as_str()))?,
        ),
        ProjectKind::Project => Some(
            assistant
                .settings
                .get_feedback_settings(FeedbackSettingsScope::Project, Some(project.id.as_str()))?,
        ),
        ProjectKind::Source => None,
    };
    Ok(ProjectInspection {
        id: project.id.clone(),
        kind: project.kind,
        name: project.name.clone(),
        key: project.key.clone(),
        repo_path: project.repo_path.clone(),
        group_id: project.group_id.clone(),
        icon: project.icon.clone(),
        description: project.description.clone(),
        default_agent_id: project.default_agent_id.clone(),
        config: mask_config_value(&project.config),
        hide_from_git: project.hide_from_git,
        clone_url: project.clone_url.clone(),
        host_project_path: project.host_project_path.clone(),
        git_settings: Settings::parse_stored_git_settings(&project.git_settings),
        source_type: project.source_type,
        connection_id: project.connection_id.clone(),
        docs_config: project.docs_config.clone(),
        docs_selection: project.docs_selection.clone(),
        sync_status: project.sync_status.clone(),
        last_sync_at: project.last_sync_at.clone(),
        sync_stats: project.sync_stats.clone(),
        feedback_settings,
        created_at: project.created_at.clone(),
    })
}

fn group_inspection(assistant: &Assistant, project: &Project) -> AssistantResult<GroupInspection> {
    let project = project_inspection(assistant, project)?;
    let repo_links = assistant.projects.list_group_repo_links(&project.id)?;
    let members = assistant
        .projects
        .group_members(&project.id)?
        .iter()
        .map(|member| project_inspection(assistant, member))
        .collect::<AssistantResult<Vec<_>>>()?;
    Ok(GroupInspection {
        project,
        repo_links,
        members,
    })
}

fn require_target_id(
    scope: SettingsProposalScope,
    target_id: Option<&str>,
) -> AssistantResult<String> {
    if scope == SettingsProposalScope::Global {
        if target_id.is_some() {
            return Err(AssistantError::validation(
                "Global settings must not have a target_id",
            ));
        }
        return Ok(String::new());
    }
    match target_id.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => Ok(value.to_string()),
        None => Err(AssistantError::validation(format!(
            "target_id is required for scope {}",
            scope.as_str()
        ))),
    }
}

/// Builds the safe overview of all Plangent entities and global settings.
pub fn get_overview(assistant: &Assistant) -> AssistantResult<PlangentOverview> {
    let all = assistant.projects.list_projects(None)?;
    let mut projects = Vec::new();
    let mut groups = Vec::new();
    let mut sources = Vec::new();
    for project in &all {
        match project.kind {
            ProjectKind::Project => projects.push(project_inspection(assistant, project)?),
            ProjectKind::Group => groups.push(group_inspection(assistant, project)?),
            ProjectKind::Source => sources.push(project_inspection(assistant, project)?),
        }
    }
    let global = global_git_settings(assistant)?;
    let effective = global_effective_git_settings(&global);
    Ok(PlangentOverview {
        projects,
        groups,
        sources,
        agents: agent_inspections(assistant)?,
        global_git_settings: global,
        effective_git_settings: effective,
        feedback_settings: assistant
            .settings
            .get_feedback_settings(FeedbackSettingsScope::Global, None)?,
        app_settings: app_settings(assistant)?,
        proxy: proxy_metadata(assistant)?,
        connections: connection_metadata(assistant)?,
    })
}

/// Builds the safe settings view of one target scope.
pub fn get_target_settings(
    assistant: &Assistant,
    scope: SettingsProposalScope,
    target_id: Option<&str>,
) -> AssistantResult<PlangentTargetSettings> {
    let target_id = require_target_id(scope, target_id)?;
    match scope {
        SettingsProposalScope::Global => {
            let global = global_git_settings(assistant)?;
            let effective = global_effective_git_settings(&global);
            Ok(PlangentTargetSettings {
                scope,
                target_id: None,
                target_name: "Глобальные настройки".to_string(),
                project: None,
                repo_links: None,
                members: None,
                agent: None,
                git_settings: Some(global),
                effective_git_settings: Some(effective),
                feedback_settings: Some(
                    assistant
                        .settings
                        .get_feedback_settings(FeedbackSettingsScope::Global, None)?,
                ),
                app_settings: Some(app_settings(assistant)?),
                proxy: Some(proxy_metadata(assistant)?),
                connections: Some(connection_metadata(assistant)?),
                agents: Some(agent_inspections(assistant)?),
            })
        }
        SettingsProposalScope::Group => {
            let project = assistant
                .projects
                .get_project(&target_id)?
                .filter(|project| project.kind == ProjectKind::Group)
                .ok_or_else(|| AssistantError::not_found("Group not found"))?;
            let inspection = group_inspection(assistant, &project)?;
            let own = Settings::parse_stored_git_settings(&project.git_settings);
            Ok(PlangentTargetSettings {
                scope,
                target_id: Some(target_id.clone()),
                target_name: project.name.clone(),
                project: Some(inspection.project),
                repo_links: Some(inspection.repo_links),
                members: Some(inspection.members),
                agent: None,
                git_settings: Some(own),
                effective_git_settings: Some(
                    assistant.settings.effective_git_settings(&target_id)?,
                ),
                feedback_settings: Some(
                    assistant
                        .settings
                        .get_feedback_settings(FeedbackSettingsScope::Group, Some(&target_id))?,
                ),
                app_settings: None,
                proxy: None,
                connections: None,
                agents: None,
            })
        }
        SettingsProposalScope::Project => {
            let project = assistant
                .projects
                .get_project(&target_id)?
                .filter(|project| project.kind == ProjectKind::Project)
                .ok_or_else(|| AssistantError::not_found("Project not found"))?;
            let inspection = project_inspection(assistant, &project)?;
            let own = Settings::parse_stored_git_settings(&project.git_settings);
            Ok(PlangentTargetSettings {
                scope,
                target_id: Some(target_id.clone()),
                target_name: project.name.clone(),
                project: Some(inspection),
                repo_links: None,
                members: None,
                agent: None,
                git_settings: Some(own),
                effective_git_settings: Some(
                    assistant.settings.effective_git_settings(&target_id)?,
                ),
                feedback_settings: Some(
                    assistant
                        .settings
                        .get_feedback_settings(FeedbackSettingsScope::Project, Some(&target_id))?,
                ),
                app_settings: None,
                proxy: None,
                connections: None,
                agents: None,
            })
        }
        SettingsProposalScope::Source => {
            let project = assistant
                .projects
                .get_project(&target_id)?
                .filter(|project| project.kind == ProjectKind::Source)
                .ok_or_else(|| AssistantError::not_found("Source not found"))?;
            let inspection = project_inspection(assistant, &project)?;
            Ok(PlangentTargetSettings {
                scope,
                target_id: Some(target_id.clone()),
                target_name: project.name.clone(),
                project: Some(inspection),
                repo_links: None,
                members: None,
                agent: None,
                git_settings: None,
                effective_git_settings: None,
                feedback_settings: None,
                app_settings: None,
                proxy: None,
                connections: None,
                agents: None,
            })
        }
        SettingsProposalScope::Agent => {
            let agent = assistant
                .settings
                .get_agent(&target_id)?
                .ok_or_else(|| AssistantError::not_found("Agent not found"))?;
            Ok(PlangentTargetSettings {
                scope,
                target_id: Some(target_id.clone()),
                target_name: agent.name.clone(),
                project: None,
                repo_links: None,
                members: None,
                agent: Some(AgentInspection::from_agent(&agent)),
                git_settings: None,
                effective_git_settings: None,
                feedback_settings: None,
                app_settings: None,
                proxy: None,
                connections: None,
                agents: None,
            })
        }
    }
}
