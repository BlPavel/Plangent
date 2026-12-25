//! Integration tests of `InstructionWorkflows` over real SQLite, settings,
//! projects, Git repositories and filesystem projection.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use plangent_agent_instructions::{AgentInstructions, AgentLayoutDescriptor};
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
    AgentInput, AgentRecord, LayoutProfile, LayoutSlot, LibraryItemFilter, LibraryItemType,
    LibraryItemWithContent, LibraryScope, MainLayout, SaveLibraryItemInput,
};
use plangent_settings::repositories::sqlite::init_sqlite_schema as init_settings_schema;
use plangent_settings::{unchecked, Settings};
use plangent_workflows::{
    ApplyLibraryProposalOutcome, InstructionWorkflows, LibraryProposalAction,
    LibraryProposalApplyContext, LibraryProposalBridge, WorkflowError, WorkflowResult,
    WorkspaceRootsLookup,
};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

struct NoActiveTasks;

impl ActiveTasksCounter for NoActiveTasks {
    fn count_active_by_project(&self) -> ProjectsResult<HashMap<String, u64>> {
        Ok(HashMap::new())
    }
}

fn run_git(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo(path: &Path) {
    fs::create_dir_all(path).expect("repo folder");
    run_git(path, &["init", "-b", "main"]);
}

fn project_record(
    id: &str,
    kind: ProjectKind,
    group_id: Option<&str>,
    repo_path: &Path,
    hide_from_git: bool,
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
        repo_path: repo_path.to_string_lossy().into_owned(),
        group_id: group_id.map(str::to_string),
        icon: String::new(),
        description: String::new(),
        default_agent_id: None,
        config: json!({}),
        hide_from_git,
        clone_url: String::new(),
        host_project_path: String::new(),
        git_settings: json!({}),
        source_type: SourceType::Folder,
        connection_id: None,
        docs_config: json!({}),
        docs_selection: Vec::new(),
    }
}

#[derive(Default)]
struct TestWorkspaceRoots {
    roots: Mutex<HashMap<String, Vec<PathBuf>>>,
}

impl TestWorkspaceRoots {
    fn set(&self, project_id: &str, roots: Vec<PathBuf>) {
        self.roots
            .lock()
            .expect("workspace roots lock")
            .insert(project_id.to_string(), roots);
    }
}

impl WorkspaceRootsLookup for TestWorkspaceRoots {
    fn list_workspace_roots(&self, project_id: &str) -> WorkflowResult<Vec<PathBuf>> {
        Ok(self
            .roots
            .lock()
            .expect("workspace roots lock")
            .get(project_id)
            .cloned()
            .unwrap_or_default())
    }
}

#[derive(Debug, Clone)]
struct ObservedApply {
    applied_item_id: String,
    item_exists: bool,
    content: Option<String>,
    slug: Option<String>,
}

struct BridgeState {
    settings: Arc<Settings>,
    fail_mark_applied: Option<String>,
    tamper_path: Option<PathBuf>,
    observed: Option<ObservedApply>,
}

#[derive(Clone)]
struct TestProposalBridge {
    state: Arc<Mutex<BridgeState>>,
}

impl TestProposalBridge {
    fn new(settings: Arc<Settings>) -> Self {
        Self {
            state: Arc::new(Mutex::new(BridgeState {
                settings,
                fail_mark_applied: None,
                tamper_path: None,
                observed: None,
            })),
        }
    }

    fn set_fail_mark_applied(&self, message: Option<&str>) {
        self.state.lock().expect("bridge state").fail_mark_applied = message.map(str::to_string);
    }

    fn set_tamper_path(&self, path: Option<PathBuf>) {
        self.state.lock().expect("bridge state").tamper_path = path;
    }

    fn observed(&self) -> Option<ObservedApply> {
        self.state.lock().expect("bridge state").observed.clone()
    }
}

fn sql_error(error: rusqlite::Error) -> WorkflowError {
    WorkflowError::Internal {
        message: error.to_string(),
    }
}

