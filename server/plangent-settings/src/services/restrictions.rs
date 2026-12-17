//! Hierarchical agent restriction rules: validation, CRUD, resolution,
//! excluding and detaching inherited rules.
//!
//! Rules live at three levels (`global`, `group`, `project`). A project sees
//! global rules and the rules of its own group, can exclude any inherited
//! rule for itself, and can detach an inherited rule into its own copy with
//! optional partial overrides.

use globset::Glob;
use plangent_utils::regex::{validate_user_pattern, PatternFlags};
use uuid::Uuid;

use crate::models::{
    ResolvedRestrictionRule, RestrictionMatchMode, RestrictionRuleInput, RestrictionRuleKind,
    RestrictionRuleOverrides, RestrictionRuleRecord, RestrictionScope, SettingsError,
    SettingsResult,
};
use crate::repositories::{ProjectSettingsLookup, RestrictionRulesRepository};

fn validation(message: impl Into<String>) -> SettingsError {
    SettingsError::Validation {
        message: message.into(),
    }
}

fn rule_not_found() -> SettingsError {
    SettingsError::NotFound {
        message: "Restriction rule not found".to_string(),
    }
}

fn internal(message: impl Into<String>) -> SettingsError {
    SettingsError::Internal {
        message: message.into(),
    }
}

/// Validated target of a rule level, together with the parent group of a
/// project target.
struct ScopeTarget {
    target_id: Option<String>,
    group_id: Option<String>,
}

/// Validates a rule level and its target against the project/group lookup.
fn resolve_scope(
    scope: RestrictionScope,
    target_id: Option<&str>,
    projects: &dyn ProjectSettingsLookup,
) -> SettingsResult<ScopeTarget> {
    match scope {
        RestrictionScope::Global => {
            if target_id.is_some() {
                return Err(validation(
                    "Global restriction rule must not have a target_id",
                ));
            }
            Ok(ScopeTarget {
                target_id: None,
                group_id: None,
            })
        }
        RestrictionScope::Group | RestrictionScope::Project => {
            let target = target_id
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    validation(format!(
                        "{} restriction rule requires a target_id",
                        scope.as_str()
                    ))
                })?;
            let record =
                projects
                    .get_project_settings(target)?
                    .ok_or_else(|| SettingsError::NotFound {
                        message: match scope {
                            RestrictionScope::Group => "Group not found",
                            RestrictionScope::Project => "Project not found",
                            RestrictionScope::Global => unreachable!(),
                        }
                        .to_string(),
                    })?;
            match scope {
                RestrictionScope::Group if !record.is_group => {
                    return Err(validation("Target is not a group"));
                }
                RestrictionScope::Project if record.is_group => {
                    return Err(validation("Target is not a project"));
                }
                _ => {}
            }
            Ok(ScopeTarget {
                target_id: Some(target.to_string()),
                group_id: if scope == RestrictionScope::Project {
                    record.group_id.filter(|value| !value.is_empty())
                } else {
                    None
                },
            })
        }
    }
}

fn validate_pattern(
    kind: RestrictionRuleKind,
    match_mode: RestrictionMatchMode,
    pattern: &str,
) -> SettingsResult<()> {
    if pattern.trim().is_empty() {
        return Err(validation("Restriction rule pattern must not be empty"));
    }
    match (kind, match_mode) {
        (RestrictionRuleKind::Command, RestrictionMatchMode::Substring) => Ok(()),
        (RestrictionRuleKind::Command, RestrictionMatchMode::Regex) => {
            validate_user_pattern(pattern, PatternFlags::default())
                .map_err(|error| validation(format!("Invalid regex pattern: {error}")))
        }
        (
            RestrictionRuleKind::ReadFile | RestrictionRuleKind::WriteFile,
            RestrictionMatchMode::Glob,
        ) => Glob::new(pattern)
            .map(|_| ())
            .map_err(|error| validation(format!("Invalid glob pattern: {error}"))),
        (kind, match_mode) => Err(validation(format!(
            "Match mode {} is not supported for {} rules",
            match_mode.as_str(),
            kind.as_str()
        ))),
    }
}

/// Validates all fields and the target of a complete rule input, returning
/// the normalized target id.
fn validate_input(
    input: &RestrictionRuleInput,
    projects: &dyn ProjectSettingsLookup,
) -> SettingsResult<Option<String>> {
    if input.title.trim().is_empty() {
        return Err(validation("Restriction rule title must not be empty"));
    }
    validate_pattern(input.kind, input.match_mode, &input.pattern)?;
    let target = resolve_scope(input.scope, input.target_id.as_deref(), projects)?;
    Ok(target.target_id)
}

fn sort_resolved(rules: &mut [ResolvedRestrictionRule]) {
    rules.sort_by(|left, right| {
        left.rule
            .created_at
            .cmp(&right.rule.created_at)
            .then_with(|| left.rule.id.cmp(&right.rule.id))
    });
}

