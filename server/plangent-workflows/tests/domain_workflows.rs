//! Integration tests of cross-domain workflows (`ConnectionWorkflows`,
//! `ProjectWorkflows`, `AgentWorkflows`) over real SQLite, settings, projects,
//! integrations, agents and agent-instructions facades.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use plangent_agent_instructions::AgentInstructions;
use plangent_agents::models::{AgentsResult, CreateSessionInput, TurnLaunchContext};
use plangent_agents::repositories::ReviewSessionCleaner;
use plangent_agents::Agents;
use plangent_git::Git;
use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::{SqliteDatabase, SqliteTransaction};
use plangent_platform::secrets::{InMemoryVault, SecretVault};
use plangent_projects::repositories::DocsSourceHooks;
use plangent_projects::Projects;
use plangent_settings::models::{
    AgentInput, AgentPatch, AgentRecord, LayoutProfile, LayoutSlot, LibraryItemType, LibraryScope,
    MainLayout, SaveLibraryItemInput,
};
use plangent_settings::Settings;
use plangent_workflows::{
    AgentWorkflows, ConnectionWorkflows, InstructionWorkflows, LibraryProposalApplyContext,
    LibraryProposalBridge, ProjectWorkflows, WorkflowError, WorkflowResult, WorkspaceRootsLookup,
};
use serde_json::{json, Value};
use tempfile::TempDir;

struct NoDocsHooks;

impl DocsSourceHooks for NoDocsHooks {
    fn is_sync_running(
        &self,
        _project_id: &str,
    ) -> plangent_projects::models::ProjectsResult<bool> {
        Ok(false)
    }

    fn validate_config(&self, value: &Value) -> plangent_projects::models::ProjectsResult<Value> {
        Ok(value.clone())
    }
}

struct NoReviewCleaner;

impl ReviewSessionCleaner for NoReviewCleaner {
    fn clear_session_reference(&self, _session_id: &str) -> AgentsResult<()> {
        Ok(())
    }
}

struct TestWorkspaceRoots {
    fail: AtomicBool,
}

impl TestWorkspaceRoots {
    fn new() -> Self {
        Self {
            fail: AtomicBool::new(false),
        }
    }

    fn set_fail(&self, fail: bool) {
        self.fail.store(fail, Ordering::SeqCst);
    }
}

impl WorkspaceRootsLookup for TestWorkspaceRoots {
    fn list_workspace_roots(&self, _project_id: &str) -> WorkflowResult<Vec<PathBuf>> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(WorkflowError::internal("workspace roots failure"));
        }
        Ok(Vec::new())
    }
}

struct NoProposalBridge;

impl LibraryProposalBridge for NoProposalBridge {
    fn load_for_apply_in_tx(
        &self,
        _tx: &mut SqliteTransaction<'_>,
        _proposal_id: &str,
    ) -> WorkflowResult<LibraryProposalApplyContext> {
        Err(WorkflowError::internal("proposal bridge is not used"))
    }

    fn mark_stale_in_tx(
        &self,
        _tx: &mut SqliteTransaction<'_>,
        _proposal_id: &str,
    ) -> WorkflowResult<()> {
        Ok(())
    }

