//! SQLite integration tests of the agent catalog and preset seeding.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use plangent_git::Git;
use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::secrets::InMemoryVault;
use plangent_projects::models::ProjectsResult;
use plangent_projects::repositories::sqlite::{
    init_sqlite_schema as init_projects_schema, SqliteProjectsRepository,
};
use plangent_projects::repositories::ActiveTasksCounter;
use plangent_projects::Projects;
use plangent_settings::models::{
    AgentInput, AgentPatch, LayoutProfile, LayoutSlot, MainLayout, SettingsError,
};
use plangent_settings::repositories::sqlite::{init_sqlite_schema, SqliteSettingsRepository};
use plangent_settings::repositories::AgentsRepository;
use plangent_settings::Settings;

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

fn database() -> SqliteDatabase {
    let db = SqliteDatabase::open_in_memory().expect("open database");
    init_sqlite_schema(&db).expect("schema");
    db
}

fn repository(db: SqliteDatabase) -> SqliteSettingsRepository {
    SqliteSettingsRepository::new(db)
}

fn facade(db: SqliteDatabase) -> Settings {
    let projects = projects(&db);
    Settings::with_sqlite(db, Arc::new(InMemoryVault::new()), projects)
}

fn input(name: &str) -> AgentInput {
    AgentInput {
        name: name.to_string(),
        acp_command: "npx".to_string(),
        acp_args: vec![
            "--yes".to_string(),
            "@agentclientprotocol/codex-acp@2.7.0".to_string(),
        ],
        env: BTreeMap::from([("TOKEN".to_string(), "secret".to_string())]),
        use_proxy: true,
        command: "codex".to_string(),
        update_command: "npm install -g @openai/codex@latest".to_string(),
        layout_profile: Some(LayoutProfile {
            skills: Some(LayoutSlot {
                dir: ".codex/skills".to_string(),
                global: "~/.codex/skills".to_string(),
                file: "plangent-<slug>/SKILL.md".to_string(),
                as_skill: false,
                as_merged: true,
            }),
            commands: None,
            main: Some(MainLayout {
                file: "AGENTS.md".to_string(),
                global: "~/.codex/AGENTS.md".to_string(),
            }),
        }),
        model: "gpt-5".to_string(),
        reasoning_effort: "high".to_string(),
        active: None,
    }
}

#[test]
fn schema_fixture_creates_the_agents_table_and_is_idempotent() {
    let db = SqliteDatabase::open_in_memory().expect("open database");
    init_sqlite_schema(&db).expect("schema");
    init_sqlite_schema(&db).expect("schema again");

    let columns: Vec<String> = db
        .with_connection(|conn| {
            let mut statement = conn.prepare("PRAGMA table_info(agents)")?;
            let rows = statement.query_map([], |row| row.get::<_, String>("name"))?;
            let mut names = Vec::new();
            for row in rows {
                names.push(row?);
            }
            Ok(names)
        })
        .expect("agents table");
    for expected in [
        "id",
        "name",
        "command",
        "update_command",
        "env",
        "layout_profile",
        "model",
        "reasoning_effort",
        "active",
        "created_at",
        "acp_command",
        "acp_args",
        "use_proxy",
        "deleted_at",
    ] {
        assert!(
            columns.iter().any(|column| column == expected),
            "missing column {expected}: {columns:?}"
        );
    }
}

