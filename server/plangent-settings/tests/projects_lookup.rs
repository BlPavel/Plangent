//! Integration tests of settings inheritance over a real `plangent-projects`
//! facade and real SQLite storage.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use plangent_git::Git;
use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::secrets::InMemoryVault;
use plangent_projects::models::{ProjectKind, ProjectsResult, SourceType};
use plangent_projects::repositories::sqlite::{
    init_sqlite_schema as init_projects_schema, SqliteProjectsRepository,
};
use plangent_projects::repositories::{ActiveTasksCounter, NewProjectRecord, ProjectsRepository};
use plangent_projects::Projects;
use plangent_settings::models::{
    RestrictionAction, RestrictionMatchMode, RestrictionRuleInput, RestrictionRuleKind,
    RestrictionScope, SettingSource, SettingsError,
};
use plangent_settings::repositories::sqlite::init_sqlite_schema as init_settings_schema;
use plangent_settings::Settings;
use serde_json::{json, Value};

struct NoActiveTasks;

impl ActiveTasksCounter for NoActiveTasks {
    fn count_active_by_project(&self) -> ProjectsResult<HashMap<String, u64>> {
        Ok(HashMap::new())
    }
}

fn project_record(
    id: &str,
    kind: ProjectKind,
    group_id: Option<&str>,
    git_settings: Value,
    default_agent_id: Option<&str>,
) -> NewProjectRecord {
    NewProjectRecord {
        id: id.to_string(),
        kind,
        name: id.to_string(),
        key: if kind == ProjectKind::Group {
            None
        } else {
            Some(id.to_string())
        },
        repo_path: format!("/projects/{id}"),
        group_id: group_id.map(str::to_string),
        icon: String::new(),
        description: String::new(),
        default_agent_id: default_agent_id.map(str::to_string),
        config: json!({}),
        hide_from_git: true,
        clone_url: String::new(),
        host_project_path: String::new(),
        git_settings,
        source_type: SourceType::Folder,
        connection_id: None,
        docs_config: json!({}),
        docs_selection: Vec::new(),
    }
}

fn facade() -> Settings {
    let db = SqliteDatabase::open_in_memory().expect("open database");
    init_settings_schema(&db).expect("settings schema");
    init_projects_schema(&db).expect("projects schema");
    Integrations::init_sqlite_schema(&db).expect("integrations schema");
    let integrations = Arc::new(
        Integrations::with_sqlite(db.clone(), Arc::new(InMemoryVault::new()))
            .expect("integrations facade"),
    );
    let repo = Arc::new(SqliteProjectsRepository::new(db.clone()));
    repo.insert(&project_record(
        "group",
        ProjectKind::Group,
        None,
        json!({
            "auto_review": false,
            "git_agent_id": "group-agent",
            "base_branch": "group-main",
            "mr_reviewers": ["group-reviewer"],
            "orchestrator_enabled": true,
        }),
        Some("group-default"),
    ))
    .expect("insert group");
    repo.insert(&project_record(
        "project",
        ProjectKind::Project,
        Some("group"),
        json!({ "git_agent_id": "project-agent" }),
        Some("project-default"),
    ))
    .expect("insert project");
    let projects = Arc::new(Projects::with_sqlite(
        db.clone(),
        integrations,
        Git::default(),
        Arc::new(NoActiveTasks),
        PathBuf::from("unused-data-dir"),
    ));
    Settings::with_sqlite(db, Arc::new(InMemoryVault::new()), projects)
}

fn rule_input(
    scope: RestrictionScope,
    target_id: Option<&str>,
    pattern: &str,
) -> RestrictionRuleInput {
    RestrictionRuleInput {
        scope,
        target_id: target_id.map(str::to_string),
        kind: RestrictionRuleKind::Command,
        pattern: pattern.to_string(),
        match_mode: RestrictionMatchMode::Substring,
        action: RestrictionAction::Ask,
        enabled: true,
        title: pattern.to_string(),
        description: String::new(),
    }
}