    fn mark_applied_in_tx(
        &self,
        _tx: &mut SqliteTransaction<'_>,
        _proposal_id: &str,
        _applied_item_id: &str,
    ) -> WorkflowResult<()> {
        Ok(())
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

struct Fixture {
    temp: TempDir,
    integrations: Arc<Integrations>,
    projects: Arc<Projects>,
    settings: Arc<Settings>,
    agents: Arc<Agents>,
    workspaces: Arc<TestWorkspaceRoots>,
    instructions: Arc<InstructionWorkflows>,
    connections: Arc<ConnectionWorkflows>,
    project_workflows: Arc<ProjectWorkflows>,
    agent_workflows: Arc<AgentWorkflows>,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let db = SqliteDatabase::open_in_memory().expect("open database");
        Integrations::init_sqlite_schema(&db).expect("integrations schema");
        Settings::init_sqlite_schema(&db).expect("settings schema");
        Projects::init_sqlite_schema(&db).expect("projects schema");
        plangent_agents::repositories::sqlite::init_sqlite_schema(&db).expect("agents schema");
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::new());
        let integrations =
            Arc::new(Integrations::with_sqlite(db.clone(), vault.clone()).expect("integrations"));
        let projects = Arc::new(Projects::with_sqlite(
            db.clone(),
            integrations.clone(),
            Git::default(),
            Arc::new(NoActiveTasks),
            temp.path().join("data"),
        ));
        let settings = Arc::new(Settings::with_sqlite(db.clone(), vault, projects.clone()));
        let agents = Arc::new(Agents::with_sqlite(
            db.clone(),
            settings.clone(),
            Arc::new(NoReviewCleaner),
            None,
            BTreeMap::new(),
            temp.path().join("data"),
        ));
        let workspaces = Arc::new(TestWorkspaceRoots::new());
        let instructions = Arc::new(InstructionWorkflows::new(
            db.clone(),
            settings.clone(),
            projects.clone(),
            Arc::new(AgentInstructions::new(Git::default())),
            workspaces.clone(),
            Arc::new(NoProposalBridge),
        ));
        let connections = Arc::new(ConnectionWorkflows::new(
            db.clone(),
            integrations.clone(),
            projects.clone(),
        ));
        let project_workflows = Arc::new(ProjectWorkflows::new(
            projects.clone(),
            settings.clone(),
            instructions.clone(),
        ));
        let agent_workflows = Arc::new(AgentWorkflows::new(
            settings.clone(),
            agents.clone(),
            projects.clone(),
            instructions.clone(),
        ));
        Self {
            temp,
            integrations,
            projects,
            settings,
            agents,
            workspaces,
            instructions,
            connections,
            project_workflows,
            agent_workflows,
        }
    }

    fn folder(&self, name: &str) -> PathBuf {
        let path = self.temp.path().join("folders").join(name);
        fs::create_dir_all(&path).expect("folder");
        path
    }

    fn project_repo(&self, name: &str) -> PathBuf {
        let path = self.folder(name);
        init_repo(&path);
        path
    }

    fn save_connection(&self, name: &str) -> String {
        self.integrations
            .save_connection(
                json!({
                    "name": name,
                    "base_url": "https://git.example",
                    "auth_strategy": "basic",
                    "auth_config": { "check_path": "/api/v4/user" }
                }),
                None,
            )
            .expect("save connection")
            .id
    }

    fn create_project(&self, input: Value) -> WorkflowResult<plangent_projects::models::Project> {
        self.project_workflows.create_project(&input, &NoDocsHooks)
    }

    fn layout_profile(skills_dir: &str, global: String) -> LayoutProfile {
        let main_global = global.replace("skills", "AGENTS.md");
        LayoutProfile {
            skills: Some(LayoutSlot {
                dir: skills_dir.to_string(),
                global,
                file: "plangent-<slug>/SKILL.md".to_string(),
                as_skill: false,
                as_merged: false,
            }),
            commands: None,
            main: Some(MainLayout {
                file: "AGENTS.md".to_string(),
                global: main_global,
            }),
        }
    }
}

struct NoActiveTasks;

impl plangent_projects::repositories::ActiveTasksCounter for NoActiveTasks {
    fn count_active_by_project(
        &self,
    ) -> plangent_projects::models::ProjectsResult<std::collections::HashMap<String, u64>> {
        Ok(std::collections::HashMap::new())
    }
}

fn skill_input(slug: &str, body: &str, targets: Vec<String>) -> SaveLibraryItemInput {
    SaveLibraryItemInput {
        item_type: Some(LibraryItemType::Skill),
        slug: Some(slug.to_string()),
        title: Some(format!("Skill {slug}")),
        description: Some("Skill desc".to_string()),
        scope: Some(LibraryScope::Project),
        targets: Some(targets),
        content: Some(body.to_string()),
        ..SaveLibraryItemInput::default()
    }
}

fn skill_path(repo: &Path, dir: &str, slug: &str) -> PathBuf {
    repo.join(dir)
        .join(format!("plangent-{slug}"))
        .join("SKILL.md")
}

