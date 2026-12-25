//! Cross-domain project lifecycle workflows.

use std::collections::BTreeSet;
use std::sync::Arc;

use plangent_projects::models::{CreateFromFolderOptions, OutputCallback, Project};
use plangent_projects::repositories::{CancellationToken, DocsSourceHooks};
use plangent_projects::Projects;
use plangent_settings::Settings;
use serde_json::{json, Map, Value};

use crate::error::{WorkflowError, WorkflowResult};
use crate::instructions::InstructionWorkflows;

fn project_restore_input(project: &Project) -> Value {
    let mut input = Map::new();
    input.insert("name".into(), json!(project.name));
    input.insert("repo_path".into(), json!(project.repo_path));
    input.insert("icon".into(), json!(project.icon));
    input.insert("description".into(), json!(project.description));
    input.insert("config".into(), project.config.clone());
    input.insert("hide_from_git".into(), json!(project.hide_from_git));
    input.insert("clone_url".into(), json!(project.clone_url));
    input.insert("host_project_path".into(), json!(project.host_project_path));
    input.insert("source_type".into(), json!(project.source_type));
    input.insert("docs_config".into(), project.docs_config.clone());
    input.insert("docs_selection".into(), json!(project.docs_selection));
    if let Some(key) = &project.key {
        input.insert("key".into(), json!(key));
    }
    for (field, value) in [
        ("group_id", &project.group_id),
        ("default_agent_id", &project.default_agent_id),
        ("connection_id", &project.connection_id),
    ] {
        input.insert(
            field.into(),
            value.as_ref().map_or(Value::Null, |value| json!(value)),
        );
    }
    Value::Object(input)
}

/// Project creation/update with Git settings validation and instruction resync.
pub struct ProjectWorkflows {
    projects: Arc<Projects>,
    settings: Arc<Settings>,
    instructions: Arc<InstructionWorkflows>,
}

impl ProjectWorkflows {
    /// Builds the workflow over the shared L1 facades and L3 instructions.
    pub fn new(
        projects: Arc<Projects>,
        settings: Arc<Settings>,
        instructions: Arc<InstructionWorkflows>,
    ) -> Self {
        Self {
            projects,
            settings,
            instructions,
        }
    }

    fn validate_git_settings(&self, input: &Value) -> WorkflowResult<Value> {
        let _ = &self.settings;
        let raw = match input.get("git_settings") {
            None | Some(Value::Null) => json!({}),
            Some(value) => value.clone(),
        };
        let validated = Settings::validate_git_settings(&raw)?;
        serde_json::to_value(validated).map_err(|error| WorkflowError::Internal {
            message: error.to_string(),
        })
    }

    /// Validates `git_settings` through `Settings`, then creates the project.
    pub fn create_project(
        &self,
        input: &Value,
        docs_hooks: &dyn DocsSourceHooks,
    ) -> WorkflowResult<Project> {
        let git_settings = self.validate_git_settings(input)?;
        Ok(plangent_projects::unchecked::create_project(
            &self.projects,
            input,
            &git_settings,
            docs_hooks,
        )?)
    }

    /// Validates `git_settings`, updates the project and resynchronizes group
    /// instruction files when `group_id` changes.
    pub async fn update_project(
        &self,
        id: &str,
        input: &Value,
        docs_hooks: &dyn DocsSourceHooks,
    ) -> WorkflowResult<Option<Project>> {
        let Some(before) = self.projects.get_project(id)? else {
            return Ok(None);
        };
        let validated = if input.get("git_settings").is_some() {
            Some(self.validate_git_settings(input)?)
        } else {
            None
        };
        let after = plangent_projects::unchecked::update_project(
            &self.projects,
            id,
            input,
            validated.as_ref(),
            docs_hooks,
        )?;
        if let Some(after) = &after {
            if before.group_id != after.group_id {
                if let Err(error) = self.instructions.resync_after_regroup(&before, after).await {
                    let restore_input = project_restore_input(&before);
                    let restored = plangent_projects::unchecked::update_project(
                        &self.projects,
                        id,
                        &restore_input,
                        Some(&before.git_settings),
                        docs_hooks,
                    );
                    if let Err(rollback_error) = restored {
                        return Err(WorkflowError::Internal {
                            message: format!(
                                "{error}; failed to restore project after instruction resync failure: {rollback_error}"
                            ),
                        });
                    }
                    if let Err(sync_error) = self.instructions.sync_all_instructions().await {
                        eprintln!(
                            "[projects] failed to restore instruction files after regroup rollback: {sync_error}"
                        );
                    }
                    let mut groups = BTreeSet::new();
                    for group in [
                        before.group_id.clone(),
                        after.group_id.clone(),
                        (before.kind == plangent_projects::models::ProjectKind::Group)
                            .then(|| before.id.clone()),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        if !group.is_empty() {
                            groups.insert(group);
                        }
                    }
                    for group in groups {
                        if let Err(readme_error) = self.projects.sync_group_readme(&group).await {
                            eprintln!(
                                "[projects] failed to refresh group README after regroup rollback for {group}: {readme_error}"
                            );
                        }
                    }
                    return Err(error);
                }
            }
        }
        Ok(after)
    }

    /// Validates `git_settings` and connects a folder or clones a repository.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_project_from_folder(
        &self,
        input: &Value,
        options: CreateFromFolderOptions,
        docs_hooks: &dyn DocsSourceHooks,
        cancel: Option<CancellationToken>,
        on_output: Option<OutputCallback>,
    ) -> WorkflowResult<Project> {
        let git_settings = self.validate_git_settings(input)?;
        let project = plangent_projects::unchecked::create_project_from_folder(
            &self.projects,
            input,
            &git_settings,
            options,
            docs_hooks,
            cancel,
            on_output,
        )
        .await?;
        if project
            .group_id
            .as_deref()
            .is_some_and(|group_id| !group_id.is_empty())
        {
            let mut before = project.clone();
            before.group_id = None;
            self.instructions
                .resync_after_regroup(&before, &project)
                .await?;
        }
        Ok(project)
    }
}