impl LibraryProposalBridge for TestProposalBridge {
    fn load_for_apply_in_tx(
        &self,
        tx: &mut plangent_platform::db::sqlite::SqliteTransaction<'_>,
        proposal_id: &str,
    ) -> WorkflowResult<LibraryProposalApplyContext> {
        let row = tx
            .conn()
            .query_row(
                "SELECT project_id, status, data FROM library_proposals WHERE id = ?1",
                params![proposal_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(sql_error)?;
        let Some((project_id, status, data)) = row else {
            return Err(WorkflowError::NotFound {
                message: "Proposal not found".to_string(),
            });
        };
        if status != "pending" {
            return Err(WorkflowError::conflict(format!("Proposal is {status}")));
        }
        let mut value: Value =
            serde_json::from_str(&data).map_err(|error| WorkflowError::Internal {
                message: error.to_string(),
            })?;
        if let Value::Object(map) = &mut value {
            map.entry("project_id".to_string())
                .or_insert_with(|| json!(project_id));
        }
        serde_json::from_value(value).map_err(|error| WorkflowError::Internal {
            message: error.to_string(),
        })
    }

    fn mark_stale_in_tx(
        &self,
        tx: &mut plangent_platform::db::sqlite::SqliteTransaction<'_>,
        proposal_id: &str,
    ) -> WorkflowResult<()> {
        tx.conn()
            .execute(
                "UPDATE library_proposals SET status = 'stale', updated_at = datetime('now') WHERE id = ?1",
                params![proposal_id],
            )
            .map_err(sql_error)?;
        Ok(())
    }

    fn mark_applied_in_tx(
        &self,
        tx: &mut plangent_platform::db::sqlite::SqliteTransaction<'_>,
        proposal_id: &str,
        applied_item_id: &str,
    ) -> WorkflowResult<()> {
        let (settings, fail_message, tamper_path) = {
            let state = self.state.lock().expect("bridge state");
            (
                state.settings.clone(),
                state.fail_mark_applied.clone(),
                state.tamper_path.clone(),
            )
        };
        let uncommitted = unchecked::get_library_item_in_tx(&settings, tx, applied_item_id)?;
        if let Some(path) = tamper_path {
            if path.is_file() {
                fs::remove_file(&path).map_err(|error| WorkflowError::Io {
                    message: error.to_string(),
                })?;
            }
            fs::create_dir_all(&path).map_err(|error| WorkflowError::Io {
                message: error.to_string(),
            })?;
        }
        if let Some(message) = fail_message {
            return Err(WorkflowError::Internal { message });
        }
        tx.conn()
            .execute(
                "UPDATE library_proposals SET status = 'applied', applied_item_id = ?2, updated_at = datetime('now') WHERE id = ?1",
                params![proposal_id, applied_item_id],
            )
            .map_err(sql_error)?;
        self.state.lock().expect("bridge state").observed = Some(ObservedApply {
            applied_item_id: applied_item_id.to_string(),
            item_exists: uncommitted.is_some(),
            content: uncommitted.as_ref().map(|item| item.content.clone()),
            slug: uncommitted.as_ref().map(|item| item.slug.clone()),
        });
        Ok(())
    }
}

struct Fixture {
    temp: tempfile::TempDir,
    db: SqliteDatabase,
    settings: Arc<Settings>,
    projects: Arc<Projects>,
    instructions: Arc<AgentInstructions>,
    workspaces: Arc<TestWorkspaceRoots>,
    bridge: TestProposalBridge,
    project_id: String,
    group_id: String,
    project_repo: PathBuf,
    group_repo: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path().to_path_buf();
        let db = SqliteDatabase::open_in_memory().expect("open database");
        init_settings_schema(&db).expect("settings schema");
        init_projects_schema(&db).expect("projects schema");
        Integrations::init_sqlite_schema(&db).expect("integrations schema");
        db.with_connection(|conn| {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS library_proposals (
                    id TEXT PRIMARY KEY,
                    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                    session_id TEXT NOT NULL,
                    status TEXT NOT NULL CHECK(status IN ('pending','applied','rejected','stale')),
                    data TEXT NOT NULL,
                    applied_item_id TEXT,
                    created_at TEXT NOT NULL DEFAULT (datetime('now')),
                    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
                );",
            )?;
            Ok(())
        })
        .expect("proposals table");
        let integrations = Arc::new(
            Integrations::with_sqlite(db.clone(), Arc::new(InMemoryVault::new()))
                .expect("integrations facade"),
        );
        let repository = Arc::new(SqliteProjectsRepository::new(db.clone()));
        let group_repo = root.join("group");
        let project_repo = root.join("project");
        fs::create_dir_all(&group_repo).expect("group folder");
        init_repo(&project_repo);
        repository
            .insert(&project_record(
                "group",
                ProjectKind::Group,
                None,
                &group_repo,
                false,
            ))
            .expect("insert group");
        repository
            .insert(&project_record(
                "project",
                ProjectKind::Project,
                Some("group"),
                &project_repo,
                true,
            ))
            .expect("insert project");
        let projects = Arc::new(Projects::with_sqlite(
            db.clone(),
            integrations,
            Git::default(),
            Arc::new(NoActiveTasks),
            root.join("data"),
        ));
        let settings = Arc::new(Settings::with_sqlite(
            db.clone(),
            Arc::new(InMemoryVault::new()),
            projects.clone(),
        ));
        let instructions = Arc::new(AgentInstructions::new(Git::default()));
        let workspaces = Arc::new(TestWorkspaceRoots::default());
        let bridge = TestProposalBridge::new(settings.clone());
        Self {
            temp,
            db,
            settings,
            projects,
            instructions,
            workspaces,
            bridge,
            project_id: "project".to_string(),
            group_id: "group".to_string(),
            project_repo,
            group_repo,
        }
    }