#[test]
fn connection_delete_checks_usage_and_free_delete() {
    let fixture = Fixture::new();
    let used = fixture.save_connection("Used");
    let free = fixture.save_connection("Free");
    let folder = fixture.folder("used-project");
    let project = fixture
        .create_project(json!({
            "name": "Used project",
            "repo_path": folder.to_string_lossy(),
            "connection_id": used,
        }))
        .expect("create project");

    let blocked = fixture
        .connections
        .delete_connection(&used)
        .expect_err("connection in use");
    assert!(matches!(blocked, WorkflowError::Conflict { .. }));
    assert_eq!(blocked.status(), 409);
    assert_eq!(blocked.code(), "conflict");
    assert!(fixture
        .integrations
        .get_connection(&used)
        .expect("get connection")
        .is_some());

    fixture
        .connections
        .delete_connection(&free)
        .expect("unused connection deleted");
    assert!(fixture
        .integrations
        .get_connection(&free)
        .expect("get free")
        .is_none());

    assert!(fixture
        .projects
        .delete_project(&project.id, &NoDocsHooks)
        .expect("delete project"));
    fixture
        .connections
        .delete_connection(&used)
        .expect("released connection deleted");
    assert!(fixture
        .integrations
        .get_connection(&used)
        .expect("get used")
        .is_none());
}

#[tokio::test]
async fn deleted_connection_is_never_bound_to_projects_or_set_null() {
    let fixture = Fixture::new();
    let connection = fixture.save_connection("Free");
    fixture
        .connections
        .delete_connection(&connection)
        .expect("delete first");

    let folder = fixture.folder("after-delete");
    let error = fixture
        .create_project(json!({
            "name": "After delete",
            "repo_path": folder.to_string_lossy(),
            "connection_id": connection,
        }))
        .expect_err("binding deleted connection fails");
    assert_eq!(error.status(), 404);
    assert_eq!(error.code(), "integration_not_found");
    assert!(fixture
        .projects
        .list_projects(None)
        .expect("list projects")
        .is_empty());

    let existing = fixture
        .create_project(json!({
            "name": "Existing",
            "repo_path": fixture.folder("existing").to_string_lossy(),
        }))
        .expect("create project without connection");
    let update_error = fixture
        .project_workflows
        .update_project(
            &existing.id,
            &json!({ "connection_id": connection }),
            &NoDocsHooks,
        )
        .await
        .expect_err("updating to deleted connection fails");
    assert_eq!(update_error.status(), 404);
    let stored = fixture
        .projects
        .get_project(&existing.id)
        .expect("get project")
        .expect("project");
    assert_eq!(stored.connection_id, None);

    let update_existing_ok = fixture
        .project_workflows
        .update_project(&existing.id, &json!({ "name": "Renamed" }), &NoDocsHooks)
        .await
        .expect("update without connection change")
        .expect("project");
    assert_eq!(update_existing_ok.name, "Renamed");
}

#[tokio::test]
async fn project_workflow_validates_git_settings_before_writing() {
    let fixture = Fixture::new();
    let invalid = fixture
        .project_workflows
        .create_project(
            &json!({
                "name": "Invalid",
                "repo_path": fixture.folder("invalid").to_string_lossy(),
                "git_settings": { "commit_pattern": "[" },
            }),
            &NoDocsHooks,
        )
        .expect_err("invalid git settings");
    assert!(matches!(invalid, WorkflowError::Validation { .. }));
    assert_eq!(invalid.status(), 400);
    assert!(fixture
        .projects
        .list_projects(None)
        .expect("list")
        .is_empty());

    let project = fixture
        .create_project(json!({
            "name": "Valid",
            "repo_path": fixture.folder("valid").to_string_lossy(),
            "git_settings": { "auto_review": true },
        }))
        .expect("create project");
    let unknown = fixture
        .project_workflows
        .update_project(
            &project.id,
            &json!({ "git_settings": { "unknown": true } }),
            &NoDocsHooks,
        )
        .await
        .expect_err("unknown git setting");
    assert!(matches!(unknown, WorkflowError::Validation { .. }));
    assert_eq!(unknown.status(), 400);
    assert_eq!(unknown.to_string(), "Unknown git setting: unknown");
    assert_eq!(
        fixture
            .projects
            .get_project(&project.id)
            .expect("get")
            .expect("row")
            .git_settings,
        project.git_settings
    );
}