fn resolved_by_origin(
    all: &[RestrictionRuleRecord],
    scope: RestrictionScope,
    origin: RestrictionScope,
    target_id: Option<&str>,
) -> Vec<ResolvedRestrictionRule> {
    let mut rules: Vec<_> = all
        .iter()
        .filter(|rule| {
            rule.scope == scope
                && match scope {
                    RestrictionScope::Global => true,
                    RestrictionScope::Group | RestrictionScope::Project => {
                        rule.target_id.as_deref() == target_id
                    }
                }
        })
        .cloned()
        .map(|rule| ResolvedRestrictionRule { rule, origin })
        .collect();
    sort_resolved(&mut rules);
    rules
}

fn active_for_project(rule: &RestrictionRuleRecord, project_id: &str) -> bool {
    rule.enabled && !rule.excluded.iter().any(|id| id == project_id)
}

fn active_by_origin(
    all: &[RestrictionRuleRecord],
    scope: RestrictionScope,
    origin: RestrictionScope,
    target_id: Option<&str>,
    project_id: &str,
) -> Vec<ResolvedRestrictionRule> {
    let mut rules: Vec<_> = all
        .iter()
        .filter(|rule| {
            rule.scope == scope
                && active_for_project(rule, project_id)
                && match scope {
                    RestrictionScope::Global => true,
                    RestrictionScope::Group | RestrictionScope::Project => {
                        rule.target_id.as_deref() == target_id
                    }
                }
        })
        .cloned()
        .map(|rule| ResolvedRestrictionRule { rule, origin })
        .collect();
    sort_resolved(&mut rules);
    rules
}

/// Lists rules of a level or, for a project, its own and inherited rules.
///
/// For a project, inherited rules keep their stored `excluded` list so the
/// UI can show rules excluded for that project.
pub fn list_restriction_rules(
    repo: &dyn RestrictionRulesRepository,
    projects: &dyn ProjectSettingsLookup,
    scope: RestrictionScope,
    target_id: Option<&str>,
) -> SettingsResult<Vec<ResolvedRestrictionRule>> {
    let target = resolve_scope(scope, target_id, projects)?;
    let all = repo.list_all()?;
    match scope {
        RestrictionScope::Global => Ok(resolved_by_origin(
            &all,
            RestrictionScope::Global,
            RestrictionScope::Global,
            None,
        )),
        RestrictionScope::Group => Ok(resolved_by_origin(
            &all,
            RestrictionScope::Group,
            RestrictionScope::Group,
            target.target_id.as_deref(),
        )),
        RestrictionScope::Project => {
            let project_id = target.target_id.as_deref();
            let mut resolved = resolved_by_origin(
                &all,
                RestrictionScope::Global,
                RestrictionScope::Global,
                None,
            );
            if let Some(group_id) = target.group_id.as_deref() {
                resolved.extend(resolved_by_origin(
                    &all,
                    RestrictionScope::Group,
                    RestrictionScope::Group,
                    Some(group_id),
                ));
            }
            resolved.extend(resolved_by_origin(
                &all,
                RestrictionScope::Project,
                RestrictionScope::Project,
                project_id,
            ));
            Ok(resolved)
        }
    }
}

/// Active rules effective for a project: enabled, not excluded for it, from
/// the global level, its group and the project itself.
pub fn effective_restriction_rules(
    repo: &dyn RestrictionRulesRepository,
    projects: &dyn ProjectSettingsLookup,
    project_id: &str,
) -> SettingsResult<Vec<ResolvedRestrictionRule>> {
    let target = resolve_scope(RestrictionScope::Project, Some(project_id), projects)?;
    let project_id = target
        .target_id
        .as_deref()
        .ok_or_else(|| validation("Project restriction rule requires a target_id"))?;
    let all = repo.list_all()?;
    let mut resolved = active_by_origin(
        &all,
        RestrictionScope::Global,
        RestrictionScope::Global,
        None,
        project_id,
    );
    if let Some(group_id) = target.group_id.as_deref() {
        resolved.extend(active_by_origin(
            &all,
            RestrictionScope::Group,
            RestrictionScope::Group,
            Some(group_id),
            project_id,
        ));
    }
    resolved.extend(active_by_origin(
        &all,
        RestrictionScope::Project,
        RestrictionScope::Project,
        Some(project_id),
        project_id,
    ));
    Ok(resolved)
}

/// Creates a validated restriction rule.
pub fn create_restriction_rule(
    repo: &dyn RestrictionRulesRepository,
    projects: &dyn ProjectSettingsLookup,
    input: RestrictionRuleInput,
) -> SettingsResult<RestrictionRuleRecord> {
    let target_id = validate_input(&input, projects)?;
    let record = RestrictionRuleRecord {
        id: Uuid::new_v4().to_string(),
        scope: input.scope,
        target_id,
        excluded: Vec::new(),
        detached_from: None,
        kind: input.kind,
        pattern: input.pattern,
        match_mode: input.match_mode,
        action: input.action,
        enabled: input.enabled,
        title: input.title,
        description: input.description,
        created_at: String::new(),
        updated_at: String::new(),
    };
    repo.insert(&record)?;
    repo.get(&record.id)?
        .ok_or_else(|| internal("Created restriction rule disappeared after insert"))
}

