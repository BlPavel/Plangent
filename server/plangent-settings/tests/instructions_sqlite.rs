//! Integration tests of instruction storage, validation and resolution over
//! real SQLite (post-025 schema) and a real `plangent-projects` facade.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use plangent_builtins::default_instruction_text_by_type;
use plangent_git::Git;
use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::{SqliteDatabase, SqliteTransaction};
use plangent_platform::db::DbError;
use plangent_platform::secrets::InMemoryVault;
use plangent_projects::models::{ProjectKind, ProjectsResult, SourceType};
use plangent_projects::repositories::sqlite::{
    init_sqlite_schema as init_projects_schema, SqliteProjectsRepository,
};
use plangent_projects::repositories::{ActiveTasksCounter, NewProjectRecord, ProjectsRepository};
use plangent_projects::Projects;
use plangent_settings::models::{
    CodeReviewSkillSelection, InstructionLevel, InstructionTextSourceLevel, LibraryAvailability,
    LibraryItemFilter, LibraryItemMutationOutcome, LibraryItemRemovalOutcome, LibraryItemType,
    LibraryItemWithContent, LibraryOrigin, LibraryScope, MaterialReviewSkillType,
    SaveLibraryItemInput, SettingsError, SettingsResult,
};
use plangent_settings::repositories::sqlite::init_sqlite_schema as init_settings_schema;
use plangent_settings::unchecked;
use plangent_settings::Settings;
use rusqlite::params;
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
        default_agent_id: None,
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

struct Fixture {
    db: SqliteDatabase,
    settings: Settings,
}

impl Fixture {
    fn new() -> Self {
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
            json!({}),
        ))
        .expect("insert group");
        repo.insert(&project_record(
            "project",
            ProjectKind::Project,
            Some("group"),
            json!({}),
        ))
        .expect("insert project");
        repo.insert(&project_record(
            "sibling",
            ProjectKind::Project,
            Some("group"),
            json!({}),
        ))
        .expect("insert sibling");
        repo.insert(&project_record(
            "other",
            ProjectKind::Project,
            None,
            json!({}),
        ))
        .expect("insert other");
        repo.insert(&project_record(
            "source",
            ProjectKind::Source,
            None,
            json!({}),
        ))
        .expect("insert source");
        let projects = Arc::new(Projects::with_sqlite(
            db.clone(),
            integrations,
            Git::default(),
            Arc::new(NoActiveTasks),
            PathBuf::from("unused-data-dir"),
        ));
        let settings = Settings::with_sqlite(db.clone(), Arc::new(InMemoryVault::new()), projects);
        Self { db, settings }
    }

    fn save(&self, input: SaveLibraryItemInput) -> SettingsResult<LibraryItemMutationOutcome> {
        in_tx(&self.db, |tx| {
            unchecked::save_library_item_in_tx(&self.settings, tx, input)
        })
    }

    fn save_ok(&self, input: SaveLibraryItemInput) -> LibraryItemMutationOutcome {
        self.save(input).expect("save library item")
    }

    fn set_override(
        &self,
        id: &str,
        agent_type: &str,
        content: Option<&str>,
    ) -> SettingsResult<LibraryItemWithContent> {
        in_tx(&self.db, |tx| {
            unchecked::set_library_override_in_tx(&self.settings, tx, id, agent_type, content)
        })
    }

    fn remove(
        &self,
        id: &str,
        project_id: Option<&str>,
    ) -> SettingsResult<LibraryItemRemovalOutcome> {
        in_tx(&self.db, |tx| {
            unchecked::remove_or_exclude_library_item_in_tx(&self.settings, tx, id, project_id)
        })
    }

    fn get(&self, id: &str) -> Option<LibraryItemWithContent> {
        self.settings.get_library_item(id).expect("get item")
    }
}

