//! SQLite integration tests of feedback settings and the settings
//! transactional primitives.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use plangent_git::Git;
use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::db::{DbError, DbResult};
use plangent_platform::secrets::InMemoryVault;
use plangent_projects::models::ProjectsResult;
use plangent_projects::repositories::sqlite::{
    init_sqlite_schema as init_projects_schema, SqliteProjectsRepository,
};
use plangent_projects::repositories::ActiveTasksCounter;
use plangent_projects::Projects;
use plangent_settings::models::{
    AgentPatch, FeedbackAgentSelection, FeedbackSettingKey, FeedbackSettingSource,
    FeedbackSettings, FeedbackSettingsPatch, FeedbackSettingsScope, PartialGitSettings,
    SaveFeedbackSettingsInput, SettingsError, SettingsResult,
};
use plangent_settings::repositories::sqlite::init_sqlite_schema;
use plangent_settings::unchecked;
use plangent_settings::Settings;
use rusqlite::params;
use serde_json::json;

struct NoActiveTasks;

impl ActiveTasksCounter for NoActiveTasks {
    fn count_active_by_project(&self) -> ProjectsResult<HashMap<String, u64>> {
        Ok(HashMap::new())
    }
}

fn projects(db: &SqliteDatabase) -> Arc<Projects> {
    init_projects_schema(db).expect("projects schema");
    let integrations = Arc::new(
        Integrations::with_sqlite(db.clone(), Arc::new(InMemoryVault::new()))
            .expect("integrations facade"),
    );
    Arc::new(Projects::new(
        Arc::new(SqliteProjectsRepository::new(db.clone())),
        integrations,
        Git::default(),
        Arc::new(NoActiveTasks),
        PathBuf::from("test-data-dir"),
    ))
}

struct Facade {
    db: SqliteDatabase,
    settings: Settings,
}

impl Facade {
    fn new() -> Self {
        let db = SqliteDatabase::open_in_memory().expect("open database");
        init_sqlite_schema(&db).expect("settings schema");
        let projects = projects(&db);
        let settings = Settings::with_sqlite(db.clone(), Arc::new(InMemoryVault::new()), projects);
        Self { db, settings }
    }

    fn insert_project(&self, id: &str, kind: &str, group_id: Option<&str>) {
        let key = if kind == "group" { None } else { Some(id) };
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO projects (id, name, kind, key, repo_path, group_id, git_settings) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, '{}')",
                    params![id, id, kind, key, format!("/test/{id}"), group_id],
                )?;
                Ok(())
            })
            .expect("insert project");
    }

    fn insert_agent(&self, id: &str, name: &str) {
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO agents (id, name, command) VALUES (?1, ?2, '')",
                    params![id, name],
                )?;
                Ok(())
            })
            .expect("insert agent");
    }
}

fn db_query<T>(result: SettingsResult<T>) -> DbResult<T> {
    result.map_err(|error| DbError::Query {
        message: error.to_string(),
    })
}

fn selection(agent_id: &str, model: Option<&str>, effort: Option<&str>) -> FeedbackAgentSelection {
    FeedbackAgentSelection {
        agent_id: agent_id.to_string(),
        model: model.map(str::to_string),
        effort: effort.map(str::to_string),
    }
}

