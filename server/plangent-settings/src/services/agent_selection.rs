//! Agent selection by explicit choice, saved choice and role settings.

use crate::models::{
    AgentChoice, AgentChoiceInput, AgentPurpose, ExplicitAgentOverride, GitSettings, SettingsError,
    SettingsResult,
};
use crate::repositories::{ProjectSettingsLookup, SettingsRepository};
use crate::services::git_settings::effective_git_settings;

fn role_fields(settings: &GitSettings, purpose: AgentPurpose) -> (&str, &str, &str) {
    match purpose {
        AgentPurpose::Git => (
            &settings.git_agent_id,
            &settings.git_agent_model,
            &settings.git_agent_effort,
        ),
        AgentPurpose::Review => (
            &settings.review_agent_id,
            &settings.review_agent_model,
            &settings.review_agent_effort,
        ),
        AgentPurpose::Fixer => (
            &settings.fixer_agent_id,
            &settings.fixer_agent_model,
            &settings.fixer_agent_effort,
        ),
        AgentPurpose::Conflict => (
            &settings.conflict_agent_id,
            &settings.conflict_agent_model,
            &settings.conflict_agent_effort,
        ),
        AgentPurpose::Orchestrator => (
            &settings.orchestrator_agent_id,
            &settings.orchestrator_agent_model,
            &settings.orchestrator_agent_effort,
        ),
        AgentPurpose::Queue => (
            &settings.queue_agent_id,
            &settings.queue_agent_model,
            &settings.queue_agent_effort,
        ),
    }
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|choice| !choice.is_empty())
}

/// Resolves the agent of an operation.
///
/// Explicit choices take precedence over saved choices, the configured role
/// agent and the project/group defaults. The conflict role falls back to the
/// git role when no conflict agent is configured.
pub fn resolve_agent_choice(
    repo: &dyn SettingsRepository,
    projects: &dyn ProjectSettingsLookup,
    project_id: &str,
    input: AgentChoiceInput,
) -> SettingsResult<AgentChoice> {
    let project = projects.get_project_settings(project_id)?;
    let settings = match input.purpose {
        Some(_) => Some(effective_git_settings(repo, projects, project_id)?.values),
        None => None,
    };
    let purpose = input.purpose.map(|purpose| match purpose {
        AgentPurpose::Conflict
            if settings
                .as_ref()
                .is_some_and(|values| values.conflict_agent_id.is_empty()) =>
        {
            AgentPurpose::Git
        }
        AgentPurpose::Fixer
            if settings
                .as_ref()
                .is_some_and(|values| values.fixer_agent_id.is_empty()) =>
        {
            AgentPurpose::Review
        }
        other => other,
    });
    let configured = match (&settings, purpose) {
        (Some(values), Some(purpose)) => role_fields(values, purpose).0.to_string(),
        _ => String::new(),
    };
    let group = match project
        .as_ref()
        .and_then(|record| record.group_id.as_deref())
    {
        Some(group_id) => projects.get_project_settings(group_id)?,
        None => None,
    };
    let agent_id = non_empty(input.explicit)
        .or_else(|| non_empty(input.saved))
        .or_else(|| non_empty(Some(configured.clone())))
        .or_else(|| {
            project
                .as_ref()
                .and_then(|record| non_empty(record.default_agent_id.clone()))
        })
        .or_else(|| {
            group
                .as_ref()
                .and_then(|record| non_empty(record.default_agent_id.clone()))
        })
        .unwrap_or_default();
    let (model, effort) = match (&settings, purpose) {
        (Some(values), Some(purpose)) if configured == agent_id => {
            let (_, model, effort) = role_fields(values, purpose);
            (model.to_string(), effort.to_string())
        }
        _ => (String::new(), String::new()),
    };
    Ok(AgentChoice {
        agent_id,
        model,
        effort,
    })
}

fn require_choice(choice: AgentChoice, message: &str) -> SettingsResult<AgentChoice> {
    if choice.agent_id.is_empty() {
        Err(SettingsError::AgentNotConfigured {
            message: message.to_string(),
        })
    } else {
        Ok(choice)
    }
}