fn in_tx<T>(
    db: &SqliteDatabase,
    work: impl FnOnce(&mut SqliteTransaction<'_>) -> SettingsResult<T>,
) -> SettingsResult<T> {
    let mut outcome: Option<SettingsResult<T>> = None;
    let transaction_result = db.in_transaction(|tx| {
        let value = work(tx);
        let failed = value.is_err();
        outcome = Some(value);
        if failed {
            Err(DbError::Query {
                message: "settings operation failed".to_string(),
            })
        } else {
            Ok(())
        }
    });
    match transaction_result {
        Ok(()) => outcome.expect("work ran"),
        Err(error) => match outcome.expect("work ran") {
            Err(settings_error) => Err(settings_error),
            Ok(_) => Err(SettingsError::Internal {
                message: error.to_string(),
            }),
        },
    }
}

fn item_input(
    item_type: LibraryItemType,
    slug: &str,
    title: &str,
    scope: LibraryScope,
    targets: &[&str],
    content: &str,
) -> SaveLibraryItemInput {
    SaveLibraryItemInput {
        item_type: Some(item_type),
        slug: Some(slug.to_string()),
        title: Some(title.to_string()),
        description: Some(String::new()),
        scope: Some(scope),
        targets: Some(targets.iter().map(|target| target.to_string()).collect()),
        own_only: Some(Vec::new()),
        content: Some(content.to_string()),
        ..SaveLibraryItemInput::default()
    }
}

fn set_project_git_settings(db: &SqliteDatabase, project_id: &str, value: Value) {
    let encoded = serde_json::to_string(&value).expect("encode git settings");
    db.with_connection(|conn| {
        conn.execute(
            "UPDATE projects SET git_settings = ?2 WHERE id = ?1",
            params![project_id, encoded],
        )?;
        Ok(())
    })
    .expect("update project git settings");
}

#[test]
fn validation_rejects_invalid_availability_and_item_fields() {
    let fixture = Fixture::new();
    let settings = &fixture.settings;

    let error = settings
        .validate_library_availability(LibraryAvailability {
            scope: LibraryScope::Project,
            targets: vec![],
            own_only: vec![],
        })
        .expect_err("project scope without targets");
    assert!(matches!(error, SettingsError::Validation { .. }));
    assert_eq!(error.status(), 400);

    let error = settings
        .validate_library_availability(LibraryAvailability {
            scope: LibraryScope::Global,
            targets: vec!["project".to_string()],
            own_only: vec![],
        })
        .expect_err("global scope with targets");
    assert!(matches!(error, SettingsError::Validation { .. }));

    let error = settings
        .validate_library_availability(LibraryAvailability {
            scope: LibraryScope::Project,
            targets: vec!["source".to_string()],
            own_only: vec![],
        })
        .expect_err("source cannot be a target");
    assert!(matches!(error, SettingsError::Validation { .. }));

    let error = settings
        .validate_library_availability(LibraryAvailability {
            scope: LibraryScope::Project,
            targets: vec!["project".to_string()],
            own_only: vec!["project".to_string()],
        })
        .expect_err("own_only must be a group");
    assert!(matches!(error, SettingsError::Validation { .. }));

    let error = settings
        .validate_library_availability(LibraryAvailability {
            scope: LibraryScope::Project,
            targets: vec!["group".to_string()],
            own_only: vec!["other".to_string()],
        })
        .expect_err("own_only must belong to targets and be a group");
    assert!(matches!(error, SettingsError::Validation { .. }));

    let normalized = settings
        .validate_library_availability(LibraryAvailability {
            scope: LibraryScope::Project,
            targets: vec![
                "group".to_string(),
                "group".to_string(),
                "project".to_string(),
            ],
            own_only: vec!["group".to_string(), "group".to_string()],
        })
        .expect("valid availability");
    assert_eq!(
        normalized.targets,
        vec!["group".to_string(), "project".to_string()]
    );
    assert_eq!(normalized.own_only, vec!["group".to_string()]);

    // `interview-instruction` is global-only, both in state and when saving.
    let error = settings
        .instruction_text_state(
            LibraryItemType::InterviewInstruction,
            LibraryScope::Project,
            Some("project"),
        )
        .expect_err("global-only instruction at project scope");
    assert!(matches!(error, SettingsError::Validation { .. }));
    assert_eq!(error.to_string(), "This instruction is global only");

    let error = fixture
        .save(item_input(
            LibraryItemType::InterviewInstruction,
            "interview_instruction",
            "Interview",
            LibraryScope::Project,
            &["project"],
            "text",
        ))
        .expect_err("global-only item save");
    assert!(matches!(error, SettingsError::Validation { .. }));
    assert_eq!(error.status(), 400);

    // singlePerLevel conflicts are 409.
    fixture.save_ok(item_input(
        LibraryItemType::PlanTemplate,
        "plan_template",
        "Plan",
        LibraryScope::Global,
        &[],
        "global plan",
    ));
    let error = fixture
        .save(item_input(
            LibraryItemType::PlanTemplate,
            "plan_template",
            "Plan",
            LibraryScope::Global,
            &[],
            "second global plan",
        ))
        .expect_err("single per level conflict");
    assert!(matches!(error, SettingsError::Conflict { .. }));
    assert_eq!(error.status(), 409);

    // Ordinary skills/commands reject duplicate slugs with 409.
    for (item_type, slug) in [
        (LibraryItemType::Skill, "duplicate-skill"),
        (LibraryItemType::Command, "duplicate-command"),
    ] {
        fixture.save_ok(item_input(
            item_type,
            slug,
            "First",
            LibraryScope::Global,
            &[],
            "first",
        ));
        let error = fixture
            .save(item_input(
                item_type,
                slug,
                "Second",
                LibraryScope::Project,
                &["project"],
                "second",
            ))
            .expect_err("duplicate slug");
        assert!(matches!(error, SettingsError::Conflict { .. }));
        assert_eq!(error.status(), 409);
    }
}

#[test]
fn resolves_instruction_hierarchy_disabled_items_and_saved_empty_template() {
    let fixture = Fixture::new();
    let settings = &fixture.settings;
    let default_plan_template =
        default_instruction_text_by_type("plan-template").expect("builtin plan template");

    let initial = settings
        .resolve_instruction_text(LibraryItemType::PlanTemplate, Some("project"))
        .expect("initial resolve");
    assert_eq!(initial.content, default_plan_template);
    assert_eq!(initial.level, InstructionLevel::Default);
    assert_eq!(initial.item_id, None);
    assert_eq!(initial.slug, "plan_template");
    assert!(!initial.global_only);

    let global = fixture
        .save_ok(item_input(
            LibraryItemType::PlanTemplate,
            "plan_template",
            "Global plan",
            LibraryScope::Global,
            &[],
            "global plan",
        ))
        .item;
    let group = fixture
        .save_ok(item_input(
            LibraryItemType::PlanTemplate,
            "plan_template",
            "Group plan",
            LibraryScope::Project,
            &["group"],
            "group plan",
        ))
        .item;
    let direct = fixture
        .save_ok(item_input(
            LibraryItemType::PlanTemplate,
            "plan_template",
            "Project plan",
            LibraryScope::Project,
            &["project"],
            "project plan",
        ))
        .item;

    let resolved = settings
        .resolve_instruction_text(LibraryItemType::PlanTemplate, Some("project"))
        .expect("direct resolve");
    assert_eq!(resolved.content, "project plan");
    assert_eq!(resolved.level, InstructionLevel::Direct);
    assert_eq!(resolved.item_id.as_deref(), Some(direct.id.as_str()));

    let state = settings
        .instruction_text_state(
            LibraryItemType::PlanTemplate,
            LibraryScope::Project,
            Some("project"),
        )
        .expect("instruction state");
    assert_eq!(state.content, "project plan");
    assert_eq!(state.default_content, default_plan_template);
    assert_eq!(state.source.level, InstructionTextSourceLevel::Own);
    assert_eq!(state.source.item_id.as_deref(), Some(direct.id.as_str()));
    assert_eq!(state.source.project_id.as_deref(), Some("project"));
    assert_eq!(state.source.name.as_deref(), Some("project"));
    let own = state.own.as_ref().expect("own item");
    assert_eq!(own.id, direct.id);
    assert_eq!(own.content, "project plan");
    let inherited = state.inherited.as_ref().expect("inherited group item");
    assert_eq!(inherited.content, "group plan");
    assert_eq!(inherited.source.level, InstructionTextSourceLevel::Group);
    assert_eq!(inherited.source.project_id.as_deref(), Some("group"));
    assert_eq!(inherited.source.name.as_deref(), Some("group"));

    // Disabling the direct item skips it and resolves the group item.
    fixture.save_ok(SaveLibraryItemInput {
        id: Some(direct.id.clone()),
        enabled: Some(false),
        ..SaveLibraryItemInput::default()
    });
    let resolved = settings
        .resolve_instruction_text(LibraryItemType::PlanTemplate, Some("project"))
        .expect("group resolve");
    assert_eq!(resolved.content, "group plan");
    assert_eq!(resolved.level, InstructionLevel::Group);
    assert_eq!(resolved.item_id.as_deref(), Some(group.id.as_str()));

    let sibling = settings
        .resolve_instruction_text(LibraryItemType::PlanTemplate, Some("sibling"))
        .expect("sibling resolves group");
    assert_eq!(sibling.content, "group plan");
    assert_eq!(sibling.level, InstructionLevel::Group);

    // A project without a group resolves the global item, then a saved empty
    // project template switches the built-in fallback off.
    let global_resolved = settings
        .resolve_instruction_text(LibraryItemType::PlanTemplate, Some("other"))
        .expect("global resolve");
    assert_eq!(global_resolved.content, "global plan");
    assert_eq!(global_resolved.level, InstructionLevel::Global);
    assert_eq!(global_resolved.item_id.as_deref(), Some(global.id.as_str()));

    fixture.save_ok(item_input(
        LibraryItemType::PlanTemplate,
        "plan_template",
        "Empty plan",
        LibraryScope::Project,
        &["other"],
        "",
    ));
    let empty = settings
        .resolve_instruction_text(LibraryItemType::PlanTemplate, Some("other"))
        .expect("empty template resolve");
    assert_eq!(empty.content, "");
    assert_eq!(empty.level, InstructionLevel::Direct);
    assert_eq!(empty.slug, "plan_template");

    // The global state view keeps the disabled global item as `own` while the
    // active text falls back to the built-in default.
    let global_state = settings
        .instruction_text_state(LibraryItemType::PlanTemplate, LibraryScope::Global, None)
        .expect("global state");
    assert_eq!(global_state.content, "global plan");
    assert_eq!(global_state.default_content, default_plan_template);
    assert_eq!(global_state.source.level, InstructionTextSourceLevel::Own);
    assert_eq!(
        global_state.source.item_id.as_deref(),
        Some(global.id.as_str())
    );
    assert!(global_state.inherited.is_none());
}

#[test]
fn review_skills_resolution_defaults_and_material_fallback() {
    let fixture = Fixture::new();
    let settings = &fixture.settings;

    let global_skill = fixture
        .save_ok(item_input(
            LibraryItemType::ReviewSkill,
            "global-focus",
            "Global skill",
            LibraryScope::Global,
            &[],
            "global focus",
        ))
        .item;
    let group_skill = fixture
        .save_ok(item_input(
            LibraryItemType::ReviewSkill,
            "group-focus",
            "Group skill",
            LibraryScope::Project,
            &["group"],
            "group focus",
        ))
        .item;
    let direct_skill = fixture
        .save_ok(item_input(
            LibraryItemType::ReviewSkill,
            "direct-focus",
            "Direct skill",
            LibraryScope::Project,
            &["project"],
            "direct focus",
        ))
        .item;
    let disabled_skill = fixture
        .save_ok(item_input(
            LibraryItemType::ReviewSkill,
            "disabled-focus",
            "Disabled skill",
            LibraryScope::Project,
            &["project"],
            "disabled focus",
        ))
        .item;
    fixture.save_ok(SaveLibraryItemInput {
        id: Some(disabled_skill.id.clone()),
        enabled: Some(false),
        ..SaveLibraryItemInput::default()
    });
    let excluded_skill = fixture
        .save_ok(item_input(
            LibraryItemType::ReviewSkill,
            "excluded-focus",
            "Excluded skill",
            LibraryScope::Project,
            &["group"],
            "excluded focus",
        ))
        .item;
    fixture
        .remove(&excluded_skill.id, Some("project"))
        .expect("exclude group skill for project");

    set_project_git_settings(
        &fixture.db,
        "project",
        json!({ "review_skill_id": direct_skill.id }),
    );

    let listed = settings
        .list_review_skills(LibraryItemType::ReviewSkill, "project")
        .expect("list review skills");
    let listed_ids: Vec<&str> = listed.iter().map(|skill| skill.id.as_str()).collect();
    assert_eq!(
        listed_ids,
        vec![
            direct_skill.id.as_str(),
            group_skill.id.as_str(),
            global_skill.id.as_str()
        ]
    );
    assert_eq!(
        listed.iter().map(|skill| skill.origin).collect::<Vec<_>>(),
        vec![
            LibraryOrigin::Direct,
            LibraryOrigin::Group,
            LibraryOrigin::Global
        ]
    );
    assert!(listed[0].is_default);
    assert!(!listed[1].is_default);
    assert!(!listed[2].is_default);

    let default_skill = settings
        .resolve_code_review_skill("project", CodeReviewSkillSelection::Default)
        .expect("default code review skill")
        .expect("project default");
    assert_eq!(default_skill.id, direct_skill.id);
    assert_eq!(default_skill.content, "direct focus");

    assert!(settings
        .resolve_code_review_skill("project", CodeReviewSkillSelection::None)
        .expect("none selection")
        .is_none());
    assert!(settings
        .resolve_code_review_skill("project", CodeReviewSkillSelection::Skill(String::new()))
        .expect("empty skill")
        .is_none());
    assert!(settings
        .resolve_code_review_skill(
            "project",
            CodeReviewSkillSelection::Skill("missing".to_string())
        )
        .expect("missing skill")
        .is_none());
    assert!(settings
        .resolve_code_review_skill(
            "project",
            CodeReviewSkillSelection::Skill(disabled_skill.id.clone())
        )
        .expect("disabled skill")
        .is_none());
    assert!(settings
        .resolve_code_review_skill(
            "project",
            CodeReviewSkillSelection::Skill(excluded_skill.id.clone())
        )
        .expect("excluded skill")
        .is_none());
    assert!(settings
        .resolve_code_review_skill(
            "project",
            CodeReviewSkillSelection::Skill(direct_skill.id.clone())
        )
        .expect("available skill")
        .is_some());

    // Default pointing at a disabled item resolves to none (no fallback).
    set_project_git_settings(
        &fixture.db,
        "project",
        json!({ "review_skill_id": disabled_skill.id }),
    );
    assert!(settings
        .resolve_code_review_skill("project", CodeReviewSkillSelection::Default)
        .expect("disabled default")
        .is_none());

    // Material review skills fall back to the nearest available item.
    let plan_global = fixture
        .save_ok(item_input(
            LibraryItemType::PlanReviewSkill,
            "global-plan",
            "Global plan",
            LibraryScope::Global,
            &[],
            "global plan skill",
        ))
        .item;
    let plan_group = fixture
        .save_ok(item_input(
            LibraryItemType::PlanReviewSkill,
            "group-plan",
            "Group plan",
            LibraryScope::Project,
            &["group"],
            "group plan skill",
        ))
        .item;
    let plan_direct = fixture
        .save_ok(item_input(
            LibraryItemType::PlanReviewSkill,
            "direct-plan",
            "Direct plan",
            LibraryScope::Project,
            &["project"],
            "direct plan skill",
        ))
        .item;

    let fallback = settings
        .resolve_material_review_skill(
            MaterialReviewSkillType::PlanReviewSkill,
            "project",
            Some("missing"),
        )
        .expect("material fallback")
        .expect("nearest available direct skill");
    assert_eq!(fallback.id, plan_direct.id);
    assert_eq!(fallback.content, "direct plan skill");

    fixture.save_ok(SaveLibraryItemInput {
        id: Some(plan_direct.id.clone()),
        enabled: Some(false),
        ..SaveLibraryItemInput::default()
    });
    let fallback = settings
        .resolve_material_review_skill(
            MaterialReviewSkillType::PlanReviewSkill,
            "project",
            Some(plan_direct.id.as_str()),
        )
        .expect("material fallback after disable")
        .expect("group fallback");
    assert_eq!(fallback.id, plan_group.id);
    assert_eq!(fallback.content, "group plan skill");

    fixture
        .remove(&plan_group.id, Some("project"))
        .expect("exclude group material skill");
    let fallback = settings
        .resolve_material_review_skill(MaterialReviewSkillType::PlanReviewSkill, "project", None)
        .expect("material global fallback")
        .expect("global fallback");
    assert_eq!(fallback.id, plan_global.id);
    assert_eq!(fallback.content, "global plan skill");
}

#[test]
fn overrides_and_detach_copy_overrides_and_exclude_parent_only_for_project() {
    let fixture = Fixture::new();

    // The fixture must match the post-025 schema: `library_overrides.file_path`
    // is NOT NULL without a DEFAULT and `content` exists.
    fixture
        .db
        .with_connection(|conn| {
            let mut statement = conn.prepare("PRAGMA table_info(library_overrides)")?;
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, String>("name")?,
                    row.get::<_, i64>("notnull")?,
                    row.get::<_, Option<String>>("dflt_value")?,
                ))
            })?;
            let mut columns = HashMap::new();
            for row in rows {
                let (name, notnull, default) = row?;
                columns.insert(name, (notnull, default));
            }
            let file_path = columns
                .get("file_path")
                .expect("library_overrides.file_path column");
            assert_eq!(file_path.0, 1, "file_path must be NOT NULL");
            assert_eq!(file_path.1, None, "file_path must not have a DEFAULT");
            assert!(columns.contains_key("content"), "content column exists");
            Ok(())
        })
        .expect("inspect library_overrides schema");

    let parent = fixture
        .save_ok(item_input(
            LibraryItemType::Skill,
            "shared-skill",
            "Shared skill",
            LibraryScope::Project,
            &["group"],
            "group content",
        ))
        .item;
    assert!(parent.overrides.is_empty());

    fixture
        .set_override(&parent.id, "agent-a", Some("A override"))
        .expect("create override");
    let updated = fixture
        .set_override(&parent.id, "agent-a", Some("A updated"))
        .expect("update override");
    assert_eq!(
        updated.overrides.get("agent-a").map(String::as_str),
        Some("A updated")
    );
    let empty_override = fixture
        .set_override(&parent.id, "agent-b", Some(""))
        .expect("store empty override");
    assert_eq!(
        empty_override.overrides.get("agent-b").map(String::as_str),
        Some(""),
        "an empty override is stored, not treated as missing"
    );
    fixture
        .set_override(&parent.id, "agent-c", Some("temporary"))
        .expect("store temporary override");
    let removed = fixture
        .set_override(&parent.id, "agent-c", None)
        .expect("remove override");
    assert!(!removed.overrides.contains_key("agent-c"));
    assert_eq!(
        removed.overrides.keys().cloned().collect::<Vec<_>>(),
        vec!["agent-a".to_string(), "agent-b".to_string()]
    );

    assert!(matches!(
        fixture.set_override("missing", "agent-a", Some("x")),
        Err(SettingsError::NotFound { .. })
    ));
    assert!(matches!(
        fixture.set_override(&parent.id, "bad agent", Some("x")),
        Err(SettingsError::Validation { .. })
    ));

    fixture
        .db
        .with_connection(|conn| {
            let mut statement = conn.prepare(
                "SELECT file_path FROM library_overrides WHERE item_id = ?1 ORDER BY agent_type",
            )?;
            let rows = statement.query_map(params![parent.id], |row| row.get::<_, String>(0))?;
            let mut paths = Vec::new();
            for row in rows {
                paths.push(row?);
            }
            assert_eq!(
                paths,
                vec!["".to_string(), "".to_string()],
                "all library_overrides inserts supply an explicit file_path"
            );
            Ok(())
        })
        .expect("inspect override file paths");

    let detached = fixture.save_ok(SaveLibraryItemInput {
        id: Some(parent.id.clone()),
        project_id: Some("project".to_string()),
        content: Some("detached content".to_string()),
        ..SaveLibraryItemInput::default()
    });
    assert_eq!(detached.detached_project_id.as_deref(), Some("project"));
    let previous = detached.previous.as_ref().expect("previous parent");
    assert_eq!(previous.id, parent.id);
    let copy = detached.item;
    assert_ne!(copy.id, parent.id);
    assert_eq!(copy.detached_from.as_deref(), Some(parent.id.as_str()));
    assert_eq!(copy.scope, LibraryScope::Project);
    assert_eq!(copy.targets, vec!["project".to_string()]);
    assert!(copy.own_only.is_empty());
    assert!(copy.excluded.is_empty());
    assert_eq!(copy.content, "detached content");
    assert_eq!(
        copy.overrides.get("agent-a").map(String::as_str),
        Some("A updated")
    );
    assert_eq!(
        copy.overrides.get("agent-b").map(String::as_str),
        Some(""),
        "detach preserves empty overrides"
    );
    assert_eq!(copy.overrides.len(), 2);
    assert!(!copy.overrides.contains_key("agent-c"));

    let stored_parent = fixture.get(&parent.id).expect("parent still exists");
    assert_eq!(stored_parent.targets, vec!["group".to_string()]);
    assert_eq!(
        stored_parent.excluded,
        vec!["project".to_string()],
        "parent is excluded only on the detaching project"
    );
    assert_eq!(stored_parent.content, "group content");
    assert_eq!(
        stored_parent.overrides.get("agent-a").map(String::as_str),
        Some("A updated")
    );
    assert_eq!(
        stored_parent.overrides.get("agent-b").map(String::as_str),
        Some("")
    );

    let project_items = fixture
        .settings
        .library_items_for("project", Some(LibraryItemType::Skill))
        .expect("project items");
    assert!(project_items
        .iter()
        .any(|item| item.item.id == copy.id && item.origin == LibraryOrigin::Direct));
    assert!(!project_items.iter().any(|item| item.item.id == parent.id));

    let sibling_items = fixture
        .settings
        .library_items_for("sibling", Some(LibraryItemType::Skill))
        .expect("sibling items");
    assert!(sibling_items
        .iter()
        .any(|item| item.item.id == parent.id && item.origin == LibraryOrigin::Group));
    assert!(!sibling_items.iter().any(|item| item.item.id == copy.id));

    fixture
        .db
        .with_connection(|conn| {
            let (content, file_path): (String, String) = conn.query_row(
                "SELECT content, file_path FROM library_overrides \
                 WHERE item_id = ?1 AND agent_type = ?2",
                params![copy.id, "agent-b"],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert_eq!(content, "");
            assert_eq!(file_path, "");
            Ok(())
        })
        .expect("detached override row");
}