#[test]
fn feedback_settings_inherit_validate_and_reset() {
    let facade = Facade::new();
    facade.insert_project("g1", "group", None);
    facade.insert_project("p1", "project", Some("g1"));
    facade.insert_agent("global-agent", "Global Agent");
    facade.insert_agent("group-agent", "Group Agent");
    facade.insert_agent("project-agent", "Project Agent");

    let defaults = facade
        .settings
        .get_feedback_settings(FeedbackSettingsScope::Global, None)
        .expect("defaults");
    assert_eq!(defaults.values, FeedbackSettings::default());
    assert!(defaults.own.is_empty());
    for key in [
        "capture_enabled",
        "extractor_agent",
        "analyzer_agent",
        "min_sample_tasks",
        "raw_buffer_days",
    ] {
        assert_eq!(defaults.sources[key], FeedbackSettingSource::Default);
    }
    let serialized = serde_json::to_value(&defaults).expect("serialize defaults");
    assert_eq!(serialized["own"], json!({}));
    assert_eq!(serialized["values"]["min_sample_tasks"], json!(5));

    let global = facade
        .settings
        .save_feedback_settings(
            FeedbackSettingsScope::Global,
            None,
            SaveFeedbackSettingsInput {
                settings: Some(FeedbackSettingsPatch {
                    capture_enabled: Some(false),
                    min_sample_tasks: Some(3),
                    extractor_agent: Some(Some(selection("global-agent", None, Some("high")))),
                    ..FeedbackSettingsPatch::default()
                }),
                reset: Vec::new(),
            },
        )
        .expect("save global");
    assert_eq!(global.values.min_sample_tasks, 3);
    assert_eq!(
        global.sources["min_sample_tasks"],
        FeedbackSettingSource::Own
    );
    assert_eq!(
        global.values.extractor_agent,
        Some(selection("global-agent", None, Some("high")))
    );

    let group = facade
        .settings
        .save_feedback_settings(
            FeedbackSettingsScope::Group,
            Some("g1"),
            SaveFeedbackSettingsInput {
                settings: Some(FeedbackSettingsPatch {
                    min_sample_tasks: Some(4),
                    raw_buffer_days: Some(2),
                    extractor_agent: Some(Some(selection(
                        "group-agent",
                        Some("group-model"),
                        None,
                    ))),
                    ..FeedbackSettingsPatch::default()
                }),
                reset: Vec::new(),
            },
        )
        .expect("save group");
    assert_eq!(group.values.raw_buffer_days, 2);
    assert_eq!(group.sources["raw_buffer_days"], FeedbackSettingSource::Own);
    assert!(!group.values.capture_enabled);
    assert_eq!(
        group.sources["capture_enabled"],
        FeedbackSettingSource::Global
    );

    let project = facade
        .settings
        .save_feedback_settings(
            FeedbackSettingsScope::Project,
            Some("p1"),
            SaveFeedbackSettingsInput {
                settings: Some(FeedbackSettingsPatch {
                    min_sample_tasks: Some(9),
                    extractor_agent: Some(Some(selection("project-agent", None, None))),
                    ..FeedbackSettingsPatch::default()
                }),
                reset: Vec::new(),
            },
        )
        .expect("save project");
    assert_eq!(project.values.min_sample_tasks, 9);
    assert_eq!(
        project.sources["min_sample_tasks"],
        FeedbackSettingSource::Own
    );
    assert_eq!(
        project.sources["raw_buffer_days"],
        FeedbackSettingSource::Group
    );
    assert!(!project.values.capture_enabled);
    assert_eq!(
        project.sources["capture_enabled"],
        FeedbackSettingSource::Global
    );

    let after_agent_reset = facade
        .settings
        .save_feedback_settings(
            FeedbackSettingsScope::Group,
            Some("g1"),
            SaveFeedbackSettingsInput {
                settings: None,
                reset: vec![FeedbackSettingKey::ExtractorAgent],
            },
        )
        .expect("reset group extractor");
    assert_eq!(
        after_agent_reset.values.extractor_agent,
        Some(selection("global-agent", None, Some("high")))
    );
    assert_eq!(
        after_agent_reset.sources["extractor_agent"],
        FeedbackSettingSource::Global
    );
    assert_eq!(after_agent_reset.values.raw_buffer_days, 2);
    assert_eq!(after_agent_reset.own.raw_buffer_days, Some(2));

    let after_all_reset = facade
        .settings
        .save_feedback_settings(
            FeedbackSettingsScope::Group,
            Some("g1"),
            SaveFeedbackSettingsInput {
                settings: None,
                reset: vec![
                    FeedbackSettingKey::RawBufferDays,
                    FeedbackSettingKey::MinSampleTasks,
                ],
            },
        )
        .expect("reset all group keys");
    assert!(after_all_reset.own.is_empty());
    assert_eq!(after_all_reset.values.raw_buffer_days, 7);
    assert_eq!(
        after_all_reset.sources["raw_buffer_days"],
        FeedbackSettingSource::Default
    );
    let stored_group_rows: i64 = facade
        .db
        .with_connection(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM app_settings WHERE key = 'feedback_settings:g1'",
                [],
                |row| row.get(0),
            )?)
        })
        .expect("count group rows");
    assert_eq!(stored_group_rows, 0);

    let explicit_null = facade
        .settings
        .save_feedback_settings(
            FeedbackSettingsScope::Group,
            Some("g1"),
            SaveFeedbackSettingsInput {
                settings: Some(FeedbackSettingsPatch {
                    extractor_agent: Some(None),
                    analyzer_agent: Some(None),
                    ..FeedbackSettingsPatch::default()
                }),
                reset: Vec::new(),
            },
        )
        .expect("save explicit null");
    assert_eq!(explicit_null.values.extractor_agent, None);
    assert_eq!(
        explicit_null.sources["extractor_agent"],
        FeedbackSettingSource::Own
    );
    assert_eq!(explicit_null.own.extractor_agent, Some(None));
    assert_eq!(
        facade
            .settings
            .get_feedback_settings(FeedbackSettingsScope::Global, None)
            .expect("global untouched")
            .values
            .extractor_agent,
        Some(selection("global-agent", None, Some("high")))
    );

    let raw_zero = facade
        .settings
        .save_feedback_settings(
            FeedbackSettingsScope::Global,
            None,
            SaveFeedbackSettingsInput {
                settings: Some(FeedbackSettingsPatch {
                    raw_buffer_days: Some(0),
                    ..FeedbackSettingsPatch::default()
                }),
                reset: Vec::new(),
            },
        )
        .expect("zero retention is allowed");
    assert_eq!(raw_zero.values.raw_buffer_days, 0);

    for (label, input, expected_status) in [
        (
            "min tasks",
            SaveFeedbackSettingsInput {
                settings: Some(FeedbackSettingsPatch {
                    min_sample_tasks: Some(0),
                    ..FeedbackSettingsPatch::default()
                }),
                reset: Vec::new(),
            },
            400,
        ),
        (
            "raw days",
            SaveFeedbackSettingsInput {
                settings: Some(FeedbackSettingsPatch {
                    raw_buffer_days: Some(-1),
                    ..FeedbackSettingsPatch::default()
                }),
                reset: Vec::new(),
            },
            400,
        ),
        (
            "missing agent",
            SaveFeedbackSettingsInput {
                settings: Some(FeedbackSettingsPatch {
                    extractor_agent: Some(Some(selection("missing", None, None))),
                    ..FeedbackSettingsPatch::default()
                }),
                reset: Vec::new(),
            },
            400,
        ),
    ] {
        let error = facade
            .settings
            .save_feedback_settings(FeedbackSettingsScope::Global, None, input)
            .expect_err(label);
        assert_eq!(error.status(), expected_status, "{label}");
        assert!(matches!(error, SettingsError::Validation { .. }), "{label}");
    }

    let missing_scope = facade
        .settings
        .get_feedback_settings(FeedbackSettingsScope::Group, Some(" "))
        .expect_err("blank group id");
    assert_eq!(missing_scope.status(), 400);

    let missing_project = facade
        .settings
        .get_feedback_settings(FeedbackSettingsScope::Project, Some("missing"))
        .expect_err("missing project read");
    assert_eq!(missing_project.status(), 404);
    let missing_project_save = facade
        .settings
        .save_feedback_settings(
            FeedbackSettingsScope::Project,
            Some("missing"),
            SaveFeedbackSettingsInput::default(),
        )
        .expect_err("missing project write");
    assert_eq!(missing_project_save.status(), 404);
    let stored_missing_rows: i64 = facade
        .db
        .with_connection(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM app_settings WHERE key = 'feedback_settings:missing'",
                [],
                |row| row.get(0),
            )?)
        })
        .expect("count missing rows");
    assert_eq!(stored_missing_rows, 0);

    let parsed =
        plangent_settings::services::feedback_settings::parse_save_feedback_settings_input(
            &json!({
                "settings": { "extractor_agent": null, "min_sample_tasks": 2 },
                "reset": ["raw_buffer_days"]
            }),
        )
        .expect("parse input");
    assert_eq!(parsed.reset, vec![FeedbackSettingKey::RawBufferDays]);
    let parsed_settings = parsed.settings.expect("settings present");
    assert_eq!(parsed_settings.min_sample_tasks, Some(2));
    assert_eq!(parsed_settings.extractor_agent, Some(None));

    let bad_key =
        plangent_settings::services::feedback_settings::parse_save_feedback_settings_input(
            &json!({ "settings": { "unknown": true } }),
        )
        .expect_err("unknown setting");
    assert_eq!(bad_key.status(), 400);
    assert_eq!(bad_key.to_string(), "Unknown feedback setting: unknown");

    let bad_reset =
        plangent_settings::services::feedback_settings::parse_save_feedback_settings_input(
            &json!({ "reset": ["unknown"] }),
        )
        .expect_err("unknown reset");
    assert_eq!(bad_reset.status(), 400);
    assert_eq!(bad_reset.to_string(), "Unknown feedback setting: unknown");
}