/// Updates an existing rule, preserving its identity, exclusions and detach
/// source.
pub fn update_restriction_rule(
    repo: &dyn RestrictionRulesRepository,
    projects: &dyn ProjectSettingsLookup,
    id: &str,
    input: RestrictionRuleInput,
) -> SettingsResult<RestrictionRuleRecord> {
    let existing = repo.get(id)?.ok_or_else(rule_not_found)?;
    let target_id = validate_input(&input, projects)?;
    let updated = RestrictionRuleRecord {
        id: existing.id,
        scope: input.scope,
        target_id,
        excluded: existing.excluded,
        detached_from: existing.detached_from,
        kind: input.kind,
        pattern: input.pattern,
        match_mode: input.match_mode,
        action: input.action,
        enabled: input.enabled,
        title: input.title,
        description: input.description,
        created_at: existing.created_at,
        updated_at: String::new(),
    };
    repo.update(&updated)?;
    repo.get(&updated.id)?
        .ok_or_else(|| internal("Updated restriction rule disappeared after update"))
}

/// Deletes a rule; an unknown identifier is `NotFound`.
pub fn delete_restriction_rule(
    repo: &dyn RestrictionRulesRepository,
    id: &str,
) -> SettingsResult<()> {
    let deleted = repo.delete(id)?;
    if deleted {
        Ok(())
    } else {
        Err(rule_not_found())
    }
}

fn validate_inherited_target(
    rule: &RestrictionRuleRecord,
    project_target: &ScopeTarget,
    action: &str,
) -> SettingsResult<()> {
    match rule.scope {
        RestrictionScope::Global => Ok(()),
        RestrictionScope::Group => {
            if rule.target_id != project_target.group_id {
                return Err(validation(format!(
                    "Restriction rule is not inherited by this project and cannot be {action}"
                )));
            }
            Ok(())
        }
        RestrictionScope::Project => Err(validation(format!(
            "Project restriction rules cannot be {action}"
        ))),
    }
}

/// Excludes or restores an inherited rule for one project.
pub fn set_restriction_rule_excluded(
    repo: &dyn RestrictionRulesRepository,
    projects: &dyn ProjectSettingsLookup,
    rule_id: &str,
    project_id: &str,
    excluded: bool,
) -> SettingsResult<RestrictionRuleRecord> {
    let project_target = resolve_scope(RestrictionScope::Project, Some(project_id), projects)?;
    let project_id = project_target
        .target_id
        .as_deref()
        .ok_or_else(|| validation("Project restriction rule requires a target_id"))?;
    let rule = repo.get(rule_id)?.ok_or_else(rule_not_found)?;
    validate_inherited_target(&rule, &project_target, "excluded")?;
    let mut updated = rule;
    if excluded {
        if !updated.excluded.iter().any(|id| id == project_id) {
            updated.excluded.push(project_id.to_string());
        }
    } else {
        updated.excluded.retain(|id| id != project_id);
    }
    updated.updated_at.clear();
    repo.update(&updated)?;
    repo.get(&updated.id)?
        .ok_or_else(|| internal("Excluded restriction rule disappeared after update"))
}