#[tokio::test]
async fn project_workflow_regroup_failure_restores_group_and_retries_cleanup() {
    let fixture = Fixture::new();
    let group_one = fixture
        .create_project(json!({ "kind": "group", "name": "Group one" }))
        .expect("group one");
    let group_two = fixture
        .create_project(json!({ "kind": "group", "name": "Group two" }))
        .expect("group two");
    let repo = fixture.project_repo("regroup-rollback");
    let project = fixture
        .create_project(json!({
            "name": "Regroup rollback",
            "repo_path": repo.to_string_lossy(),
            "group_id": group_one.id,
        }))
        .expect("project");
    let global = fixture.temp.path().join("global-regroup-rollback");
    fixture
        .settings
        .create_agent(AgentInput {
            name: "Regroup agent".into(),
            acp_command: "echo".into(),
            layout_profile: Some(Fixture::layout_profile(
                ".agent/skills",
                global.to_string_lossy().into_owned(),
            )),
            active: Some(true),
            ..AgentInput::default()
        })
        .expect("create agent");
    fixture
        .instructions
        .save_library_item(skill_input(
            "group-one",
            "one body",
            vec![group_one.id.clone()],
        ))
        .await
        .expect("save group one skill");
    fixture
        .instructions
        .save_library_item(skill_input(
            "group-two",
            "two body",
            vec![group_two.id.clone()],
        ))
        .await
        .expect("save group two skill");
    fixture
        .instructions
        .sync_all_instructions()
        .await
        .expect("initial sync");
    assert!(skill_path(&repo, ".agent/skills", "group-one").exists());

    fixture.workspaces.set_fail(true);
    let error = fixture
        .project_workflows
        .update_project(
            &project.id,
            &json!({ "group_id": group_two.id }),
            &NoDocsHooks,
        )
        .await
        .expect_err("regroup instruction resync failure");
    assert_eq!(error.status(), 500);
    let stored = fixture
        .projects
        .get_project(&project.id)
        .expect("get project")
        .expect("project");
    assert_eq!(stored.group_id.as_deref(), Some(group_one.id.as_str()));
    assert!(skill_path(&repo, ".agent/skills", "group-one").exists());
    fixture.workspaces.set_fail(false);

    let updated = fixture
        .project_workflows
        .update_project(
            &project.id,
            &json!({ "group_id": group_two.id }),
            &NoDocsHooks,
        )
        .await
        .expect("retry regroup")
        .expect("project");
    assert_eq!(updated.group_id.as_deref(), Some(group_two.id.as_str()));
    assert!(!skill_path(&repo, ".agent/skills", "group-one").exists());
    assert!(skill_path(&repo, ".agent/skills", "group-two").exists());
}

#[tokio::test]
async fn project_workflow_resyncs_group_instructions_after_regroup() {
    let fixture = Fixture::new();
    let group_one = fixture
        .create_project(json!({ "kind": "group", "name": "Group one" }))
        .expect("group one");
    let group_two = fixture
        .create_project(json!({ "kind": "group", "name": "Group two" }))
        .expect("group two");
    let repo = fixture.project_repo("regrouped");
    let project = fixture
        .create_project(json!({
            "name": "Regrouped",
            "repo_path": repo.to_string_lossy(),
            "group_id": group_one.id,
        }))
        .expect("project");
    let global = fixture.temp.path().join("global-agent-skills");
    let agent = fixture
        .settings
        .create_agent(AgentInput {
            name: "Layout agent".into(),
            acp_command: "echo".into(),
            layout_profile: Some(Fixture::layout_profile(
                ".agent/skills",
                global.to_string_lossy().into_owned(),
            )),
            active: Some(true),
            ..AgentInput::default()
        })
        .expect("create agent");
    let _ = agent;
    fixture
        .instructions
        .save_library_item(skill_input(
            "group-one",
            "one body",
            vec![group_one.id.clone()],
        ))
        .await
        .expect("save group one skill");
    fixture
        .instructions
        .save_library_item(skill_input(
            "group-two",
            "two body",
            vec![group_two.id.clone()],
        ))
        .await
        .expect("save group two skill");
    fixture
        .instructions
        .sync_all_instructions()
        .await
        .expect("initial sync");
    assert!(skill_path(&repo, ".agent/skills", "group-one").exists());
    assert!(!skill_path(&repo, ".agent/skills", "group-two").exists());

    fixture
        .project_workflows
        .update_project(
            &project.id,
            &json!({ "group_id": group_two.id }),
            &NoDocsHooks,
        )
        .await
        .expect("regroup")
        .expect("project");
    assert!(!skill_path(&repo, ".agent/skills", "group-one").exists());
    assert!(skill_path(&repo, ".agent/skills", "group-two").exists());
}