#[test]
fn in_tx_primitives_work_inside_one_transaction_and_roll_back() {
    let facade = Facade::new();
    facade.insert_project("g1", "group", None);
    facade.insert_project("p1", "project", Some("g1"));
    facade.insert_agent("a1", "Agent One");
    facade.insert_agent("a2", "Agent Two");

    let rollback: DbResult<()> = facade.db.in_transaction(|tx| {
        assert_eq!(
            db_query(unchecked::read_setting_in_tx(
                &facade.settings,
                tx,
                "command_slots"
            ))?
            .value,
            ""
        );
        db_query(unchecked::write_setting_in_tx(
            &facade.settings,
            tx,
            "command_slots",
            "3",
        ))?;
        assert_eq!(
            db_query(unchecked::read_setting_in_tx(
                &facade.settings,
                tx,
                "command_slots"
            ))?
            .value,
            "3"
        );

        assert_eq!(
            db_query(unchecked::global_git_settings_in_tx(&facade.settings, tx))?,
            PartialGitSettings::default()
        );
        let saved_git = db_query(unchecked::save_global_git_settings_in_tx(
            &facade.settings,
            tx,
            &json!({ "auto_review": true, "base_branch": "main" }),
        ))?;
        assert_eq!(saved_git.base_branch.as_deref(), Some("main"));
        assert_eq!(
            db_query(unchecked::global_git_settings_in_tx(&facade.settings, tx))?,
            saved_git
        );

        let saved_global = db_query(unchecked::save_feedback_settings_in_tx(
            &facade.settings,
            tx,
            FeedbackSettingsScope::Global,
            None,
            SaveFeedbackSettingsInput {
                settings: Some(FeedbackSettingsPatch {
                    min_sample_tasks: Some(3),
                    extractor_agent: Some(Some(selection("a1", None, None))),
                    ..FeedbackSettingsPatch::default()
                }),
                reset: Vec::new(),
            },
        ))?;
        assert_eq!(saved_global.values.min_sample_tasks, 3);

        let saved_group = db_query(unchecked::save_feedback_settings_in_tx(
            &facade.settings,
            tx,
            FeedbackSettingsScope::Group,
            Some("g1"),
            SaveFeedbackSettingsInput {
                settings: Some(FeedbackSettingsPatch {
                    raw_buffer_days: Some(2),
                    ..FeedbackSettingsPatch::default()
                }),
                reset: Vec::new(),
            },
        ))?;
        assert_eq!(saved_group.values.raw_buffer_days, 2);
        assert_eq!(saved_group.values.min_sample_tasks, 3);
        assert_eq!(
            saved_group.sources["min_sample_tasks"],
            FeedbackSettingSource::Global
        );

        let saved_project = db_query(unchecked::save_feedback_settings_in_tx(
            &facade.settings,
            tx,
            FeedbackSettingsScope::Project,
            Some("p1"),
            SaveFeedbackSettingsInput {
                settings: Some(FeedbackSettingsPatch {
                    min_sample_tasks: Some(7),
                    ..FeedbackSettingsPatch::default()
                }),
                reset: Vec::new(),
            },
        ))?;
        assert_eq!(saved_project.values.min_sample_tasks, 7);
        assert_eq!(saved_project.values.raw_buffer_days, 2);
        assert_eq!(
            saved_project.sources["raw_buffer_days"],
            FeedbackSettingSource::Group
        );
        let read_project = db_query(unchecked::get_feedback_settings_in_tx(
            &facade.settings,
            tx,
            FeedbackSettingsScope::Project,
            Some("p1"),
        ))?;
        assert_eq!(read_project, saved_project);

        let invalid_agent = unchecked::save_feedback_settings_in_tx(
            &facade.settings,
            tx,
            FeedbackSettingsScope::Global,
            None,
            SaveFeedbackSettingsInput {
                settings: Some(FeedbackSettingsPatch {
                    analyzer_agent: Some(Some(selection("missing", None, None))),
                    ..FeedbackSettingsPatch::default()
                }),
                reset: Vec::new(),
            },
        )
        .expect_err("unknown agent in tx");
        assert_eq!(invalid_agent.status(), 400);

        let agent =
            db_query(unchecked::get_agent_in_tx(&facade.settings, tx, "a1"))?.expect("agent in tx");
        assert_eq!(agent.name, "Agent One");
        assert_eq!(
            db_query(unchecked::list_agents_in_tx(&facade.settings, tx, false))?.len(),
            2
        );
        assert_eq!(
            db_query(unchecked::list_all_agents_in_tx(&facade.settings, tx))?.len(),
            2
        );
        let updated = db_query(unchecked::update_agent_in_tx(
            &facade.settings,
            tx,
            "a1",
            &AgentPatch {
                model: Some("next-model".to_string()),
                ..AgentPatch::default()
            },
        ))?
        .expect("updated agent in tx");
        assert_eq!(updated.agent.model, "next-model");
        assert!(!updated.connection_changed);
        assert!(!updated.install_changed);

        Err(DbError::Query {
            message: "intentional rollback".to_string(),
        })
    });
    assert!(rollback.is_err());

    assert_eq!(
        facade
            .settings
            .read_setting("command_slots")
            .expect("read after rollback")
            .value,
        ""
    );
    assert_eq!(
        facade
            .settings
            .global_git_settings()
            .expect("git after rollback"),
        PartialGitSettings::default()
    );
    assert!(facade
        .settings
        .get_feedback_settings(FeedbackSettingsScope::Global, None)
        .expect("global after rollback")
        .own
        .is_empty());
    assert_eq!(
        facade
            .settings
            .get_agent("a1")
            .expect("agent after rollback")
            .expect("agent exists")
            .model,
        ""
    );

    facade
        .db
        .in_transaction(|tx| {
            db_query(unchecked::write_setting_in_tx(
                &facade.settings,
                tx,
                "improvement-notes",
                "committed note",
            ))?;
            db_query(unchecked::save_feedback_settings_in_tx(
                &facade.settings,
                tx,
                FeedbackSettingsScope::Group,
                Some("g1"),
                SaveFeedbackSettingsInput {
                    settings: Some(FeedbackSettingsPatch {
                        capture_enabled: Some(false),
                        ..FeedbackSettingsPatch::default()
                    }),
                    reset: Vec::new(),
                },
            ))?;
            db_query(unchecked::update_agent_in_tx(
                &facade.settings,
                tx,
                "a2",
                &AgentPatch {
                    reasoning_effort: Some("high".to_string()),
                    ..AgentPatch::default()
                },
            ))?;
            Ok(())
        })
        .expect("commit transaction");

    assert_eq!(
        facade
            .settings
            .read_setting("improvement-notes")
            .expect("read committed")
            .value,
        "committed note"
    );
    let committed_group = facade
        .settings
        .get_feedback_settings(FeedbackSettingsScope::Group, Some("g1"))
        .expect("group after commit");
    assert!(!committed_group.values.capture_enabled);
    assert_eq!(
        facade
            .settings
            .get_agent("a2")
            .expect("agent after commit")
            .expect("agent exists")
            .reasoning_effort,
        "high"
    );
}