/// Agent that prepares commits and merge requests.
pub fn git_agent(
    repo: &dyn SettingsRepository,
    projects: &dyn ProjectSettingsLookup,
    project_id: &str,
) -> SettingsResult<AgentChoice> {
    let choice = resolve_agent_choice(
        repo,
        projects,
        project_id,
        AgentChoiceInput {
            purpose: Some(AgentPurpose::Git),
            ..AgentChoiceInput::default()
        },
    )?;
    require_choice(choice, "Выберите агента для коммитов и МР в настройках")
}

/// Agent that reviews code with the developer.
pub fn review_agent(
    repo: &dyn SettingsRepository,
    projects: &dyn ProjectSettingsLookup,
    project_id: &str,
    explicit: Option<ExplicitAgentOverride>,
) -> SettingsResult<AgentChoice> {
    let explicit = explicit.unwrap_or_default();
    let choice = resolve_agent_choice(
        repo,
        projects,
        project_id,
        AgentChoiceInput {
            explicit: explicit.agent_id,
            purpose: Some(AgentPurpose::Review),
            ..AgentChoiceInput::default()
        },
    )?;
    let choice = require_choice(choice, "Выберите агента для ревью в настройках проекта")?;
    // A model or reasoning picked for this review wins over the configured ones.
    Ok(AgentChoice {
        agent_id: choice.agent_id,
        model: non_empty(explicit.model).unwrap_or(choice.model),
        effort: non_empty(explicit.effort).unwrap_or(choice.effort),
    })
}

/// Agent that executes review remarks.
pub fn fixer_agent(
    repo: &dyn SettingsRepository,
    projects: &dyn ProjectSettingsLookup,
    project_id: &str,
    explicit: Option<ExplicitAgentOverride>,
) -> SettingsResult<AgentChoice> {
    let explicit = explicit.unwrap_or_default();
    let choice = resolve_agent_choice(
        repo,
        projects,
        project_id,
        AgentChoiceInput {
            explicit: explicit.agent_id,
            purpose: Some(AgentPurpose::Fixer),
            ..AgentChoiceInput::default()
        },
    )?;
    let choice = require_choice(choice, "Выберите агента для правок в настройках проекта")?;
    Ok(AgentChoice {
        agent_id: choice.agent_id,
        model: non_empty(explicit.model).unwrap_or(choice.model),
        effort: non_empty(explicit.effort).unwrap_or(choice.effort),
    })
}

/// Agent that resolves merge/rebase conflicts.
pub fn conflict_agent(
    repo: &dyn SettingsRepository,
    projects: &dyn ProjectSettingsLookup,
    project_id: &str,
) -> SettingsResult<AgentChoice> {
    let choice = resolve_agent_choice(
        repo,
        projects,
        project_id,
        AgentChoiceInput {
            purpose: Some(AgentPurpose::Conflict),
            ..AgentChoiceInput::default()
        },
    )?;
    require_choice(choice, "Выберите агента для конфликтов в настройках")
}

/// Agent that supervises stuck queue steps.
pub fn orchestrator_agent(
    repo: &dyn SettingsRepository,
    projects: &dyn ProjectSettingsLookup,
    project_id: &str,
    explicit: Option<ExplicitAgentOverride>,
) -> SettingsResult<AgentChoice> {
    let explicit = explicit.unwrap_or_default();
    let choice = resolve_agent_choice(
        repo,
        projects,
        project_id,
        AgentChoiceInput {
            explicit: explicit.agent_id,
            purpose: Some(AgentPurpose::Orchestrator),
            ..AgentChoiceInput::default()
        },
    )?;
    let choice = require_choice(
        choice,
        "Выберите агента для оркестратора очереди в настройках",
    )?;
    // An explicit empty string picks the agent's own default; an omitted field
    // inherits the project choice.
    Ok(AgentChoice {
        agent_id: choice.agent_id,
        model: explicit.model.unwrap_or(choice.model),
        effort: explicit.effort.unwrap_or(choice.effort),
    })
}