fn session_input(project_id: &str, agent_id: &str) -> CreateSessionInput {
    CreateSessionInput {
        project_id: Some(project_id.to_string()),
        task_id: None,
        step_ids: Vec::new(),
        role: "chat".into(),
        agent_id: agent_id.to_string(),
        model: String::new(),
        title: None,
        policy: "ask".into(),
        metadata: Value::Null,
    }
}

fn turn_context(cwd: &Path) -> TurnLaunchContext {
    TurnLaunchContext {
        cwd: cwd.to_path_buf(),
        extra_env: BTreeMap::new(),
        mcp_servers: Vec::new(),
        native_tool_hook_url: None,
        native_tool_bearer_token: None,
        deny_file_globs: Vec::new(),
        content_blocks: vec![json!({"type": "text", "text": "hold"})],
        prompt_blocks: None,
        git_for_turn: false,
        discuss: false,
        ignore_readonly_preferred_mode: false,
        briefing: false,
        idle_policy: plangent_agents::models::SessionIdlePolicy::default(),
        turn_end_status: "ready".to_string(),
        turn_end_reason: String::new(),
        auto_title: false,
        client_version: "1.0.0".to_string(),
    }
}

async fn create_layout_agent(fixture: &Fixture, name: &str, dir: &str) -> AgentRecord {
    let global = fixture.temp.path().join(format!("global-{name}"));
    fixture
        .agent_workflows
        .create_agent(AgentInput {
            name: name.to_string(),
            acp_command: "echo".into(),
            layout_profile: Some(Fixture::layout_profile(
                dir,
                global.to_string_lossy().into_owned(),
            )),
            active: Some(true),
            ..AgentInput::default()
        })
        .await
        .expect("create agent")
}