    fn workflows(&self) -> InstructionWorkflows {
        let bridge: Arc<dyn LibraryProposalBridge> = Arc::new(self.bridge.clone());
        InstructionWorkflows::new(
            self.db.clone(),
            self.settings.clone(),
            self.projects.clone(),
            self.instructions.clone(),
            self.workspaces.clone(),
            bridge,
        )
    }

    fn add_project(&self, id: &str, group_id: Option<&str>, hide_from_git: bool) -> PathBuf {
        let repo_path = self.temp.path().join(id);
        init_repo(&repo_path);
        let repository = SqliteProjectsRepository::new(self.db.clone());
        repository
            .insert(&project_record(
                id,
                ProjectKind::Project,
                group_id,
                &repo_path,
                hide_from_git,
            ))
            .expect("insert extra project");
        repo_path
    }

    fn create_agent(
        &self,
        name: &str,
        skills_dir: &str,
        commands_dir: &str,
        global_dir: &str,
    ) -> AgentRecord {
        let global_root = self.temp.path().join(global_dir);
        let profile = LayoutProfile {
            skills: Some(LayoutSlot {
                dir: skills_dir.to_string(),
                global: global_root.join("skills").to_string_lossy().into_owned(),
                file: "plangent-<slug>/SKILL.md".to_string(),
                as_skill: false,
                as_merged: false,
            }),
            commands: Some(LayoutSlot {
                dir: commands_dir.to_string(),
                global: global_root.join("commands").to_string_lossy().into_owned(),
                file: "plangent-<slug>.md".to_string(),
                as_skill: false,
                as_merged: false,
            }),
            main: Some(MainLayout {
                file: "AGENTS.md".to_string(),
                global: global_root.join("AGENTS.md").to_string_lossy().into_owned(),
            }),
        };
        self.settings
            .create_agent(AgentInput {
                name: name.to_string(),
                acp_command: "echo".to_string(),
                layout_profile: Some(profile),
                active: Some(true),
                ..AgentInput::default()
            })
            .expect("create agent")
    }

    fn default_agent(&self) -> AgentRecord {
        self.create_agent("Agent A", ".agent/skills", ".agent/commands", "global-a")
    }