#[test]
fn transactional_reads_and_writes_see_uncommitted_changes_and_rollback_cleans_up() {
    let fixture = Fixture::new();
    let settings = &fixture.settings;
    let default_review = default_instruction_text_by_type("mr-review-instruction")
        .expect("builtin mr review instruction")
        .to_string();

    let persisted_id = std::cell::RefCell::new(String::new());
    fixture
        .db
        .in_transaction(|tx| -> Result<(), DbError> {
            let created = unchecked::save_library_item_in_tx(
                settings,
                tx,
                item_input(
                    LibraryItemType::MrReviewInstruction,
                    "mr_review_instruction",
                    "Review",
                    LibraryScope::Global,
                    &[],
                    "tx global text",
                ),
            )
            .expect("save in outer transaction");
            let id = created.item.id.clone();
            assert_eq!(created.item.content, "tx global text");

            let got = unchecked::get_library_item_in_tx(settings, tx, &id)
                .expect("get in tx")
                .expect("created item is visible in tx");
            assert_eq!(got.content, "tx global text");

            let listed = unchecked::list_library_items_with_content_in_tx(
                settings,
                tx,
                LibraryItemFilter {
                    item_type: Some(LibraryItemType::MrReviewInstruction),
                    ..LibraryItemFilter::default()
                },
            )
            .expect("list in tx");
            assert!(listed
                .iter()
                .any(|item| item.id == id && item.content == "tx global text"));

            let resolved = unchecked::resolve_instruction_text_in_tx(
                settings,
                tx,
                LibraryItemType::MrReviewInstruction,
                Some("project"),
            )
            .expect("resolve in tx");
            assert_eq!(resolved.content, "tx global text");
            assert_eq!(resolved.level, InstructionLevel::Global);
            assert_eq!(resolved.item_id.as_deref(), Some(id.as_str()));

            let for_scope = unchecked::instruction_text_for_in_tx(
                settings,
                tx,
                LibraryItemType::MrReviewInstruction,
                Some("project"),
                LibraryScope::Project,
            )
            .expect("instruction text for scope in tx");
            assert_eq!(for_scope.content, "tx global text");

            let for_project = unchecked::library_items_for_in_tx(
                settings,
                tx,
                "project",
                Some(LibraryItemType::MrReviewInstruction),
            )
            .expect("items for project in tx");
            let entry = for_project
                .iter()
                .find(|item| item.item.id == id)
                .expect("uncommitted item visible for project");
            assert_eq!(entry.origin, LibraryOrigin::Global);
            assert_eq!(entry.item.content, "tx global text");

            let with_override = unchecked::set_library_override_in_tx(
                settings,
                tx,
                &id,
                "agent-x",
                Some("override in tx"),
            )
            .expect("override in tx");
            assert_eq!(
                with_override.overrides.get("agent-x").map(String::as_str),
                Some("override in tx")
            );
            assert_eq!(
                unchecked::get_library_item_in_tx(settings, tx, &id)
                    .expect("get override in tx")
                    .expect("item exists")
                    .overrides
                    .get("agent-x")
                    .map(String::as_str),
                Some("override in tx")
            );

            let updated = unchecked::save_library_item_in_tx(
                settings,
                tx,
                SaveLibraryItemInput {
                    id: Some(id.clone()),
                    content: Some("updated in tx".to_string()),
                    ..SaveLibraryItemInput::default()
                },
            )
            .expect("update in tx");
            assert_eq!(updated.item.content, "updated in tx");
            assert_eq!(
                unchecked::resolve_instruction_text_in_tx(
                    settings,
                    tx,
                    LibraryItemType::MrReviewInstruction,
                    Some("project")
                )
                .expect("resolve updated")
                .content,
                "updated in tx"
            );

            let removed = unchecked::remove_or_exclude_library_item_in_tx(settings, tx, &id, None)
                .expect("remove in tx");
            assert!(removed.removed);
            assert_eq!(removed.item.id, id);
            assert!(unchecked::get_library_item_in_tx(settings, tx, &id)
                .expect("get removed")
                .is_none());
            assert_eq!(
                unchecked::resolve_instruction_text_in_tx(
                    settings,
                    tx,
                    LibraryItemType::MrReviewInstruction,
                    Some("project")
                )
                .expect("resolve after removal")
                .content,
                default_review
            );

            let persisted = unchecked::save_library_item_in_tx(
                settings,
                tx,
                item_input(
                    LibraryItemType::MrReviewInstruction,
                    "mr_review_instruction",
                    "Review",
                    LibraryScope::Global,
                    &[],
                    "persisted text",
                ),
            )
            .expect("save persisted item");
            persisted_id.replace(persisted.item.id.clone());
            Ok(())
        })
        .expect("outer transaction commits");

    let persisted_id = persisted_id.into_inner();
    assert_eq!(
        settings
            .get_library_item(&persisted_id)
            .expect("get persisted")
            .expect("persisted item exists")
            .content,
        "persisted text"
    );
    assert_eq!(
        settings
            .resolve_instruction_text(LibraryItemType::MrReviewInstruction, Some("project"))
            .expect("resolve persisted")
            .content,
        "persisted text"
    );

    // Existing override that must survive the rolled back transaction.
    in_tx(&fixture.db, |tx| {
        unchecked::set_library_override_in_tx(settings, tx, &persisted_id, "agent-old", Some("old"))
            .map(|_| ())
    })
    .expect("seed old override");

    let rolled_back_id = std::cell::RefCell::new(String::new());
    let rollback_result = fixture.db.in_transaction(|tx| -> Result<(), DbError> {
        let created = unchecked::save_library_item_in_tx(
            settings,
            tx,
            item_input(
                LibraryItemType::Skill,
                "rolled-back",
                "Rolled back",
                LibraryScope::Global,
                &[],
                "rolled back",
            ),
        )
        .expect("save in rolled back tx");
        rolled_back_id.replace(created.item.id.clone());

        let updated = unchecked::save_library_item_in_tx(
            settings,
            tx,
            SaveLibraryItemInput {
                id: Some(persisted_id.clone()),
                content: Some("must roll back".to_string()),
                ..SaveLibraryItemInput::default()
            },
        )
        .expect("update in rolled back tx");
        assert_eq!(updated.item.content, "must roll back");

        unchecked::set_library_override_in_tx(
            settings,
            tx,
            &persisted_id,
            "agent-rollback",
            Some("temp"),
        )
        .expect("override in rolled back tx");

        let removed =
            unchecked::remove_or_exclude_library_item_in_tx(settings, tx, &persisted_id, None)
                .expect("remove in rolled back tx");
        assert!(removed.removed);
        assert!(
            unchecked::get_library_item_in_tx(settings, tx, &persisted_id)
                .expect("get removed in rollback")
                .is_none()
        );

        Err(DbError::Query {
            message: "intentional rollback".to_string(),
        })
    });
    assert!(matches!(rollback_result, Err(DbError::Query { .. })));

    let rolled_back_id = rolled_back_id.into_inner();
    assert!(settings
        .get_library_item(&rolled_back_id)
        .expect("rolled back item lookup")
        .is_none());
    let stored = settings
        .get_library_item(&persisted_id)
        .expect("persisted lookup after rollback")
        .expect("persisted item survives rollback");
    assert_eq!(stored.content, "persisted text");
    assert_eq!(
        stored.overrides.get("agent-old").map(String::as_str),
        Some("old")
    );
    assert!(!stored.overrides.contains_key("agent-rollback"));
    assert_eq!(
        settings
            .resolve_instruction_text(LibraryItemType::MrReviewInstruction, Some("project"))
            .expect("resolve after rollback")
            .content,
        "persisted text"
    );
    let skills = settings
        .list_library_items(LibraryItemFilter {
            item_type: Some(LibraryItemType::Skill),
            ..LibraryItemFilter::default()
        })
        .expect("list skills after rollback");
    assert!(!skills.iter().any(|item| item.id == rolled_back_id));
}