#[tokio::test]
async fn delete_agent_conflicts_with_active_work_and_clears_defaults() {
    let fixture = Fixture::new();
    let project_folder = fixture.folder("delete-project");
    let project = fixture
        .create_project(json!({
            "name": "Delete project",
            "repo_path": project_folder.to_string_lossy(),
        }))
        .expect("project");
    let agent = fixture
        .agent_workflows
        .create_agent(AgentInput {
            name: "Deletable".into(),
            acp_command: "echo".into(),
            ..AgentInput::default()
        })
        .await
        .expect("create agent");
    fixture
        .project_workflows
        .update_project(
            &project.id,
            &json!({ "default_agent_id": agent.id }),
            &NoDocsHooks,
        )
        .await
        .expect("bind default agent")
        .expect("project");
    let session = fixture
        .agents
        .create_session(session_input(&project.id, &agent.id))
        .expect("session");
    let queued = fixture
        .agents
        .enqueue_prompt(&session.id, "hold")
        .expect("enqueue prompt");

    let conflict = fixture
        .agent_workflows
        .delete_agent(&agent.id)
        .await
        .expect_err("active work blocks deletion");
    assert!(matches!(conflict, WorkflowError::Conflict { .. }));
    assert_eq!(conflict.status(), 409);
    assert!(fixture
        .settings
        .get_agent(&agent.id)
        .expect("get")
        .is_some());
    assert_eq!(
        fixture
            .projects
            .get_project(&project.id)
            .expect("project")
            .expect("row")
            .default_agent_id
            .as_deref(),
        Some(agent.id.as_str())
    );

    fixture
        .agents
        .edit_queued_prompt(&session.id, &queued.id, None)
        .expect("clear queued prompt");
    assert!(fixture
        .agent_workflows
        .delete_agent(&agent.id)
        .await
        .expect("delete agent"));
    assert!(fixture
        .settings
        .get_agent(&agent.id)
        .expect("get")
        .is_none());
    assert_eq!(
        fixture
            .projects
            .get_project(&project.id)
            .expect("project")
            .expect("row")
            .default_agent_id,
        None
    );
    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn agent_mutation_guard_blocks_new_session_launches() {
    let fixture = Fixture::new();
    let project_folder = fixture.folder("guard-project");
    let project = fixture
        .create_project(json!({
            "name": "Guard project",
            "repo_path": project_folder.to_string_lossy(),
        }))
        .expect("project");
    let agent = fixture
        .agent_workflows
        .create_agent(AgentInput {
            name: "Guarded".into(),
            acp_command: "echo".into(),
            ..AgentInput::default()
        })
        .await
        .expect("create agent");
    let session = fixture
        .agents
        .create_session(session_input(&project.id, &agent.id))
        .expect("session");
    let guard = fixture
        .agents
        .prepare_agent_mutation(&agent.id)
        .await
        .expect("acquire mutation guard");
    let blocked = fixture
        .agents
        .run_turn(&session.id, turn_context(&fixture.folder("guard-work")))
        .await
        .expect_err("launch locked by guard");
    assert_eq!(blocked.code(), "conflict");
    assert_eq!(blocked.status(), 409);
    drop(guard);
    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn delete_agent_keeps_pending_deletion_after_layout_cleanup_failure_and_resumes() {
    let fixture = Fixture::new();
    let repo = fixture.project_repo("cleanup-project");
    let project = fixture
        .create_project(json!({
            "name": "Cleanup project",
            "repo_path": repo.to_string_lossy(),
        }))
        .expect("project");
    let agent = create_layout_agent(&fixture, "Cleanup agent", ".agent/skills").await;
    fixture
        .project_workflows
        .update_project(
            &project.id,
            &json!({ "default_agent_id": agent.id }),
            &NoDocsHooks,
        )
        .await
        .expect("bind default")
        .expect("project");
    fixture
        .instructions
        .save_library_item(skill_input("cleanup", "body", vec![project.id.clone()]))
        .await
        .expect("save skill");
    let file = skill_path(&repo, ".agent/skills", "cleanup");
    assert!(file.exists());

    fixture.workspaces.set_fail(true);
    let failed = fixture
        .agent_workflows
        .delete_agent(&agent.id)
        .await
        .expect_err("layout cleanup failure");
    assert_eq!(failed.status(), 500);
    assert!(fixture
        .settings
        .pending_deletion(&agent.id)
        .expect("pending")
        .is_some());
    assert!(fixture
        .settings
        .get_agent(&agent.id)
        .expect("get")
        .is_none());
    fixture.workspaces.set_fail(false);

    assert!(fixture
        .agent_workflows
        .delete_agent(&agent.id)
        .await
        .expect("resume deletion"));
    assert!(fixture
        .settings
        .pending_deletion(&agent.id)
        .expect("pending")
        .is_none());
    assert!(!file.exists());
    assert!(!fixture
        .agent_workflows
        .delete_agent(&agent.id)
        .await
        .expect("second delete is false"));
    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn delete_agent_keeps_pending_deletion_after_exclude_failure_and_resumes() {
    let fixture = Fixture::new();
    let repo = fixture.project_repo("exclude-project");
    let project = fixture
        .create_project(json!({
            "name": "Exclude project",
            "repo_path": repo.to_string_lossy(),
        }))
        .expect("project");
    let agent = fixture
        .agent_workflows
        .create_agent(AgentInput {
            name: "Excluded".into(),
            acp_command: "echo".into(),
            ..AgentInput::default()
        })
        .await
        .expect("create agent");
    fixture
        .project_workflows
        .update_project(
            &project.id,
            &json!({ "default_agent_id": agent.id }),
            &NoDocsHooks,
        )
        .await
        .expect("bind default")
        .expect("project");

    let exclude = repo.join(".git").join("info").join("exclude");
    let backup = fs::read_to_string(&exclude).unwrap_or_default();
    fs::remove_file(&exclude).expect("remove exclude file");
    fs::create_dir_all(&exclude).expect("exclude as directory");

    let failed = fixture
        .agent_workflows
        .delete_agent(&agent.id)
        .await
        .expect_err("exclude failure leaves pending deletion");
    assert_eq!(failed.status(), 500);
    assert!(fixture
        .settings
        .pending_deletion(&agent.id)
        .expect("pending")
        .is_some());
    assert_eq!(
        fixture
            .projects
            .get_project(&project.id)
            .expect("project")
            .expect("row")
            .default_agent_id,
        None
    );

    fs::remove_dir_all(&exclude).expect("remove exclude directory");
    fs::write(&exclude, backup).expect("restore exclude file");
    assert!(fixture
        .agent_workflows
        .delete_agent(&agent.id)
        .await
        .expect("resume deletion"));
    assert!(fixture
        .settings
        .pending_deletion(&agent.id)
        .expect("pending")
        .is_none());
    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn create_agent_keeps_committed_agent_when_instruction_projection_fails() {
    let fixture = Fixture::new();
    fixture.workspaces.set_fail(true);
    let agent = fixture
        .agent_workflows
        .create_agent(AgentInput {
            name: "Created during outage".into(),
            acp_command: "echo".into(),
            ..AgentInput::default()
        })
        .await
        .expect("agent creation stays successful after commit");
    assert_eq!(
        fixture
            .settings
            .get_agent(&agent.id)
            .expect("get agent")
            .expect("agent exists")
            .name,
        "Created during outage"
    );
    fixture.workspaces.set_fail(false);
    assert!(fixture
        .instructions
        .sync_all_instructions()
        .await
        .expect("sync recovers")
        .is_empty());
}

#[tokio::test]
async fn update_agent_cleans_previous_layout_before_resync() {
    let fixture = Fixture::new();
    let repo = fixture.project_repo("layout-project");
    let project = fixture
        .create_project(json!({
            "name": "Layout project",
            "repo_path": repo.to_string_lossy(),
        }))
        .expect("project");
    let agent = create_layout_agent(&fixture, "Movable", ".agent/skills").await;
    fixture
        .instructions
        .save_library_item(skill_input("move", "body", vec![project.id.clone()]))
        .await
        .expect("save skill");
    let old_path = skill_path(&repo, ".agent/skills", "move");
    assert!(old_path.exists());

    let new_global = fixture.temp.path().join("global-moved");
    let updated = fixture
        .agent_workflows
        .update_agent(
            &agent.id,
            AgentPatch {
                layout_profile: Some(Some(Fixture::layout_profile(
                    ".agent/other",
                    new_global.to_string_lossy().into_owned(),
                ))),
                ..AgentPatch::default()
            },
        )
        .await
        .expect("update agent")
        .expect("agent");
    assert_ne!(updated.layout_profile, agent.layout_profile);
    assert!(!old_path.exists());
    assert!(skill_path(&repo, ".agent/other", "move").exists());
    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn update_agent_layout_failure_restores_previous_profile_and_retry_moves_files() {
    let fixture = Fixture::new();
    let repo = fixture.project_repo("layout-rollback-project");
    let project = fixture
        .create_project(json!({
            "name": "Layout rollback project",
            "repo_path": repo.to_string_lossy(),
        }))
        .expect("project");
    let agent = create_layout_agent(&fixture, "Movable rollback", ".agent/skills").await;
    fixture
        .instructions
        .save_library_item(skill_input("move", "body", vec![project.id.clone()]))
        .await
        .expect("save skill");
    let old_path = skill_path(&repo, ".agent/skills", "move");
    assert!(old_path.exists());
    let new_global = fixture.temp.path().join("global-moved-rollback");
    let patch = AgentPatch {
        layout_profile: Some(Some(Fixture::layout_profile(
            ".agent/other",
            new_global.to_string_lossy().into_owned(),
        ))),
        ..AgentPatch::default()
    };

    fixture.workspaces.set_fail(true);
    let error = fixture
        .agent_workflows
        .update_agent(&agent.id, patch.clone())
        .await
        .expect_err("layout cleanup failure must fail update");
    assert_eq!(error.status(), 500);
    let stored = fixture
        .settings
        .get_agent(&agent.id)
        .expect("get agent")
        .expect("agent exists");
    assert_eq!(stored.layout_profile, agent.layout_profile);
    assert!(old_path.exists());
    fixture.workspaces.set_fail(false);

    let updated = fixture
        .agent_workflows
        .update_agent(&agent.id, patch)
        .await
        .expect("retry update")
        .expect("agent");
    assert_ne!(updated.layout_profile, agent.layout_profile);
    assert!(!old_path.exists());
    assert!(skill_path(&repo, ".agent/other", "move").exists());
    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn update_agent_use_proxy_conflicts_with_active_work() {
    let fixture = Fixture::new();
    let repo = fixture.project_repo("proxy-project");
    let project = fixture
        .create_project(json!({
            "name": "Proxy project",
            "repo_path": repo.to_string_lossy(),
        }))
        .expect("project");
    let agent = fixture
        .agent_workflows
        .create_agent(AgentInput {
            name: "Proxy agent".into(),
            acp_command: "echo".into(),
            ..AgentInput::default()
        })
        .await
        .expect("create agent");
    let session = fixture
        .agents
        .create_session(session_input(&project.id, &agent.id))
        .expect("session");
    let queued = fixture
        .agents
        .enqueue_prompt(&session.id, "hold")
        .expect("queue");
    let conflict = fixture
        .agent_workflows
        .update_agent(
            &agent.id,
            AgentPatch {
                use_proxy: Some(true),
                ..AgentPatch::default()
            },
        )
        .await
        .expect_err("use_proxy change conflicts with active work");
    assert_eq!(conflict.code(), "conflict");
    assert_eq!(conflict.status(), 409);
    assert!(
        !fixture
            .settings
            .get_agent(&agent.id)
            .expect("get")
            .expect("agent")
            .use_proxy
    );

    fixture
        .agents
        .edit_queued_prompt(&session.id, &queued.id, None)
        .expect("clear queue");
    let updated = fixture
        .agent_workflows
        .update_agent(
            &agent.id,
            AgentPatch {
                use_proxy: Some(true),
                ..AgentPatch::default()
            },
        )
        .await
        .expect("update")
        .expect("agent");
    assert!(updated.use_proxy);
    fixture.agents.shutdown().await.expect("shutdown");
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::new();
    for chunk in input.chunks(3) {
        let bytes = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        encoded.push(TABLE[usize::from(bytes[0] >> 2)] as char);
        encoded.push(TABLE[usize::from(((bytes[0] & 0x03) << 4) | (bytes[1] >> 4))] as char);
        if chunk.len() > 1 {
            encoded.push(TABLE[usize::from(((bytes[1] & 0x0f) << 2) | (bytes[2] >> 6))] as char);
        } else {
            encoded.push('=');
        }
        if chunk.len() > 2 {
            encoded.push(TABLE[usize::from(bytes[2] & 0x3f)] as char);
        } else {
            encoded.push('=');
        }
    }
    encoded
}

async fn connect_through_local_gateway(local_url: &str, target: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let rest = local_url.strip_prefix("http://").expect("http proxy url");
    let (userinfo, host_port) = rest.split_once('@').expect("proxy credentials");
    let (_, token) = userinfo.split_once(':').expect("proxy token");
    let (host, port) = host_port.split_once(':').expect("proxy address");
    let mut stream = tokio::net::TcpStream::connect(format!("{host}:{port}"))
        .await
        .expect("connect to local gateway");
    let auth = base64_encode(format!("plangent:{token}").as_bytes());
    let request = format!(
        "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nProxy-Authorization: Basic {auth}\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write CONNECT");
    let mut buffer = [0_u8; 1024];
    let read = stream.read(&mut buffer).await.expect("read response");
    String::from_utf8_lossy(&buffer[..read]).into_owned()
}

#[tokio::test]
async fn save_agent_proxy_persists_and_reconfigures_gateway() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let fixture = Fixture::new();
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upstream");
    let upstream_address = upstream.local_addr().expect("upstream address");
    let upstream_task = tokio::spawn(async move {
        if let Ok((mut stream, _)) = upstream.accept().await {
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await;
            let _ = stream.flush().await;
        }
    });
    let saved = fixture
        .agent_workflows
        .save_agent_proxy(
            &json!({ "url": format!("http://{upstream_address}") }),
            None,
        )
        .expect("save proxy");
    assert!(saved.connection.is_some());
    let local_url = fixture
        .agents
        .local_proxy_url()
        .await
        .expect("local proxy url");
    let response = connect_through_local_gateway(&local_url, "example.test:443").await;
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "gateway must use the configured upstream: {response}"
    );
    upstream_task.abort();

    let cleared = fixture
        .agent_workflows
        .save_agent_proxy(&json!({ "url": "" }), None)
        .expect("clear proxy");
    assert!(cleared.connection.is_none());
    let response = connect_through_local_gateway(&local_url, "example.test:443").await;
    assert!(
        response.starts_with("HTTP/1.1 502"),
        "gateway must drop the upstream after clearing: {response}"
    );
    fixture.agents.shutdown().await.expect("shutdown");
}