    fn insert_proposal(
        &self,
        proposal_id: &str,
        status: &str,
        context: &LibraryProposalApplyContext,
    ) {
        let data = serde_json::to_string(context).expect("serialize proposal");
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO library_proposals (id, project_id, session_id, status, data)
                     VALUES (?1, ?2, 'session', ?3, ?4)",
                    params![proposal_id, context.project_id, status, data],
                )?;
                Ok(())
            })
            .expect("insert proposal");
    }

    fn proposal_row(&self, proposal_id: &str) -> (String, Option<String>) {
        self.db
            .with_connection(|conn| {
                conn.query_row(
                    "SELECT status, applied_item_id FROM library_proposals WHERE id = ?1",
                    params![proposal_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(Into::into)
            })
            .expect("proposal row")
    }
}

fn skill_input(
    slug: &str,
    title: &str,
    content: &str,
    targets: Vec<String>,
) -> SaveLibraryItemInput {
    SaveLibraryItemInput {
        item_type: Some(LibraryItemType::Skill),
        slug: Some(slug.to_string()),
        title: Some(title.to_string()),
        description: Some("Skill desc".to_string()),
        scope: Some(LibraryScope::Project),
        targets: Some(targets),
        own_only: Some(Vec::new()),
        frontmatter: Some(json!({})),
        content: Some(content.to_string()),
        ..SaveLibraryItemInput::default()
    }
}

fn skill_path(repo: &Path, slug: &str) -> PathBuf {
    repo.join(".agent/skills")
        .join(format!("plangent-{slug}"))
        .join("SKILL.md")
}

fn skill_content(slug: &str, description: &str, body: &str) -> String {
    format!("---\nname: {slug}\ndescription: {description}\n---\n\n{body}")
}

fn exclude_path(repo: &Path) -> PathBuf {
    repo.join(".git").join("info").join("exclude")
}

fn read_exclude(repo: &Path) -> String {
    fs::read_to_string(exclude_path(repo)).expect("read exclude")
}

#[allow(clippy::too_many_arguments)]
fn proposal_context(
    project_id: &str,
    action: LibraryProposalAction,
    item_type: LibraryItemType,
    slug: &str,
    title: &str,
    content: &str,
    scope: LibraryScope,
    targets: Vec<String>,
) -> LibraryProposalApplyContext {
    LibraryProposalApplyContext {
        project_id: project_id.to_string(),
        action,
        item_type,
        slug: slug.to_string(),
        title: title.to_string(),
        description: "Proposal desc".to_string(),
        content: content.to_string(),
        frontmatter: json!({}),
        item_id: None,
        scope,
        targets,
        own_only: Vec::new(),
        snapshot: None,
        instruction_snapshot: None,
    }
}

fn export_profile(profile: &LayoutProfile) -> plangent_agent_instructions::LayoutProfile {
    let export_slot = |slot: &LayoutSlot| plangent_agent_instructions::LayoutSlot {
        dir: slot.dir.clone(),
        global: slot.global.clone(),
        file: slot.file.clone(),
        as_skill: slot.as_skill,
        as_merged: slot.as_merged,
    };
    let export_main = |main: &MainLayout| plangent_agent_instructions::MainLayout {
        file: main.file.clone(),
        global: main.global.clone(),
    };
    plangent_agent_instructions::LayoutProfile {
        skills: profile.skills.as_ref().map(export_slot),
        commands: profile.commands.as_ref().map(export_slot),
        main: profile.main.as_ref().map(export_main),
    }
}

fn descriptor(agent: &AgentRecord) -> AgentLayoutDescriptor {
    AgentLayoutDescriptor {
        agent_id: agent.id.clone(),
        agent_name: agent.name.clone(),
        active: agent.active,
        layout_profile: agent.layout_profile.as_ref().map(export_profile),
    }
}

fn find_item_with_slug(settings: &Settings, slug: &str) -> Option<LibraryItemWithContent> {
    settings
        .list_library_items(LibraryItemFilter {
            item_type: Some(LibraryItemType::Skill),
            ..LibraryItemFilter::default()
        })
        .expect("list items")
        .into_iter()
        .filter(|record| record.slug == slug)
        .find_map(|record| settings.get_library_item(&record.id).expect("get item"))
}

#[tokio::test]
async fn save_projects_files_and_updates_exclude() {
    let fixture = Fixture::new();
    fixture.default_agent();
    let workflows = fixture.workflows();
    let result = workflows
        .save_library_item(skill_input(
            "demo",
            "Demo skill",
            "body text",
            vec![fixture.project_id.clone()],
        ))
        .await
        .expect("save skill");
    assert!(result.exclude_warnings.is_empty());
    assert_eq!(result.item.content, "body text");
    let path = skill_path(&fixture.project_repo, "demo");
    assert_eq!(
        fs::read_to_string(&path).expect("skill file"),
        skill_content("demo", "Skill desc", "body text")
    );
    let exclude = read_exclude(&fixture.project_repo);
    assert!(exclude.contains("# >>> plangent"));
    assert!(exclude.contains(".agent/skills/plangent-*"));
    assert_eq!(
        fixture
            .settings
            .get_library_item(&result.item.id)
            .expect("get item")
            .expect("item exists")
            .content,
        "body text"
    );
}

#[tokio::test]
async fn save_projects_custom_frontmatter_overrides_into_skill_file() {
    let fixture = Fixture::new();
    fixture.default_agent();
    let workflows = fixture.workflows();
    workflows
        .save_library_item(SaveLibraryItemInput {
            frontmatter: Some(json!({
                "name": "custom-skill",
                "description": "Custom description",
                "license": "MIT",
            })),
            ..skill_input(
                "demo",
                "Demo skill",
                "body text",
                vec![fixture.project_id.clone()],
            )
        })
        .await
        .expect("save skill with frontmatter");
    assert_eq!(
        fs::read_to_string(skill_path(&fixture.project_repo, "demo")).expect("skill file"),
        "---\nname: custom-skill\ndescription: Custom description\nlicense: MIT\n---\n\nbody text"
    );
}

#[tokio::test]
async fn file_write_failure_rolls_back_database_and_restores_original_bytes() {
    let fixture = Fixture::new();
    fixture.default_agent();
    let workflows = fixture.workflows();
    let created = workflows
        .save_library_item(skill_input(
            "demo",
            "Demo skill",
            "old body",
            vec![fixture.project_id.clone()],
        ))
        .await
        .expect("create skill");
    let old_path = skill_path(&fixture.project_repo, "demo");
    let old_bytes = fs::read(&old_path).expect("old bytes");
    let blocked_path = skill_path(&fixture.project_repo, "blocked");
    fs::create_dir_all(&blocked_path).expect("blocked directory");

    let error = workflows
        .save_library_item(SaveLibraryItemInput {
            id: Some(created.item.id.clone()),
            slug: Some("blocked".to_string()),
            content: Some("new body".to_string()),
            ..SaveLibraryItemInput::default()
        })
        .await
        .expect_err("write must fail");
    assert!(matches!(error, WorkflowError::Io { .. }));

    let persisted = fixture
        .settings
        .get_library_item(&created.item.id)
        .expect("get item")
        .expect("item still exists");
    assert_eq!(persisted.slug, "demo");
    assert_eq!(persisted.content, "old body");
    assert_eq!(fs::read(&old_path).expect("restored bytes"), old_bytes);
    assert!(blocked_path.is_dir());
    assert!(find_item_with_slug(&fixture.settings, "blocked").is_none());
}

#[tokio::test]
async fn rollback_failure_is_attached_to_original_error() {
    let fixture = Fixture::new();
    fixture.default_agent();
    let workflows = fixture.workflows();
    let created = workflows
        .save_library_item(skill_input(
            "demo",
            "Demo skill",
            "old body",
            vec![fixture.project_id.clone()],
        ))
        .await
        .expect("create skill");
    let old_path = skill_path(&fixture.project_repo, "demo");
    let mut context = proposal_context(
        &fixture.project_id,
        LibraryProposalAction::Update,
        LibraryItemType::Skill,
        "demo",
        "Demo skill",
        "new body",
        LibraryScope::Project,
        vec![fixture.project_id.clone()],
    );
    context.item_id = Some(created.item.id.clone());
    context.description = created.item.description.clone();
    context.snapshot = Some(created.item.clone());
    fixture.insert_proposal("prop-rollback", "pending", &context);
    fixture
        .bridge
        .set_fail_mark_applied(Some("mark applied failed"));
    fixture.bridge.set_tamper_path(Some(old_path.clone()));

    let error = workflows
        .apply_library_proposal("prop-rollback", None)
        .await
        .expect_err("apply must fail");
    match &error {
        WorkflowError::RollbackFailed { original, .. } => {
            assert!(original.to_string().contains("mark applied failed"));
        }
        other => panic!("expected rollback failure, got {other:?}"),
    }
    let text = error.to_string();
    assert!(text.contains("mark applied failed"));
    assert!(text.contains("failed to restore library files"));
    assert_eq!(fixture.proposal_row("prop-rollback").0, "pending");
    assert_eq!(
        fixture
            .settings
            .get_library_item(&created.item.id)
            .expect("get item")
            .expect("item still exists")
            .content,
        "old body"
    );
}

#[tokio::test]
async fn apply_library_proposal_commits_applied_item_and_observes_uncommitted_state() {
    let fixture = Fixture::new();
    fixture.default_agent();
    let workflows = fixture.workflows();
    let context = proposal_context(
        &fixture.project_id,
        LibraryProposalAction::Create,
        LibraryItemType::Skill,
        "proposed",
        "Proposed",
        "proposal body",
        LibraryScope::Project,
        vec![fixture.project_id.clone()],
    );
    fixture.insert_proposal("prop-ok", "pending", &context);
    let outcome = workflows
        .apply_library_proposal("prop-ok", None)
        .await
        .expect("apply proposal");
    let ApplyLibraryProposalOutcome::Applied(result) = outcome else {
        panic!("proposal must be applied");
    };
    assert!(result.exclude_warnings.is_empty());
    assert_eq!(result.item.slug, "proposed");
    assert_eq!(result.item.content, "proposal body");
    let observed = fixture.bridge.observed().expect("bridge observed apply");
    assert!(observed.item_exists);
    assert_eq!(observed.applied_item_id, result.item.id);
    assert_eq!(observed.content.as_deref(), Some("proposal body"));
    assert_eq!(observed.slug.as_deref(), Some("proposed"));
    assert_eq!(
        fs::read_to_string(skill_path(&fixture.project_repo, "proposed")).expect("file exists"),
        skill_content("proposed", "Proposal desc", "proposal body")
    );
    assert_eq!(
        fixture.proposal_row("prop-ok"),
        ("applied".to_string(), Some(result.item.id.clone()))
    );

    let conflict = workflows
        .apply_library_proposal("prop-ok", None)
        .await
        .expect_err("second apply conflicts");
    assert_eq!(conflict.status(), 409);
    assert!(matches!(conflict, WorkflowError::Conflict { .. }));
}

#[tokio::test]
async fn apply_library_proposal_stale_snapshots_commit_stale_without_changes() {
    let fixture = Fixture::new();
    fixture.default_agent();
    let workflows = fixture.workflows();
    let existing = workflows
        .save_library_item(skill_input(
            "demo",
            "Demo skill",
            "old body",
            vec![fixture.project_id.clone()],
        ))
        .await
        .expect("create skill");
    let old_file = fs::read(skill_path(&fixture.project_repo, "demo")).expect("old file");

    let mut stale_item_snapshot = existing.item.clone();
    stale_item_snapshot.content = "different snapshot".to_string();
    let mut context = proposal_context(
        &fixture.project_id,
        LibraryProposalAction::Update,
        LibraryItemType::Skill,
        "demo",
        "Demo skill",
        "new body",
        LibraryScope::Project,
        vec![fixture.project_id.clone()],
    );
    context.item_id = Some(existing.item.id.clone());
    context.description = existing.item.description.clone();
    context.snapshot = Some(stale_item_snapshot);
    fixture.insert_proposal("prop-stale-item", "pending", &context);
    let outcome = workflows
        .apply_library_proposal("prop-stale-item", None)
        .await
        .expect("stale outcome");
    match outcome {
        ApplyLibraryProposalOutcome::Stale {
            proposal_id,
            reason,
        } => {
            assert_eq!(proposal_id, "prop-stale-item");
            assert!(reason.contains("stale"));
        }
        other => panic!("expected stale outcome, got {other:?}"),
    }
    assert_eq!(fixture.proposal_row("prop-stale-item").0, "stale");
    assert_eq!(
        fixture
            .settings
            .get_library_item(&existing.item.id)
            .expect("get item")
            .expect("item exists")
            .content,
        "old body"
    );
    assert_eq!(
        fs::read(skill_path(&fixture.project_repo, "demo")).expect("file unchanged"),
        old_file
    );

    let saved_template = workflows
        .save_library_item(SaveLibraryItemInput {
            item_type: Some(LibraryItemType::PlanTemplate),
            slug: Some("plan_template".to_string()),
            title: Some("Plan Template".to_string()),
            description: Some(String::new()),
            scope: Some(LibraryScope::Global),
            targets: Some(Vec::new()),
            own_only: Some(Vec::new()),
            frontmatter: Some(json!({})),
            content: Some("current template".to_string()),
            ..SaveLibraryItemInput::default()
        })
        .await
        .expect("save global template");
    assert_eq!(saved_template.item.content, "current template");
    let current = fixture
        .settings
        .resolve_instruction_text(LibraryItemType::PlanTemplate, None)
        .expect("resolve template");
    assert_eq!(current.content, "current template");
    let mut stale_resolved = current.clone();
    stale_resolved.content = "stale instruction".to_string();
    let mut template_context = proposal_context(
        &fixture.project_id,
        LibraryProposalAction::Create,
        LibraryItemType::PlanTemplate,
        "plan_template",
        "New Plan Template",
        "proposed template",
        LibraryScope::Global,
        Vec::new(),
    );
    template_context.instruction_snapshot = Some(stale_resolved);
    fixture.insert_proposal("prop-stale-instruction", "pending", &template_context);
    let outcome = workflows
        .apply_library_proposal("prop-stale-instruction", None)
        .await
        .expect("stale instruction outcome");
    assert!(matches!(outcome, ApplyLibraryProposalOutcome::Stale { .. }));
    assert_eq!(fixture.proposal_row("prop-stale-instruction").0, "stale");
    assert_eq!(
        fixture
            .settings
            .resolve_instruction_text(LibraryItemType::PlanTemplate, None)
            .expect("resolve template")
            .content,
        "current template"
    );
}

#[tokio::test]
async fn apply_library_proposal_disk_failure_rolls_back_and_keeps_proposal_pending() {
    let fixture = Fixture::new();
    fixture.default_agent();
    let workflows = fixture.workflows();
    let blocked_path = skill_path(&fixture.project_repo, "blocked");
    fs::create_dir_all(&blocked_path).expect("blocked directory");
    let context = proposal_context(
        &fixture.project_id,
        LibraryProposalAction::Create,
        LibraryItemType::Skill,
        "blocked",
        "Blocked",
        "blocked body",
        LibraryScope::Project,
        vec![fixture.project_id.clone()],
    );
    fixture.insert_proposal("prop-fail", "pending", &context);
    let error = workflows
        .apply_library_proposal("prop-fail", None)
        .await
        .expect_err("apply must fail");
    assert!(matches!(error, WorkflowError::Io { .. }));
    assert_eq!(
        fixture.proposal_row("prop-fail"),
        ("pending".to_string(), None)
    );
    assert!(find_item_with_slug(&fixture.settings, "blocked").is_none());
    assert!(blocked_path.is_dir());
}

#[tokio::test]
async fn partial_exclude_failure_keeps_committed_item_and_updates_other_repositories() {
    let fixture = Fixture::new();
    fixture.default_agent();
    let second_repo = fixture.add_project("second", None, true);
    let broken_exclude = exclude_path(&fixture.project_repo);
    if broken_exclude.exists() {
        fs::remove_file(&broken_exclude).expect("remove exclude file");
    }
    fs::create_dir_all(&broken_exclude).expect("exclude directory");
    let workflows = fixture.workflows();
    let result = workflows
        .save_library_item(skill_input(
            "shared",
            "Shared skill",
            "shared body",
            vec![fixture.project_id.clone(), "second".to_string()],
        ))
        .await
        .expect("save succeeds despite exclude failure");
    assert_eq!(result.item.content, "shared body");
    assert_eq!(result.exclude_warnings.len(), 1);
    assert_eq!(result.exclude_warnings[0].repo_root, fixture.project_repo);
    assert!(!result.exclude_warnings[0].message.is_empty());
    for repo in [&fixture.project_repo, &second_repo] {
        assert_eq!(
            fs::read_to_string(skill_path(repo, "shared")).expect("projected file"),
            skill_content("shared", "Skill desc", "shared body")
        );
    }
    let second_exclude = read_exclude(&second_repo);
    assert!(second_exclude.contains("# >>> plangent"));
    assert!(second_exclude.contains(".agent/skills/plangent-*"));
    assert!(broken_exclude.is_dir());
    assert_eq!(
        fixture
            .settings
            .get_library_item(&result.item.id)
            .expect("get item")
            .expect("item exists")
            .content,
        "shared body"
    );

    fs::remove_dir_all(&broken_exclude).expect("clear broken exclude");
    let warnings = workflows
        .sync_excludes(Some(&[fixture.project_id.clone(), "second".to_string()]))
        .await
        .expect("sync excludes");
    assert!(warnings.is_empty());
    assert!(read_exclude(&fixture.project_repo).contains(".agent/skills/plangent-*"));
}

#[tokio::test]
async fn override_and_remove_resync_files_and_excludes() {
    let fixture = Fixture::new();
    let agent = fixture.default_agent();
    let workflows = fixture.workflows();
    let created = workflows
        .save_library_item(skill_input(
            "demo",
            "Demo skill",
            "base body",
            vec![fixture.project_id.clone()],
        ))
        .await
        .expect("create skill");
    let path = skill_path(&fixture.project_repo, "demo");
    assert_eq!(
        fs::read_to_string(&path).expect("file exists"),
        skill_content("demo", "Skill desc", "base body")
    );

    let overridden = workflows
        .set_library_override(&created.item.id, &agent.id, Some("agent override"))
        .await
        .expect("set override");
    assert_eq!(
        overridden.item.overrides.get(&agent.id).map(String::as_str),
        Some("agent override")
    );
    assert_eq!(
        fs::read_to_string(&path).expect("override file"),
        skill_content("demo", "Skill desc", "agent override")
    );

    let cleared = workflows
        .set_library_override(&created.item.id, &agent.id, None)
        .await
        .expect("clear override");
    assert!(!cleared.item.overrides.contains_key(&agent.id));
    assert_eq!(
        fs::read_to_string(&path).expect("restored file"),
        skill_content("demo", "Skill desc", "base body")
    );

    let removed = workflows
        .remove_library_item(&created.item.id, None)
        .await
        .expect("remove item");
    assert_eq!(removed.item.id, created.item.id);
    assert!(!path.exists());
    assert!(fixture
        .settings
        .get_library_item(&created.item.id)
        .expect("get item")
        .is_none());
}

#[tokio::test]
async fn remove_group_shared_item_excludes_only_one_project() {
    let fixture = Fixture::new();
    fixture.default_agent();
    let workflows = fixture.workflows();
    let created = workflows
        .save_library_item(skill_input(
            "shared",
            "Shared skill",
            "shared body",
            vec![fixture.group_id.clone()],
        ))
        .await
        .expect("create shared skill");
    let project_path = skill_path(&fixture.project_repo, "shared");
    let group_path = skill_path(&fixture.group_repo, "shared");
    assert!(project_path.exists());
    assert!(group_path.exists());

    let excluded = workflows
        .remove_library_item(&created.item.id, Some(&fixture.project_id))
        .await
        .expect("exclude from project");
    assert_eq!(excluded.item.id, created.item.id);
    assert!(excluded.item.excluded.contains(&fixture.project_id));
    assert!(!project_path.exists());
    assert!(group_path.exists());
    assert!(fixture
        .settings
        .get_library_item(&created.item.id)
        .expect("get item")
        .is_some());
}

#[tokio::test]
async fn sync_all_and_workspace_materialize_and_clean_stale_files() {
    let fixture = Fixture::new();
    fixture.default_agent();
    let workflows = fixture.workflows();
    workflows
        .save_library_item(skill_input(
            "sync",
            "Sync skill",
            "sync body",
            vec![fixture.project_id.clone()],
        ))
        .await
        .expect("create skill");
    let worktree = fixture.temp.path().join("project-wt");
    init_repo(&worktree);
    fixture
        .workspaces
        .set(&fixture.project_id, vec![worktree.clone()]);

    let main_stale = fixture
        .project_repo
        .join(".agent/skills/plangent-stale/SKILL.md");
    let worktree_stale = worktree.join(".agent/skills/plangent-old/SKILL.md");
    let main_user = fixture.project_repo.join(".agent/skills/user-note.md");
    let worktree_user = worktree.join(".agent/skills/user-note.md");
    for path in [&main_stale, &worktree_stale, &main_user, &worktree_user] {
        fs::create_dir_all(path.parent().expect("parent")).expect("stale parent");
        fs::write(path, "stale or user").expect("write stale file");
    }
    let main_path = skill_path(&fixture.project_repo, "sync");
    fs::write(&main_path, "outdated").expect("overwrite item file");

    let warnings = workflows.sync_all_instructions().await.expect("sync all");
    assert!(warnings.is_empty());
    let expected = skill_content("sync", "Skill desc", "sync body");
    assert_eq!(fs::read_to_string(&main_path).expect("main file"), expected);
    assert_eq!(
        fs::read_to_string(skill_path(&worktree, "sync")).expect("worktree file"),
        expected
    );
    assert!(!main_stale.exists());
    assert!(!worktree_stale.exists());
    assert!(main_user.exists());
    assert!(worktree_user.exists());
    assert!(read_exclude(&fixture.project_repo).contains("# >>> plangent"));
    assert!(read_exclude(&worktree).contains("# >>> plangent"));

    let new_root = fixture.temp.path().join("new-worktree");
    fs::create_dir_all(&new_root).expect("new worktree folder");
    workflows
        .sync_workspace_instructions(&fixture.project_id, &new_root)
        .expect("sync workspace");
    assert_eq!(
        fs::read_to_string(skill_path(&new_root, "sync")).expect("workspace file"),
        expected
    );
}

#[tokio::test]
async fn cleanup_agent_layout_only_touches_given_agent_files() {
    let fixture = Fixture::new();
    let agent_a = fixture.create_agent(
        "Agent A",
        ".agent-a/skills",
        ".agent-a/commands",
        "global-a",
    );
    fixture.create_agent(
        "Agent B",
        ".agent-b/skills",
        ".agent-b/commands",
        "global-b",
    );
    let workflows = fixture.workflows();
    workflows
        .save_library_item(skill_input(
            "demo",
            "Demo skill",
            "demo body",
            vec![fixture.project_id.clone()],
        ))
        .await
        .expect("create skill");
    let agent_a_file = fixture
        .project_repo
        .join(".agent-a/skills/plangent-demo/SKILL.md");
    let agent_b_file = fixture
        .project_repo
        .join(".agent-b/skills/plangent-demo/SKILL.md");
    let orphan = fixture
        .project_repo
        .join(".agent-a/skills/plangent-orphan/SKILL.md");
    let user_file = fixture.project_repo.join(".agent-a/skills/user-note.md");
    for path in [&orphan, &user_file] {
        fs::create_dir_all(path.parent().expect("parent")).expect("parent");
        fs::write(path, "content").expect("write file");
    }
    assert!(agent_a_file.exists());
    assert!(agent_b_file.exists());

    workflows
        .cleanup_agent_layout(&descriptor(&agent_a))
        .expect("cleanup layout");
    assert!(!agent_a_file.exists());
    assert!(!orphan.exists());
    assert!(user_file.exists());
    assert!(agent_b_file.exists());
}