#[test]
fn resolves_git_settings_and_agents_through_the_project_group_and_global_levels() {
    let settings = facade();
    let global = settings
        .save_global_git_settings(&json!({
            "auto_review": true,
            "base_branch": "main",
            "git_agent_id": "global-agent",
            "git_agent_model": "global-model",
        }))
        .expect("save global");
    assert_eq!(global.base_branch.as_deref(), Some("main"));

    let effective = settings
        .effective_git_settings("project")
        .expect("effective settings");
    assert_eq!(effective.values.git_agent_id, "project-agent");
    assert!(!effective.values.auto_review);
    assert_eq!(effective.values.base_branch, "main");
    assert!(effective.values.mr_reviewers.is_empty());
    assert!(effective.values.orchestrator_enabled);
    assert_eq!(effective.sources["git_agent_id"], SettingSource::Project);
    assert_eq!(effective.sources["auto_review"], SettingSource::Group);
    assert_eq!(effective.sources["base_branch"], SettingSource::Global);
    assert_eq!(effective.sources["git_agent_model"], SettingSource::Global);
    assert_eq!(
        effective.sources["orchestrator_enabled"],
        SettingSource::Group
    );

    let git_agent = settings.git_agent("project").expect("git agent");
    assert_eq!(git_agent.agent_id, "project-agent");
    assert_eq!(git_agent.model, "global-model");
    assert_eq!(
        settings
            .review_agent("project", None)
            .expect("review falls back to project default")
            .agent_id,
        "project-default"
    );
    assert_eq!(
        settings
            .fixer_agent("project", None)
            .expect("fixer falls back to project default")
            .agent_id,
        "project-default"
    );
    let explicit = settings
        .conflict_agent("project")
        .expect("conflict falls back to git role");
    assert_eq!(explicit.agent_id, "project-agent");
}

#[test]
fn resolves_restriction_rules_across_real_project_rows_and_reports_missing_targets() {
    let settings = facade();
    let global = settings
        .create_restriction_rule(rule_input(RestrictionScope::Global, None, "global-rule"))
        .expect("global rule");
    let group = settings
        .create_restriction_rule(rule_input(
            RestrictionScope::Group,
            Some("group"),
            "group-rule",
        ))
        .expect("group rule");
    let project = settings
        .create_restriction_rule(rule_input(
            RestrictionScope::Project,
            Some("project"),
            "project-rule",
        ))
        .expect("project rule");

    let effective = settings
        .effective_restriction_rules("project")
        .expect("effective rules");
    assert_eq!(effective.len(), 3);
    assert_eq!(effective[0].origin, RestrictionScope::Global);
    assert_eq!(effective[0].rule.id, global.id);
    assert_eq!(effective[1].origin, RestrictionScope::Group);
    assert_eq!(effective[1].rule.id, group.id);
    assert_eq!(effective[2].origin, RestrictionScope::Project);
    assert_eq!(effective[2].rule.id, project.id);

    let listed = settings
        .list_restriction_rules(RestrictionScope::Project, Some("project"))
        .expect("listed rules");
    assert_eq!(listed.len(), 3);
    assert!(settings
        .create_restriction_rule(rule_input(
            RestrictionScope::Group,
            Some("project"),
            "rejected",
        ))
        .is_err());

    assert!(matches!(
        settings.effective_git_settings("missing"),
        Err(SettingsError::NotFound { .. })
    ));
    assert!(matches!(
        settings.git_agent("missing"),
        Err(SettingsError::NotFound { .. })
    ));
    assert!(matches!(
        settings.effective_restriction_rules("missing"),
        Err(SettingsError::NotFound { .. })
    ));
    assert!(matches!(
        settings.list_restriction_rules(RestrictionScope::Project, Some("missing")),
        Err(SettingsError::NotFound { .. })
    ));
}