/// Agent that executes queue steps.
pub fn queue_agent(
    repo: &dyn SettingsRepository,
    projects: &dyn ProjectSettingsLookup,
    project_id: &str,
    explicit: Option<ExplicitAgentOverride>,
) -> SettingsResult<AgentChoice> {
    let explicit = explicit.unwrap_or_default();
    let choice = resolve_agent_choice(
        repo,
        projects,
        project_id,
        AgentChoiceInput {
            explicit: explicit.agent_id,
            purpose: Some(AgentPurpose::Queue),
            ..AgentChoiceInput::default()
        },
    )?;
    let choice = require_choice(
        choice,
        "Выберите агента для выполнения в очереди в настройках",
    )?;
    Ok(AgentChoice {
        agent_id: choice.agent_id,
        model: explicit.model.unwrap_or(choice.model),
        effort: explicit.effort.unwrap_or(choice.effort),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::PartialGitSettings;
    use crate::services::git_settings::{save_global_git_settings, validate_git_settings};
    use crate::test_support::{memory_repository, record, StubProjects};
    use serde_json::json;

    fn settings(value: serde_json::Value) -> PartialGitSettings {
        validate_git_settings(&value).expect("valid settings")
    }

    fn projects_with_defaults() -> StubProjects {
        let projects = StubProjects::default();
        projects.insert(record(
            "group",
            true,
            None,
            PartialGitSettings::default(),
            Some("group-default"),
        ));
        projects.insert(record(
            "project",
            false,
            Some("group"),
            PartialGitSettings::default(),
            Some("project-default"),
        ));
        projects
    }

    #[test]
    fn explicit_choice_wins_over_every_other_source() {
        let repo = memory_repository();
        save_global_git_settings(repo.as_ref(), &json!({ "git_agent_id": "global-agent" }))
            .expect("global");
        let projects = projects_with_defaults();
        let choice = resolve_agent_choice(
            repo.as_ref(),
            &projects,
            "project",
            AgentChoiceInput {
                explicit: Some("explicit".into()),
                saved: Some("saved".into()),
                purpose: Some(AgentPurpose::Git),
            },
        )
        .expect("choice");
        assert_eq!(choice.agent_id, "explicit");
        assert_eq!(choice.model, "");
        assert_eq!(choice.effort, "");
    }

    #[test]
    fn saved_choice_wins_over_role_and_project_defaults() {
        let repo = memory_repository();
        save_global_git_settings(
            repo.as_ref(),
            &json!({ "git_agent_id": "global-agent", "git_agent_model": "global-model" }),
        )
        .expect("global");
        let projects = projects_with_defaults();
        let choice = resolve_agent_choice(
            repo.as_ref(),
            &projects,
            "project",
            AgentChoiceInput {
                saved: Some("saved".into()),
                purpose: Some(AgentPurpose::Git),
                ..AgentChoiceInput::default()
            },
        )
        .expect("choice");
        assert_eq!(choice.agent_id, "saved");
        assert_eq!(choice.model, "");
    }

    #[test]
    fn empty_explicit_and_saved_choices_are_ignored() {
        let repo = memory_repository();
        let projects = projects_with_defaults();
        let choice = resolve_agent_choice(
            repo.as_ref(),
            &projects,
            "project",
            AgentChoiceInput {
                explicit: Some(String::new()),
                saved: Some(String::new()),
                purpose: None,
            },
        )
        .expect("choice");
        assert_eq!(choice.agent_id, "project-default");
    }

    #[test]
    fn configured_role_agent_beats_project_and_group_defaults() {
        let repo = memory_repository();
        save_global_git_settings(
            repo.as_ref(),
            &json!({
                "git_agent_id": "global-agent",
                "git_agent_model": "global-model",
                "git_agent_effort": "low",
            }),
        )
        .expect("global");
        let projects = projects_with_defaults();
        let choice = resolve_agent_choice(
            repo.as_ref(),
            &projects,
            "project",
            AgentChoiceInput {
                purpose: Some(AgentPurpose::Git),
                ..AgentChoiceInput::default()
            },
        )
        .expect("choice");
        assert_eq!(
            choice,
            AgentChoice {
                agent_id: "global-agent".into(),
                model: "global-model".into(),
                effort: "low".into(),
            }
        );
    }

    #[test]
    fn configured_model_is_used_only_for_the_configured_agent() {
        let repo = memory_repository();
        save_global_git_settings(
            repo.as_ref(),
            &json!({
                "git_agent_id": "configured",
                "git_agent_model": "configured-model",
                "git_agent_effort": "high",
            }),
        )
        .expect("global");
        let projects = projects_with_defaults();
        let configured = resolve_agent_choice(
            repo.as_ref(),
            &projects,
            "project",
            AgentChoiceInput {
                explicit: Some("configured".into()),
                purpose: Some(AgentPurpose::Git),
                ..AgentChoiceInput::default()
            },
        )
        .expect("choice");
        assert_eq!(configured.model, "configured-model");
        assert_eq!(configured.effort, "high");

        let other = resolve_agent_choice(
            repo.as_ref(),
            &projects,
            "project",
            AgentChoiceInput {
                explicit: Some("other".into()),
                purpose: Some(AgentPurpose::Git),
                ..AgentChoiceInput::default()
            },
        )
        .expect("choice");
        assert_eq!(other.model, "");
        assert_eq!(other.effort, "");
    }

    #[test]
    fn project_default_beats_group_default() {
        let repo = memory_repository();
        let projects = projects_with_defaults();
        assert_eq!(
            resolve_agent_choice(
                repo.as_ref(),
                &projects,
                "project",
                AgentChoiceInput::default()
            )
            .expect("choice")
            .agent_id,
            "project-default"
        );
        projects.insert(record(
            "project",
            false,
            Some("group"),
            PartialGitSettings::default(),
            None,
        ));
        assert_eq!(
            resolve_agent_choice(
                repo.as_ref(),
                &projects,
                "project",
                AgentChoiceInput::default()
            )
            .expect("choice")
            .agent_id,
            "group-default"
        );
    }

    #[test]
    fn missing_project_without_purpose_yields_an_empty_choice() {
        let repo = memory_repository();
        let projects = StubProjects::default();
        let choice = resolve_agent_choice(
            repo.as_ref(),
            &projects,
            "missing",
            AgentChoiceInput::default(),
        )
        .expect("choice");
        assert_eq!(choice, AgentChoice::default());
    }

    #[test]
    fn missing_project_with_purpose_is_not_found() {
        let repo = memory_repository();
        let projects = StubProjects::default();
        let error = resolve_agent_choice(
            repo.as_ref(),
            &projects,
            "missing",
            AgentChoiceInput {
                purpose: Some(AgentPurpose::Git),
                ..AgentChoiceInput::default()
            },
        )
        .expect_err("missing project");
        assert!(matches!(error, SettingsError::NotFound { .. }));
    }

    #[test]
    fn conflict_agent_falls_back_to_git_agent() {
        let repo = memory_repository();
        save_global_git_settings(
            repo.as_ref(),
            &json!({
                "git_agent_id": "git-agent",
                "git_agent_model": "git-model",
                "conflict_agent_id": "",
            }),
        )
        .expect("global");
        let projects = projects_with_defaults();
        let choice = conflict_agent(repo.as_ref(), &projects, "project").expect("conflict");
        assert_eq!(choice.agent_id, "git-agent");
        assert_eq!(choice.model, "git-model");
    }

    #[test]
    fn conflict_agent_uses_its_own_configuration_when_present() {
        let repo = memory_repository();
        save_global_git_settings(
            repo.as_ref(),
            &json!({
                "git_agent_id": "git-agent",
                "conflict_agent_id": "conflict-agent",
                "conflict_agent_model": "conflict-model",
                "conflict_agent_effort": "medium",
            }),
        )
        .expect("global");
        let projects = projects_with_defaults();
        let choice = conflict_agent(repo.as_ref(), &projects, "project").expect("conflict");
        assert_eq!(choice.agent_id, "conflict-agent");
        assert_eq!(choice.model, "conflict-model");
        assert_eq!(choice.effort, "medium");
    }

    #[test]
    fn all_role_methods_report_missing_configuration() {
        let repo = memory_repository();
        let projects = StubProjects::default();
        projects.insert(record(
            "project",
            false,
            None,
            settings(json!({ "orchestrator_enabled": true })),
            None,
        ));
        for (result, message) in [
            (
                git_agent(repo.as_ref(), &projects, "project"),
                "Выберите агента для коммитов и МР в настройках",
            ),
            (
                review_agent(repo.as_ref(), &projects, "project", None),
                "Выберите агента для ревью в настройках проекта",
            ),
            (
                fixer_agent(repo.as_ref(), &projects, "project", None),
                "Выберите агента для правок в настройках проекта",
            ),
            (
                conflict_agent(repo.as_ref(), &projects, "project"),
                "Выберите агента для конфликтов в настройках",
            ),
            (
                orchestrator_agent(repo.as_ref(), &projects, "project", None),
                "Выберите агента для оркестратора очереди в настройках",
            ),
            (
                queue_agent(repo.as_ref(), &projects, "project", None),
                "Выберите агента для выполнения в очереди в настройках",
            ),
        ] {
            let error = result.expect_err("missing agent");
            assert_eq!(error.to_string(), message);
            assert!(matches!(error, SettingsError::AgentNotConfigured { .. }));
        }
    }

    #[test]
    fn fixer_agent_uses_its_own_configuration_or_falls_back_to_review() {
        let repo = memory_repository();
        save_global_git_settings(
            repo.as_ref(),
            &json!({
                "review_agent_id": "review-agent",
                "review_agent_model": "review-model",
                "review_agent_effort": "low",
            }),
        )
        .expect("global");
        let projects = projects_with_defaults();
        let fallback = fixer_agent(repo.as_ref(), &projects, "project", None).expect("fixer");
        assert_eq!(
            fallback,
            AgentChoice {
                agent_id: "review-agent".into(),
                model: "review-model".into(),
                effort: "low".into(),
            }
        );

        save_global_git_settings(
            repo.as_ref(),
            &json!({
                "review_agent_id": "review-agent",
                "review_agent_model": "review-model",
                "fixer_agent_id": "fixer-agent",
                "fixer_agent_model": "fixer-model",
                "fixer_agent_effort": "high",
            }),
        )
        .expect("global");
        let own = fixer_agent(repo.as_ref(), &projects, "project", None).expect("fixer");
        assert_eq!(
            own,
            AgentChoice {
                agent_id: "fixer-agent".into(),
                model: "fixer-model".into(),
                effort: "high".into(),
            }
        );
        let overridden = fixer_agent(
            repo.as_ref(),
            &projects,
            "project",
            Some(ExplicitAgentOverride {
                agent_id: None,
                model: Some("explicit-model".into()),
                effort: Some(String::new()),
            }),
        )
        .expect("fixer");
        assert_eq!(overridden.model, "explicit-model");
        assert_eq!(overridden.effort, "high");
    }

    #[test]
    fn review_agent_applies_explicit_model_and_effort_overrides() {
        let repo = memory_repository();
        save_global_git_settings(
            repo.as_ref(),
            &json!({
                "review_agent_id": "review-agent",
                "review_agent_model": "configured-model",
                "review_agent_effort": "low",
            }),
        )
        .expect("global");
        let projects = projects_with_defaults();
        let inherited = review_agent(repo.as_ref(), &projects, "project", None).expect("review");
        assert_eq!(
            inherited,
            AgentChoice {
                agent_id: "review-agent".into(),
                model: "configured-model".into(),
                effort: "low".into(),
            }
        );
        let overridden = review_agent(
            repo.as_ref(),
            &projects,
            "project",
            Some(ExplicitAgentOverride {
                agent_id: None,
                model: Some("explicit-model".into()),
                effort: Some("high".into()),
            }),
        )
        .expect("review");
        assert_eq!(overridden.agent_id, "review-agent");
        assert_eq!(overridden.model, "explicit-model");
        assert_eq!(overridden.effort, "high");
        let empty = review_agent(
            repo.as_ref(),
            &projects,
            "project",
            Some(ExplicitAgentOverride {
                agent_id: None,
                model: Some(String::new()),
                effort: Some(String::new()),
            }),
        )
        .expect("review");
        assert_eq!(empty.model, "configured-model");
        assert_eq!(empty.effort, "low");
    }

    #[test]
    fn queue_agent_uses_its_configuration_and_falls_back_to_defaults() {
        let repo = memory_repository();
        let projects = projects_with_defaults();
        assert_eq!(
            queue_agent(repo.as_ref(), &projects, "project", None).expect("queue"),
            AgentChoice {
                agent_id: "project-default".into(),
                model: String::new(),
                effort: String::new(),
            }
        );

        save_global_git_settings(
            repo.as_ref(),
            &json!({
                "queue_agent_id": "queue-agent",
                "queue_agent_model": "queue-model",
                "queue_agent_effort": "high",
            }),
        )
        .expect("global");
        let configured = queue_agent(repo.as_ref(), &projects, "project", None).expect("queue");
        assert_eq!(
            configured,
            AgentChoice {
                agent_id: "queue-agent".into(),
                model: "queue-model".into(),
                effort: "high".into(),
            }
        );
        let resolved = resolve_agent_choice(
            repo.as_ref(),
            &projects,
            "project",
            AgentChoiceInput {
                purpose: Some(AgentPurpose::Queue),
                ..AgentChoiceInput::default()
            },
        )
        .expect("queue choice");
        assert_eq!(resolved, configured);

        let overridden = queue_agent(
            repo.as_ref(),
            &projects,
            "project",
            Some(ExplicitAgentOverride {
                agent_id: None,
                model: Some("explicit-model".into()),
                effort: Some(String::new()),
            }),
        )
        .expect("queue");
        assert_eq!(overridden.agent_id, "queue-agent");
        assert_eq!(overridden.model, "explicit-model");
        assert_eq!(overridden.effort, "");
        let explicit = queue_agent(
            repo.as_ref(),
            &projects,
            "project",
            Some(ExplicitAgentOverride {
                agent_id: Some("explicit".into()),
                ..ExplicitAgentOverride::default()
            }),
        )
        .expect("queue");
        assert_eq!(explicit.agent_id, "explicit");
        assert_eq!(explicit.model, "");
        assert_eq!(explicit.effort, "");
    }

    #[test]
    fn orchestrator_agent_distinguishes_empty_and_omitted_overrides() {
        let repo = memory_repository();
        save_global_git_settings(
            repo.as_ref(),
            &json!({
                "orchestrator_enabled": true,
                "orchestrator_agent_id": "orchestrator",
                "orchestrator_agent_model": "configured-model",
                "orchestrator_agent_effort": "high",
            }),
        )
        .expect("global");
        let projects = projects_with_defaults();
        let omitted =
            orchestrator_agent(repo.as_ref(), &projects, "project", None).expect("orchestrator");
        assert_eq!(omitted.model, "configured-model");
        assert_eq!(omitted.effort, "high");
        let empty = orchestrator_agent(
            repo.as_ref(),
            &projects,
            "project",
            Some(ExplicitAgentOverride {
                agent_id: None,
                model: Some(String::new()),
                effort: Some(String::new()),
            }),
        )
        .expect("orchestrator");
        assert_eq!(empty.agent_id, "orchestrator");
        assert_eq!(empty.model, "");
        assert_eq!(empty.effort, "");
    }

    #[test]
    fn explicit_agent_override_selects_the_agent_for_each_role() {
        let repo = memory_repository();
        let projects = projects_with_defaults();
        let explicit = ExplicitAgentOverride {
            agent_id: Some("explicit".into()),
            ..ExplicitAgentOverride::default()
        };
        for choice in [
            review_agent(repo.as_ref(), &projects, "project", Some(explicit.clone()))
                .expect("review"),
            fixer_agent(repo.as_ref(), &projects, "project", Some(explicit.clone()))
                .expect("fixer"),
            orchestrator_agent(repo.as_ref(), &projects, "project", Some(explicit.clone()))
                .expect("orchestrator"),
            queue_agent(repo.as_ref(), &projects, "project", Some(explicit)).expect("queue"),
        ] {
            assert_eq!(choice.agent_id, "explicit");
        }
    }
}