/// Atomically detaches an inherited rule into a project rule, applying
/// optional partial overrides and excluding the parent for that project.
pub fn detach_restriction_rule(
    repo: &dyn RestrictionRulesRepository,
    projects: &dyn ProjectSettingsLookup,
    rule_id: &str,
    project_id: &str,
    overrides: Option<RestrictionRuleOverrides>,
) -> SettingsResult<RestrictionRuleRecord> {
    let project_target = resolve_scope(RestrictionScope::Project, Some(project_id), projects)?;
    let target_project = project_target
        .target_id
        .clone()
        .ok_or_else(|| validation("Project restriction rule requires a target_id"))?;
    let parent = repo.get(rule_id)?.ok_or_else(rule_not_found)?;
    validate_inherited_target(&parent, &project_target, "detached")?;
    let overrides = overrides.unwrap_or_default();
    let input = RestrictionRuleInput {
        scope: RestrictionScope::Project,
        target_id: Some(target_project.clone()),
        kind: overrides.kind.unwrap_or(parent.kind),
        pattern: overrides.pattern.unwrap_or_else(|| parent.pattern.clone()),
        match_mode: overrides.match_mode.unwrap_or(parent.match_mode),
        action: overrides.action.unwrap_or(parent.action),
        enabled: overrides.enabled.unwrap_or(parent.enabled),
        title: overrides.title.unwrap_or_else(|| parent.title.clone()),
        description: overrides
            .description
            .unwrap_or_else(|| parent.description.clone()),
    };
    let child_target_id = validate_input(&input, projects)?;
    let child = RestrictionRuleRecord {
        id: Uuid::new_v4().to_string(),
        scope: input.scope,
        target_id: child_target_id,
        excluded: Vec::new(),
        detached_from: Some(parent.id.clone()),
        kind: input.kind,
        pattern: input.pattern,
        match_mode: input.match_mode,
        action: input.action,
        enabled: input.enabled,
        title: input.title,
        description: input.description,
        created_at: String::new(),
        updated_at: String::new(),
    };
    let mut updated_parent = parent;
    if !updated_parent
        .excluded
        .iter()
        .any(|id| id == &target_project)
    {
        updated_parent.excluded.push(target_project);
    }
    updated_parent.updated_at.clear();
    repo.detach_rule(&updated_parent, &child)?;
    repo.get(&child.id)?
        .ok_or_else(|| internal("Detached restriction rule disappeared after detach"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::RestrictionAction;
    use crate::test_support::{
        memory_restrictions_repository, record, MemoryRestrictionRulesRepository, StubProjects,
    };
    use std::sync::Arc;

    fn fixture() -> (Arc<MemoryRestrictionRulesRepository>, StubProjects) {
        let projects = StubProjects::new();
        projects.insert(record(
            "group",
            true,
            None,
            crate::models::PartialGitSettings::default(),
            None,
        ));
        projects.insert(record(
            "project",
            false,
            Some("group"),
            crate::models::PartialGitSettings::default(),
            None,
        ));
        projects.insert(record(
            "other",
            false,
            None,
            crate::models::PartialGitSettings::default(),
            None,
        ));
        projects.insert(record(
            "other-group",
            true,
            None,
            crate::models::PartialGitSettings::default(),
            None,
        ));
        (memory_restrictions_repository(), projects)
    }

    fn base_input(
        scope: RestrictionScope,
        target_id: Option<&str>,
        kind: RestrictionRuleKind,
        match_mode: RestrictionMatchMode,
        pattern: &str,
    ) -> RestrictionRuleInput {
        RestrictionRuleInput {
            scope,
            target_id: target_id.map(str::to_string),
            kind,
            pattern: pattern.to_string(),
            match_mode,
            action: RestrictionAction::Ask,
            enabled: true,
            title: "Rule title".to_string(),
            description: "Rule description".to_string(),
        }
    }

    fn command_input(scope: RestrictionScope, target_id: Option<&str>) -> RestrictionRuleInput {
        base_input(
            scope,
            target_id,
            RestrictionRuleKind::Command,
            RestrictionMatchMode::Substring,
            "rm -rf",
        )
    }

    fn create_global(
        repo: &dyn RestrictionRulesRepository,
        projects: &StubProjects,
    ) -> RestrictionRuleRecord {
        create_restriction_rule(
            repo,
            projects,
            command_input(RestrictionScope::Global, None),
        )
        .expect("create global rule")
    }

    #[test]
    fn validates_rule_fields_and_pattern_syntax() {
        let (repo, projects) = fixture();
        let repo = repo.as_ref();
        let base = command_input(RestrictionScope::Global, None);

        for title in ["", "   "] {
            let mut input = base.clone();
            input.title = title.to_string();
            let error = create_restriction_rule(repo, &projects, input).expect_err(title);
            assert!(matches!(error, SettingsError::Validation { .. }));
        }
        for pattern in ["", "   "] {
            let mut input = base.clone();
            input.pattern = pattern.to_string();
            let error = create_restriction_rule(repo, &projects, input).expect_err(pattern);
            assert!(matches!(error, SettingsError::Validation { .. }));
        }

        let mut command_glob = base.clone();
        command_glob.match_mode = RestrictionMatchMode::Glob;
        command_glob.pattern = "*.pem".to_string();
        assert!(matches!(
            create_restriction_rule(repo, &projects, command_glob),
            Err(SettingsError::Validation { .. })
        ));

        let mut invalid_regex = base.clone();
        invalid_regex.match_mode = RestrictionMatchMode::Regex;
        invalid_regex.pattern = "[".to_string();
        assert!(matches!(
            create_restriction_rule(repo, &projects, invalid_regex),
            Err(SettingsError::Validation { .. })
        ));
        let mut valid_regex = base.clone();
        valid_regex.match_mode = RestrictionMatchMode::Regex;
        valid_regex.pattern = r"rm\s+-rf".to_string();
        create_restriction_rule(repo, &projects, valid_regex).expect("valid regex");

        for kind in [
            RestrictionRuleKind::ReadFile,
            RestrictionRuleKind::WriteFile,
        ] {
            for mode in [RestrictionMatchMode::Substring, RestrictionMatchMode::Regex] {
                let input = base_input(RestrictionScope::Global, None, kind, mode, "*.pem");
                assert!(matches!(
                    create_restriction_rule(repo, &projects, input),
                    Err(SettingsError::Validation { .. })
                ));
            }
            let invalid_glob = base_input(
                RestrictionScope::Global,
                None,
                kind,
                RestrictionMatchMode::Glob,
                "[unclosed",
            );
            assert!(matches!(
                create_restriction_rule(repo, &projects, invalid_glob),
                Err(SettingsError::Validation { .. })
            ));
            for pattern in [".env", "*.pem", "secrets/**"] {
                let valid = base_input(
                    RestrictionScope::Global,
                    None,
                    kind,
                    RestrictionMatchMode::Glob,
                    pattern,
                );
                create_restriction_rule(repo, &projects, valid).expect(pattern);
            }
        }
    }

    #[test]
    fn validates_scope_and_target_against_the_project_lookup() {
        let (repo, projects) = fixture();
        let repo = repo.as_ref();

        let global_with_target = command_input(RestrictionScope::Global, Some("project"));
        assert!(matches!(
            create_restriction_rule(repo, &projects, global_with_target),
            Err(SettingsError::Validation { .. })
        ));
        for target in [None, Some(""), Some("   ")] {
            let input = command_input(RestrictionScope::Group, target);
            assert!(matches!(
                create_restriction_rule(repo, &projects, input),
                Err(SettingsError::Validation { .. })
            ));
            let input = command_input(RestrictionScope::Project, target);
            assert!(matches!(
                create_restriction_rule(repo, &projects, input),
                Err(SettingsError::Validation { .. })
            ));
        }
        assert!(matches!(
            create_restriction_rule(
                repo,
                &projects,
                command_input(RestrictionScope::Group, Some("missing"))
            ),
            Err(SettingsError::NotFound { .. })
        ));
        assert!(matches!(
            create_restriction_rule(
                repo,
                &projects,
                command_input(RestrictionScope::Project, Some("missing"))
            ),
            Err(SettingsError::NotFound { .. })
        ));
        assert!(matches!(
            create_restriction_rule(
                repo,
                &projects,
                command_input(RestrictionScope::Group, Some("project"))
            ),
            Err(SettingsError::Validation { .. })
        ));
        assert!(matches!(
            create_restriction_rule(
                repo,
                &projects,
                command_input(RestrictionScope::Project, Some("group"))
            ),
            Err(SettingsError::Validation { .. })
        ));

        let global = create_restriction_rule(
            repo,
            &projects,
            command_input(RestrictionScope::Global, None),
        )
        .expect("global");
        assert_eq!(global.scope, RestrictionScope::Global);
        assert_eq!(global.target_id, None);
        assert!(global.excluded.is_empty());
        assert_eq!(global.detached_from, None);
        assert!(Uuid::parse_str(&global.id).is_ok());
        assert!(!global.created_at.is_empty());
        assert!(!global.updated_at.is_empty());

        let group = create_restriction_rule(
            repo,
            &projects,
            command_input(RestrictionScope::Group, Some("group")),
        )
        .expect("group");
        assert_eq!(group.target_id.as_deref(), Some("group"));
        let project = create_restriction_rule(
            repo,
            &projects,
            command_input(RestrictionScope::Project, Some("project")),
        )
        .expect("project");
        assert_eq!(project.target_id.as_deref(), Some("project"));
    }

    #[test]
    fn lists_levels_and_resolves_project_inheritance_with_origins() {
        let (repo, projects) = fixture();
        let repo = repo.as_ref();
        let global = create_global(repo, &projects);
        let group = create_restriction_rule(
            repo,
            &projects,
            command_input(RestrictionScope::Group, Some("group")),
        )
        .unwrap();
        let project = create_restriction_rule(
            repo,
            &projects,
            command_input(RestrictionScope::Project, Some("project")),
        )
        .unwrap();
        create_restriction_rule(
            repo,
            &projects,
            command_input(RestrictionScope::Project, Some("other")),
        )
        .unwrap();
        create_restriction_rule(
            repo,
            &projects,
            command_input(RestrictionScope::Group, Some("other-group")),
        )
        .unwrap();

        let global_rules =
            list_restriction_rules(repo, &projects, RestrictionScope::Global, None).unwrap();
        assert_eq!(global_rules.len(), 1);
        assert_eq!(global_rules[0].rule.id, global.id);
        assert_eq!(global_rules[0].origin, RestrictionScope::Global);

        let group_rules =
            list_restriction_rules(repo, &projects, RestrictionScope::Group, Some("group"))
                .unwrap();
        assert_eq!(group_rules.len(), 1);
        assert_eq!(group_rules[0].rule.id, group.id);
        assert_eq!(group_rules[0].origin, RestrictionScope::Group);

        let project_rules =
            list_restriction_rules(repo, &projects, RestrictionScope::Project, Some("project"))
                .unwrap();
        assert_eq!(project_rules.len(), 3);
        assert_eq!(project_rules[0].rule.id, global.id);
        assert_eq!(project_rules[0].origin, RestrictionScope::Global);
        assert_eq!(project_rules[1].rule.id, group.id);
        assert_eq!(project_rules[1].origin, RestrictionScope::Group);
        assert_eq!(project_rules[2].rule.id, project.id);
        assert_eq!(project_rules[2].origin, RestrictionScope::Project);

        assert!(matches!(
            list_restriction_rules(repo, &projects, RestrictionScope::Project, Some("missing")),
            Err(SettingsError::NotFound { .. })
        ));
        assert!(matches!(
            list_restriction_rules(repo, &projects, RestrictionScope::Global, Some("project")),
            Err(SettingsError::Validation { .. })
        ));
    }

    #[test]
    fn updates_preserve_identity_and_reject_invalid_input() {
        let (repo, projects) = fixture();
        let repo = repo.as_ref();
        let created = create_global(repo, &projects);
        let mut input = command_input(RestrictionScope::Global, None);
        input.title = "Updated title".to_string();
        input.action = RestrictionAction::Deny;
        input.enabled = false;
        input.kind = RestrictionRuleKind::ReadFile;
        input.match_mode = RestrictionMatchMode::Glob;
        input.pattern = ".env".to_string();
        let updated =
            update_restriction_rule(repo, &projects, &created.id, input.clone()).expect("update");
        assert_eq!(updated.id, created.id);
        assert_eq!(updated.title, "Updated title");
        assert_eq!(updated.action, RestrictionAction::Deny);
        assert!(!updated.enabled);
        assert_eq!(updated.kind, RestrictionRuleKind::ReadFile);
        assert_eq!(updated.match_mode, RestrictionMatchMode::Glob);
        assert_eq!(updated.pattern, ".env");
        assert_eq!(updated.created_at, created.created_at);

        let mut invalid = input.clone();
        invalid.match_mode = RestrictionMatchMode::Regex;
        invalid.pattern = "(".to_string();
        assert!(matches!(
            update_restriction_rule(repo, &projects, &created.id, invalid),
            Err(SettingsError::Validation { .. })
        ));
        let stored = repo.get(&created.id).unwrap().unwrap();
        assert!(!stored.enabled && stored.pattern == ".env");
        assert_eq!(stored.title, "Updated title");
        assert!(matches!(
            update_restriction_rule(
                repo,
                &projects,
                "missing",
                command_input(RestrictionScope::Global, None)
            ),
            Err(SettingsError::NotFound { .. })
        ));
    }

    #[test]
    fn deletes_rules_and_reports_missing_identifiers() {
        let (repo, projects) = fixture();
        let repo = repo.as_ref();
        let created = create_global(repo, &projects);
        delete_restriction_rule(repo, &created.id).expect("delete");
        assert_eq!(repo.get(&created.id).unwrap(), None);
        assert!(matches!(
            delete_restriction_rule(repo, &created.id),
            Err(SettingsError::NotFound { .. })
        ));
        assert!(matches!(
            delete_restriction_rule(repo, "missing"),
            Err(SettingsError::NotFound { .. })
        ));
    }

    #[test]
    fn excludes_and_restores_inherited_rules_for_one_project() {
        let (repo, projects) = fixture();
        let repo = repo.as_ref();
        let global = create_global(repo, &projects);
        let group = create_restriction_rule(
            repo,
            &projects,
            command_input(RestrictionScope::Group, Some("group")),
        )
        .unwrap();
        let own = create_restriction_rule(
            repo,
            &projects,
            command_input(RestrictionScope::Project, Some("project")),
        )
        .unwrap();

        let effective = effective_restriction_rules(repo, &projects, "project").unwrap();
        assert_eq!(effective.len(), 3);
        assert_eq!(
            effective
                .iter()
                .map(|entry| entry.origin)
                .collect::<Vec<_>>(),
            vec![
                RestrictionScope::Global,
                RestrictionScope::Group,
                RestrictionScope::Project
            ]
        );
        let other = effective_restriction_rules(repo, &projects, "other").unwrap();
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].rule.id, global.id);

        let excluded =
            set_restriction_rule_excluded(repo, &projects, &global.id, "project", true).unwrap();
        assert_eq!(excluded.excluded, vec!["project".to_string()]);
        let effective = effective_restriction_rules(repo, &projects, "project").unwrap();
        assert_eq!(effective.len(), 2);
        assert!(effective.iter().all(|entry| entry.rule.id != global.id));
        assert_eq!(
            effective_restriction_rules(repo, &projects, "other")
                .unwrap()
                .len(),
            1,
            "excluding for one project keeps the rule for other projects"
        );
        let listed =
            list_restriction_rules(repo, &projects, RestrictionScope::Project, Some("project"))
                .unwrap();
        let listed_global = listed
            .iter()
            .find(|entry| entry.rule.id == global.id)
            .expect("excluded inherited rule stays listed for the project");
        assert_eq!(listed_global.rule.excluded, vec!["project".to_string()]);

        let excluded_again =
            set_restriction_rule_excluded(repo, &projects, &global.id, "project", true).unwrap();
        assert_eq!(excluded_again.excluded, vec!["project".to_string()]);

        set_restriction_rule_excluded(repo, &projects, &group.id, "project", true).unwrap();
        let effective = effective_restriction_rules(repo, &projects, "project").unwrap();
        assert_eq!(effective.len(), 1);
        assert_eq!(effective[0].rule.id, own.id);

        let restored =
            set_restriction_rule_excluded(repo, &projects, &global.id, "project", false).unwrap();
        assert!(restored.excluded.is_empty());
        let effective = effective_restriction_rules(repo, &projects, "project").unwrap();
        assert_eq!(effective.len(), 2);
        assert!(effective.iter().any(|entry| entry.rule.id == global.id));
        assert!(effective.iter().all(|entry| entry.rule.id != group.id));

        assert!(matches!(
            set_restriction_rule_excluded(repo, &projects, "missing", "project", true),
            Err(SettingsError::NotFound { .. })
        ));
        assert!(matches!(
            set_restriction_rule_excluded(repo, &projects, &global.id, "missing", true),
            Err(SettingsError::NotFound { .. })
        ));
        assert!(matches!(
            set_restriction_rule_excluded(repo, &projects, &own.id, "project", true),
            Err(SettingsError::Validation { .. })
        ));
        let other_group_rule = create_restriction_rule(
            repo,
            &projects,
            command_input(RestrictionScope::Group, Some("other-group")),
        )
        .unwrap();
        assert!(matches!(
            set_restriction_rule_excluded(repo, &projects, &other_group_rule.id, "project", true),
            Err(SettingsError::Validation { .. })
        ));
    }

    #[test]
    fn effective_rules_skip_disabled_rules_and_missing_projects() {
        let (repo, projects) = fixture();
        let repo = repo.as_ref();
        let mut global_input = command_input(RestrictionScope::Global, None);
        global_input.enabled = false;
        let global = create_restriction_rule(repo, &projects, global_input).unwrap();
        let group = create_restriction_rule(
            repo,
            &projects,
            command_input(RestrictionScope::Group, Some("group")),
        )
        .unwrap();
        let mut own_input = command_input(RestrictionScope::Project, Some("project"));
        own_input.enabled = false;
        let own = create_restriction_rule(repo, &projects, own_input).unwrap();

        let effective = effective_restriction_rules(repo, &projects, "project").unwrap();
        assert_eq!(effective.len(), 1);
        assert_eq!(effective[0].rule.id, group.id);

        let listed =
            list_restriction_rules(repo, &projects, RestrictionScope::Global, None).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].rule.id, global.id);
        let listed_own =
            list_restriction_rules(repo, &projects, RestrictionScope::Project, Some("project"))
                .unwrap();
        assert!(listed_own.iter().any(|entry| entry.rule.id == own.id));

        assert!(matches!(
            effective_restriction_rules(repo, &projects, "missing"),
            Err(SettingsError::NotFound { .. })
        ));
        assert!(matches!(
            effective_restriction_rules(repo, &projects, "group"),
            Err(SettingsError::Validation { .. })
        ));
    }

    #[test]
    fn detach_copies_parent_with_partial_overrides_and_excludes_it() {
        let (repo, projects) = fixture();
        let repo = repo.as_ref();
        let mut parent_input = command_input(RestrictionScope::Group, Some("group"));
        parent_input.match_mode = RestrictionMatchMode::Regex;
        parent_input.pattern = r"rm\s+-rf".to_string();
        parent_input.title = "Parent".to_string();
        parent_input.description = "Parent description".to_string();
        let parent = create_restriction_rule(repo, &projects, parent_input).unwrap();

        let child = detach_restriction_rule(
            repo,
            &projects,
            &parent.id,
            "project",
            Some(RestrictionRuleOverrides {
                action: Some(RestrictionAction::Deny),
                ..RestrictionRuleOverrides::default()
            }),
        )
        .expect("detach");
        assert_ne!(child.id, parent.id);
        assert_eq!(child.scope, RestrictionScope::Project);
        assert_eq!(child.target_id.as_deref(), Some("project"));
        assert!(child.excluded.is_empty());
        assert_eq!(child.detached_from.as_deref(), Some(parent.id.as_str()));
        assert_eq!(child.kind, parent.kind);
        assert_eq!(child.pattern, parent.pattern);
        assert_eq!(child.match_mode, parent.match_mode);
        assert_eq!(child.action, RestrictionAction::Deny);
        assert_eq!(child.enabled, parent.enabled);
        assert_eq!(child.title, parent.title);
        assert_eq!(child.description, parent.description);
        assert!(!child.created_at.is_empty());
        assert!(!child.updated_at.is_empty());

        let stored_parent = repo.get(&parent.id).unwrap().unwrap();
        assert_eq!(stored_parent.excluded, vec!["project".to_string()]);
        assert_eq!(stored_parent.action, RestrictionAction::Ask);
        assert_eq!(stored_parent.pattern, parent.pattern);

        let effective = effective_restriction_rules(repo, &projects, "project").unwrap();
        assert_eq!(effective.len(), 1);
        assert_eq!(effective[0].rule.id, child.id);
        assert_eq!(effective[0].origin, RestrictionScope::Project);

        let listed =
            list_restriction_rules(repo, &projects, RestrictionScope::Project, Some("project"))
                .unwrap();
        assert!(listed.iter().any(|entry| {
            entry.rule.id == parent.id
                && entry.origin == RestrictionScope::Group
                && entry.rule.excluded.contains(&"project".to_string())
        }));
        assert!(listed.iter().any(|entry| entry.rule.id == child.id));
    }

    #[test]
    fn detach_without_overrides_copies_every_field() {
        let (repo, projects) = fixture();
        let repo = repo.as_ref();
        let mut parent_input = base_input(
            RestrictionScope::Global,
            None,
            RestrictionRuleKind::WriteFile,
            RestrictionMatchMode::Glob,
            "migrations/**",
        );
        parent_input.action = RestrictionAction::Deny;
        parent_input.enabled = false;
        let parent = create_restriction_rule(repo, &projects, parent_input).unwrap();
        let child = detach_restriction_rule(repo, &projects, &parent.id, "project", None).unwrap();
        assert_eq!(child.kind, parent.kind);
        assert_eq!(child.pattern, parent.pattern);
        assert_eq!(child.match_mode, parent.match_mode);
        assert_eq!(child.action, parent.action);
        assert_eq!(child.enabled, parent.enabled);
        assert_eq!(child.title, parent.title);
        assert_eq!(child.description, parent.description);
        assert_eq!(child.detached_from.as_deref(), Some(parent.id.as_str()));
        assert!(
            effective_restriction_rules(repo, &projects, "project")
                .unwrap()
                .is_empty(),
            "a disabled parent copy stays inactive"
        );
    }

    #[test]
    fn failed_detach_leaves_parent_and_rules_unchanged() {
        let (repo, projects) = fixture();
        let repo = repo.as_ref();
        let mut parent_input = command_input(RestrictionScope::Global, None);
        parent_input.match_mode = RestrictionMatchMode::Regex;
        parent_input.pattern = r"rm\s+-rf".to_string();
        let parent = create_restriction_rule(repo, &projects, parent_input).unwrap();
        let before = repo.list_all().unwrap();

        let invalid_pattern = detach_restriction_rule(
            repo,
            &projects,
            &parent.id,
            "project",
            Some(RestrictionRuleOverrides {
                pattern: Some("[".to_string()),
                ..RestrictionRuleOverrides::default()
            }),
        )
        .expect_err("invalid regex");
        assert!(matches!(invalid_pattern, SettingsError::Validation { .. }));

        let mismatched_kind = detach_restriction_rule(
            repo,
            &projects,
            &parent.id,
            "project",
            Some(RestrictionRuleOverrides {
                kind: Some(RestrictionRuleKind::ReadFile),
                ..RestrictionRuleOverrides::default()
            }),
        )
        .expect_err("kind/match_mode mismatch");
        assert!(matches!(mismatched_kind, SettingsError::Validation { .. }));

        let empty_title = detach_restriction_rule(
            repo,
            &projects,
            &parent.id,
            "project",
            Some(RestrictionRuleOverrides {
                title: Some("  ".to_string()),
                ..RestrictionRuleOverrides::default()
            }),
        )
        .expect_err("empty title");
        assert!(matches!(empty_title, SettingsError::Validation { .. }));

        assert_eq!(repo.list_all().unwrap(), before);
        let stored_parent = repo.get(&parent.id).unwrap().unwrap();
        assert!(stored_parent.excluded.is_empty());

        assert!(matches!(
            detach_restriction_rule(repo, &projects, "missing", "project", None),
            Err(SettingsError::NotFound { .. })
        ));
        assert!(matches!(
            detach_restriction_rule(repo, &projects, &parent.id, "missing", None),
            Err(SettingsError::NotFound { .. })
        ));
        let own = create_restriction_rule(
            repo,
            &projects,
            command_input(RestrictionScope::Project, Some("project")),
        )
        .unwrap();
        assert!(matches!(
            detach_restriction_rule(repo, &projects, &own.id, "project", None),
            Err(SettingsError::Validation { .. })
        ));
    }
}