#[test]
fn sqlite_agents_crud_lists_and_atomic_soft_delete() {
    let db = database();
    let repo = repository(db.clone());
    assert!(repo.list(false).expect("empty list").is_empty());

    let created = repo.create(&input("Codex")).expect("create");
    assert!(!created.id.is_empty());
    assert_eq!(created.name, "Codex");
    assert_eq!(created.acp_command, "npx");
    assert_eq!(
        created.acp_args,
        vec!["--yes", "@agentclientprotocol/codex-acp@2.7.0"]
    );
    assert_eq!(created.env["TOKEN"], "secret");
    assert!(created.use_proxy);
    assert_eq!(created.command, "codex");
    assert_eq!(
        created.update_command,
        "npm install -g @openai/codex@latest"
    );
    assert_eq!(
        created
            .layout_profile
            .as_ref()
            .unwrap()
            .main
            .as_ref()
            .unwrap()
            .file,
        "AGENTS.md"
    );
    assert!(
        created
            .layout_profile
            .as_ref()
            .unwrap()
            .skills
            .as_ref()
            .unwrap()
            .as_merged
    );
    assert_eq!(created.model, "gpt-5");
    assert_eq!(created.reasoning_effort, "high");
    assert!(created.active);
    assert!(!created.created_at.is_empty());

    assert_eq!(repo.get(&created.id).expect("get"), Some(created.clone()));
    assert_eq!(repo.list(false).expect("list"), vec![created.clone()]);
    assert_eq!(repo.list(true).expect("active"), vec![created.clone()]);
    assert_eq!(
        repo.list_all_including_deleted().expect("all"),
        vec![created.clone()]
    );
    assert_eq!(repo.get("missing").expect("missing"), None);

    let error = repo.create(&input("Codex")).expect_err("duplicate");
    assert!(matches!(error, SettingsError::Validation { .. }));
    assert_eq!(error.to_string(), "Агент с таким названием уже есть");

    let other = repo.create(&input("Other")).expect("other");
    let duplicate_patch = AgentPatch {
        name: Some("Codex".to_string()),
        ..AgentPatch::default()
    };
    let error = repo
        .update(&other.id, &duplicate_patch)
        .expect_err("duplicate update");
    assert!(matches!(error, SettingsError::Validation { .. }));

    let patch = AgentPatch {
        name: Some("Renamed".to_string()),
        acp_command: Some("opencode".to_string()),
        acp_args: Some(vec!["acp".to_string()]),
        env: Some(BTreeMap::from([("NEW".to_string(), "1".to_string())])),
        use_proxy: Some(false),
        command: Some("opencode".to_string()),
        update_command: Some("npm install -g @opencode/cli@latest".to_string()),
        layout_profile: Some(Some(LayoutProfile {
            skills: None,
            commands: None,
            main: Some(MainLayout {
                file: "INSTRUCTIONS.md".to_string(),
                global: "~/.opencode/INSTRUCTIONS.md".to_string(),
            }),
        })),
        model: Some("next-model".to_string()),
        reasoning_effort: Some("low".to_string()),
        active: Some(false),
    };
    let updated = repo
        .update(&created.id, &patch)
        .expect("update")
        .expect("existing");
    assert_eq!(updated.name, "Renamed");
    assert_eq!(updated.acp_command, "opencode");
    assert_eq!(updated.acp_args, vec!["acp"]);
    assert_eq!(updated.env["NEW"], "1");
    assert!(!updated.use_proxy);
    assert_eq!(updated.command, "opencode");
    assert_eq!(
        updated.layout_profile,
        patch.layout_profile.clone().unwrap()
    );
    assert_eq!(updated.model, "next-model");
    assert_eq!(updated.reasoning_effort, "low");
    assert!(!updated.active);
    assert_eq!(updated.created_at, created.created_at);

    let listed = repo.list(false).expect("list inactive");
    assert_eq!(listed.len(), 2);
    assert!(listed
        .iter()
        .any(|agent| agent.id == created.id && !agent.active));
    assert_eq!(repo.list(true).expect("active only"), vec![other.clone()]);
    assert_eq!(repo.get(&created.id).expect("get"), Some(updated));

    let cleared = repo
        .update(
            &created.id,
            &AgentPatch {
                layout_profile: Some(None),
                ..AgentPatch::default()
            },
        )
        .expect("clear layout")
        .expect("existing");
    assert_eq!(cleared.layout_profile, None);

    let soft_deleted = repo
        .soft_delete(&created.id)
        .expect("soft delete")
        .expect("existing");
    assert_eq!(
        soft_deleted.name,
        format!("Renamed [deleted:{}]", created.id)
    );
    assert!(!soft_deleted.active);
    assert_eq!(repo.get(&created.id).expect("get deleted"), None);
    assert!(repo
        .list(false)
        .expect("list")
        .iter()
        .all(|agent| agent.id != created.id));
    assert!(repo
        .list(true)
        .expect("active")
        .iter()
        .all(|agent| agent.id != created.id));
    let all = repo.list_all_including_deleted().expect("all");
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|agent| {
        agent.id == created.id
            && agent.name == format!("Renamed [deleted:{}]", created.id)
            && !agent.active
    }));
    assert_eq!(
        repo.update(
            &created.id,
            &AgentPatch {
                name: Some("Impossible".to_string()),
                ..AgentPatch::default()
            }
        )
        .expect("update deleted"),
        None
    );
    assert_eq!(repo.soft_delete(&created.id).expect("again"), None);
    assert_eq!(repo.soft_delete("missing").expect("missing"), None);

    let row: (String, i64, Option<String>) = db
        .with_connection(|conn| {
            Ok(conn.query_row(
                "SELECT name, active, deleted_at FROM agents WHERE id = ?1",
                [&created.id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?)
        })
        .expect("stored row");
    assert_eq!(row.0, format!("Renamed [deleted:{}]", created.id));
    assert_eq!(row.1, 0);
    assert!(row.2.is_some());

    let replacement = repo.create(&input("Renamed")).expect("replacement");
    assert_ne!(replacement.id, created.id);
    assert_eq!(replacement.name, "Renamed");
    assert_eq!(
        repo.list(false).expect("list").len(),
        2,
        "other and replacement remain visible"
    );
}

#[tokio::test]
async fn sqlite_seed_presets_is_idempotent_and_preserves_existing_and_deleted() {
    let db = database();
    let settings = facade(db.clone());
    let presets = Settings::agent_presets();
    assert_eq!(presets.len(), 10);

    settings.initialize_agent_presets().expect("seed");
    let seeded = settings.list_agents(false).expect("list");
    assert_eq!(
        seeded
            .iter()
            .map(|agent| agent.id.as_str())
            .collect::<Vec<_>>(),
        vec!["agent-claude", "agent-codex"]
    );
    let claude = seeded
        .iter()
        .find(|agent| agent.id == "agent-claude")
        .unwrap();
    let claude_preset = Settings::preset_for_agent_id("agent-claude").unwrap();
    assert_eq!(claude.name, "Claude Code");
    assert_eq!(claude.acp_command, "");
    assert!(claude.acp_args.is_empty());
    assert!(claude.env.is_empty());
    assert_eq!(claude.command, "claude");
    assert_eq!(
        claude.update_command,
        "npm update -g @anthropic-ai/claude-code"
    );
    assert_eq!(claude.layout_profile, claude_preset.layout_profile);
    assert!(claude.active);
    assert!(!claude.use_proxy);
    assert!(!claude.created_at.is_empty());
    let codex = seeded
        .iter()
        .find(|agent| agent.id == "agent-codex")
        .unwrap();
    assert_eq!(codex.name, "Codex CLI");
    assert_eq!(codex.acp_command, "");
    assert_eq!(codex.command, "codex");
    assert_eq!(
        codex.layout_profile,
        Settings::preset_for_agent_id("agent-codex")
            .unwrap()
            .layout_profile
    );

    settings.initialize_agent_presets().expect("seed again");
    assert_eq!(settings.list_agents(false).expect("list").len(), 2);

    let updated = plangent_settings::unchecked::update_agent(
        &settings,
        "agent-claude",
        &AgentPatch {
            name: Some("My Claude".to_string()),
            command: Some("custom-claude".to_string()),
            layout_profile: Some(None),
            ..AgentPatch::default()
        },
    )
    .expect("update")
    .expect("existing")
    .agent;
    assert_eq!(updated.name, "My Claude");
    assert_eq!(updated.command, "custom-claude");
    assert_eq!(updated.layout_profile, None);

    settings
        .initialize_agent_presets()
        .expect("seed after update");
    let claude = settings
        .get_agent("agent-claude")
        .expect("get")
        .expect("existing");
    assert_eq!(claude.name, "My Claude");
    assert_eq!(claude.command, "custom-claude");
    assert_eq!(claude.layout_profile, None);

    plangent_settings::unchecked::soft_delete_agent(&settings, "agent-codex")
        .expect("soft delete codex")
        .expect("existing");
    plangent_settings::unchecked::finish_agent_deletion(&settings, "agent-codex")
        .expect("finish deletion");
    settings
        .initialize_agent_presets()
        .expect("seed after delete");
    let active = settings.list_agents(false).expect("list");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, "agent-claude");
    let all = settings.list_all_agents().expect("all");
    assert_eq!(all.len(), 2);
    let deleted = all.iter().find(|agent| agent.id == "agent-codex").unwrap();
    assert_eq!(deleted.name, "Codex CLI [deleted:agent-codex]");
    assert!(!deleted.active);

    let row_count: i64 = db
        .with_connection(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM agents WHERE id = 'agent-codex'",
                [],
                |row| row.get(0),
            )?)
        })
        .expect("count");
    assert_eq!(row_count, 1, "soft-deleted built-in is not reseeded");

    // The repository method itself is also idempotent and ignores
    // non-built-in presets.
    let repo = repository(db);
    repo.seed_presets(&Settings::agent_presets())
        .expect("direct seed");
    assert_eq!(repo.list_all_including_deleted().expect("all").len(), 2);
}
