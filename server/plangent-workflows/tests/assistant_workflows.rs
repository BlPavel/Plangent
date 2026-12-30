//! Integration tests of `AssistantWorkflows` over temporary SQLite, real
//! Level 1 facades, the Assistant domain and instruction file projection.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use plangent_agent_instructions::AgentInstructions;
use plangent_agents::models::CreateSessionInput;
use plangent_agents::repositories::ReviewSessionCleaner;
use plangent_agents::{Agents, AgentsResult};
use plangent_assistant::{
    AgentUpdatePatch, Assistant, CreateAssistantSessionInput, CreateSettingsProposalInput,
    GitSettingsPatch, GroupRepoLinkUpdatePatch, McpConfigProvider, ProjectUpdatePatch,
    QueueOrchestratorSettingsPatch, RoleAgentSettingsPatch, SettingsChangeOp,
    SettingsProposalScope, SettingsProposalStatus, SettingsProposalView, SourceUpdatePatch,
};
use plangent_chat::ports::ContextKeyResolver;
use plangent_chat::{ChatService, ChatServiceConfig};
use plangent_commands::Commands;
use plangent_git::Git;
use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::{SqliteDatabase, SqliteTransaction};
use plangent_platform::secrets::{InMemoryVault, SecretVault};
use plangent_projects::models::{GroupRepoLinkCopyRule, Project, ProjectsResult};
use plangent_projects::repositories::{ActiveTasksCounter, DocsSourceHooks};
use plangent_projects::Projects;
use plangent_settings::models::{
    AgentInput, FeedbackAgentSelection, FeedbackSettingsPatch, FeedbackSettingsScope,
    LayoutProfile, LayoutSlot, LibraryItemType, LibraryScope, MainLayout, PartialGitSettings,
    SaveFeedbackSettingsInput, SaveLibraryItemInput,
};
use plangent_settings::Settings;
use plangent_workflows::{
    ApplySettingsProposalOutcome, AssistantWorkflows, InstructionWorkflows,
    LibraryProposalApplyContext, LibraryProposalBridge, SettingsChangedArea, WorkflowError,
    WorkflowResult, WorkspaceRootsLookup,
};
use serde_json::{json, Value};
use tempfile::TempDir;

struct NoDocsHooks;

impl DocsSourceHooks for NoDocsHooks {
    fn is_sync_running(&self, _project_id: &str) -> ProjectsResult<bool> {
        Ok(false)
    }

    fn validate_config(&self, value: &Value) -> ProjectsResult<Value> {
        Ok(value.clone())
    }
}

struct NoReviewCleaner;

impl ReviewSessionCleaner for NoReviewCleaner {
    fn clear_session_reference(&self, _session_id: &str) -> AgentsResult<()> {
        Ok(())
    }
}

struct NoActiveTasks;

impl ActiveTasksCounter for NoActiveTasks {
    fn count_active_by_project(&self) -> ProjectsResult<HashMap<String, u64>> {
        Ok(HashMap::new())
    }
}

struct NoWorkspaces;

impl WorkspaceRootsLookup for NoWorkspaces {
    fn list_workspace_roots(&self, _project_id: &str) -> WorkflowResult<Vec<PathBuf>> {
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

struct StaticMcp;

impl McpConfigProvider for StaticMcp {
    fn session_mcp_servers(
        &self,
        _session: &plangent_agents::AgentSessionRecord,
        http: bool,
    ) -> Vec<Value> {
        if http {
            vec![json!({"name": "plangent", "type": "http", "url": "http://127.0.0.1:3001/mcp"})]
        } else {
            vec![json!({"name": "plangent", "type": "stdio"})]
        }
    }
}

struct SimpleResolver;

impl ContextKeyResolver for SimpleResolver {
    fn resolve_context_key(&self, session: &plangent_agents::AgentSessionRecord) -> String {
        session
            .metadata
            .get("context_key")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| session.role.clone())
    }
}

fn mock_script() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("server directory")
        .join("plangent-agents")
        .join("tests")
        .join("support")
        .join("mock_acp_agent.cjs")
        .to_string_lossy()
        .into_owned()
}

fn help_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repository root")
        .join("help")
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

fn layout_profile(skills_dir: &str, global_root: &Path) -> LayoutProfile {
    LayoutProfile {
        skills: Some(LayoutSlot {
            dir: skills_dir.to_string(),
            global: global_root.join("skills").to_string_lossy().into_owned(),
            file: "plangent-<slug>/SKILL.md".to_string(),
            as_skill: false,
            as_merged: false,
        }),
        commands: None,
        main: Some(MainLayout {
            file: "AGENTS.md".to_string(),
            global: global_root.join("AGENTS.md").to_string_lossy().into_owned(),
        }),
    }
}

struct Fixture {
    _temp: TempDir,
    projects: Arc<Projects>,
    settings: Arc<Settings>,
    agents: Arc<Agents>,
    instructions: Arc<InstructionWorkflows>,
    assistant: Arc<Assistant>,
    workflows: Arc<AssistantWorkflows>,
    session_id: String,
    agent_id: String,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let data_dir = temp.path().join("data");
        fs::create_dir_all(&data_dir).expect("data dir");
        let db = SqliteDatabase::open_in_memory().expect("open database");
        Integrations::init_sqlite_schema(&db).expect("integrations schema");
        Settings::init_sqlite_schema(&db).expect("settings schema");
        Projects::init_sqlite_schema(&db).expect("projects schema");
        plangent_agents::repositories::sqlite::init_sqlite_schema(&db).expect("agents schema");
        Assistant::init_sqlite_schema(&db).expect("assistant schema");

        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::new());
        let integrations =
            Arc::new(Integrations::with_sqlite(db.clone(), vault.clone()).expect("integrations"));
        let projects = Arc::new(Projects::with_sqlite(
            db.clone(),
            integrations,
            Git::default(),
            Arc::new(NoActiveTasks),
            data_dir.clone(),
        ));
        let settings = Arc::new(Settings::with_sqlite(db.clone(), vault, projects.clone()));
        let agents = Arc::new(Agents::with_sqlite(
            db.clone(),
            settings.clone(),
            Arc::new(NoReviewCleaner),
            None,
            BTreeMap::new(),
            data_dir.clone(),
        ));
        let instructions = Arc::new(InstructionWorkflows::new(
            db.clone(),
            settings.clone(),
            projects.clone(),
            Arc::new(AgentInstructions::new(Git::default())),
            Arc::new(NoWorkspaces),
            Arc::new(NoProposalBridge),
        ));
        let chat = Arc::new(ChatService::new(
            agents.clone(),
            Arc::new(Commands::new()),
            settings.clone(),
            projects.clone(),
            Arc::new(SimpleResolver),
            ChatServiceConfig {
                client_version: "1.0.0".to_string(),
                native_tool_hook_url: "http://127.0.0.1:3001/mcp/native-tool".to_string(),
                native_tool_bearer_token: "a".repeat(64),
            },
        ));
        let assistant = Arc::new(Assistant::with_sqlite(
            db.clone(),
            chat.clone(),
            settings.clone(),
            projects.clone(),
            help_dir(),
            data_dir.join("assistant"),
        ));
        let context = assistant.chat_context(Arc::new(StaticMcp));
        chat.register_context(context).expect("register context");
        agents.configure_host_callbacks(chat.agent_bridge());

        let agent = settings
            .create_agent(AgentInput {
                name: "Verified Agent".to_string(),
                acp_command: "node".to_string(),
                acp_args: vec![mock_script(), "claude-agent-acp".to_string()],
                command: "node".to_string(),
                model: "mock".to_string(),
                active: Some(true),
                ..AgentInput::default()
            })
            .expect("verified agent");
        let session = assistant
            .create_session(CreateAssistantSessionInput {
                agent_id: agent.id.clone(),
                model: Some("mock".to_string()),
                title: Some("Помощник".to_string()),
                ..CreateAssistantSessionInput::default()
            })
            .expect("assistant session");
        let workflows = Arc::new(AssistantWorkflows::new(
            db.clone(),
            assistant.clone(),
            settings.clone(),
            projects.clone(),
            agents.clone(),
            instructions.clone(),
        ));
        Self {
            _temp: temp,
            projects,
            settings,
            agents,
            instructions,
            assistant,
            workflows,
            session_id: session.id,
            agent_id: agent.id,
        }
    }

    fn folder(&self, name: &str) -> PathBuf {
        let path = self._temp.path().join("folders").join(name);
        fs::create_dir_all(&path).expect("folder");
        path
    }

    fn create_project(&self, input: Value) -> Project {
        plangent_projects::unchecked::create_project(
            &self.projects,
            &input,
            &json!({}),
            &NoDocsHooks,
        )
        .expect("create project")
    }

    fn create_project_with_git(&self, input: Value, git_settings: Value) -> Project {
        plangent_projects::unchecked::create_project(
            &self.projects,
            &input,
            &git_settings,
            &NoDocsHooks,
        )
        .expect("create project")
    }

    fn create_group(&self, name: &str) -> Project {
        self.create_project(json!({ "kind": "group", "name": name }))
    }

    fn proposal(
        &self,
        scope: SettingsProposalScope,
        target_id: Option<&str>,
        operations: Vec<SettingsChangeOp>,
    ) -> SettingsProposalView {
        self.assistant
            .create_proposal(
                &self.session_id,
                CreateSettingsProposalInput {
                    scope,
                    target_id: target_id.map(str::to_string),
                    explanation: "Изменение настроек".to_string(),
                    operations,
                },
            )
            .expect("create proposal")
    }

    async fn apply(&self, proposal_id: &str) -> WorkflowResult<ApplySettingsProposalOutcome> {
        self.workflows
            .apply_settings_proposal(proposal_id, &NoDocsHooks)
            .await
    }

    async fn apply_applied(
        &self,
        proposal_id: &str,
    ) -> (SettingsProposalView, Vec<SettingsChangedArea>) {
        match self.apply(proposal_id).await.expect("apply proposal") {
            ApplySettingsProposalOutcome::Applied {
                proposal,
                changed_areas,
                ..
            } => (proposal, changed_areas),
            other => panic!("expected applied outcome, got {other:?}"),
        }
    }

    fn global_git_settings(&self) -> PartialGitSettings {
        self.settings
            .global_git_settings()
            .expect("global git settings")
    }

    fn create_layout_agent(&self, name: &str, global: &Path) -> plangent_settings::AgentRecord {
        self.settings
            .create_agent(AgentInput {
                name: name.to_string(),
                acp_command: "echo".to_string(),
                layout_profile: Some(layout_profile(".agent/skills", global)),
                active: Some(true),
                ..AgentInput::default()
            })
            .expect("layout agent")
    }
}

#[tokio::test]
async fn applies_app_setting_global_git_roles_queue_and_feedback_operations() {
    let fixture = Fixture::new();

    let app = fixture.proposal(
        SettingsProposalScope::Global,
        None,
        vec![SettingsChangeOp::AppSetting {
            key: "command_slots".to_string(),
            value: "4".to_string(),
        }],
    );
    let (view, areas) = fixture.apply_applied(&app.id).await;
    assert_eq!(view.status, SettingsProposalStatus::Applied);
    assert!(areas.contains(&SettingsChangedArea::AppSettings));
    assert_eq!(
        fixture
            .settings
            .read_setting("command_slots")
            .expect("read setting")
            .value,
        "4"
    );

    fixture
        .settings
        .save_global_git_settings(&json!({
            "auto_review": true,
            "commit_pattern": "^T:",
            "git_agent_id": fixture.agent_id,
            "base_branch": "main"
        }))
        .expect("seed global git settings");

    let global_git = fixture.proposal(
        SettingsProposalScope::Global,
        None,
        vec![SettingsChangeOp::GlobalGitSettings {
            patch: Some(GitSettingsPatch(PartialGitSettings {
                mr_squash: Some(true),
                ..PartialGitSettings::default()
            })),
            reset: vec!["auto_review".to_string()],
        }],
    );
    let (_, areas) = fixture.apply_applied(&global_git.id).await;
    assert!(areas.contains(&SettingsChangedArea::GitSettings));
    let stored = fixture.global_git_settings();
    assert_eq!(stored.auto_review, None);
    assert_eq!(stored.mr_squash, Some(true));
    assert_eq!(stored.commit_pattern.as_deref(), Some("^T:"));
    assert_eq!(
        stored.git_agent_id.as_deref(),
        Some(fixture.agent_id.as_str())
    );
    assert_eq!(stored.base_branch.as_deref(), Some("main"));

    let roles = fixture.proposal(
        SettingsProposalScope::Global,
        None,
        vec![SettingsChangeOp::RoleAgentsUpdate {
            patch: Some(RoleAgentSettingsPatch {
                git_agent_model: Some("role-model".to_string()),
                ..RoleAgentSettingsPatch::default()
            }),
            reset: vec!["git_agent_id".to_string()],
        }],
    );
    let (_, areas) = fixture.apply_applied(&roles.id).await;
    assert!(areas.contains(&SettingsChangedArea::Roles));
    let stored = fixture.global_git_settings();
    assert_eq!(stored.git_agent_id, None);
    assert_eq!(stored.git_agent_model.as_deref(), Some("role-model"));
    assert_eq!(stored.commit_pattern.as_deref(), Some("^T:"));
    assert_eq!(stored.mr_squash, Some(true));

    let queue = fixture.proposal(
        SettingsProposalScope::Global,
        None,
        vec![SettingsChangeOp::QueueOrchestratorUpdate {
            patch: Some(QueueOrchestratorSettingsPatch {
                orchestrator_enabled: Some(true),
                queue_agent_id: Some(fixture.agent_id.clone()),
                ..QueueOrchestratorSettingsPatch::default()
            }),
            reset: Vec::new(),
        }],
    );
    let (_, areas) = fixture.apply_applied(&queue.id).await;
    assert!(areas.contains(&SettingsChangedArea::Queue));
    let stored = fixture.global_git_settings();
    assert_eq!(stored.orchestrator_enabled, Some(true));
    assert_eq!(
        stored.queue_agent_id.as_deref(),
        Some(fixture.agent_id.as_str())
    );
    assert_eq!(stored.git_agent_model.as_deref(), Some("role-model"));

    fixture
        .settings
        .save_feedback_settings(
            FeedbackSettingsScope::Global,
            None,
            SaveFeedbackSettingsInput {
                settings: Some(FeedbackSettingsPatch {
                    raw_buffer_days: Some(12),
                    ..FeedbackSettingsPatch::default()
                }),
                reset: Vec::new(),
            },
        )
        .expect("seed feedback settings");

    let feedback = fixture.proposal(
        SettingsProposalScope::Global,
        None,
        vec![SettingsChangeOp::FeedbackSettingsUpdate {
            settings: Some(FeedbackSettingsPatch {
                capture_enabled: Some(false),
                min_sample_tasks: Some(9),
                extractor_agent: Some(Some(FeedbackAgentSelection {
                    agent_id: fixture.agent_id.clone(),
                    model: None,
                    effort: None,
                })),
                ..FeedbackSettingsPatch::default()
            }),
            reset: vec!["raw_buffer_days".to_string()],
        }],
    );
    let (_, areas) = fixture.apply_applied(&feedback.id).await;
    assert!(areas.contains(&SettingsChangedArea::Feedback));
    let state = fixture
        .settings
        .get_feedback_settings(FeedbackSettingsScope::Global, None)
        .expect("feedback settings");
    assert!(!state.values.capture_enabled);
    assert_eq!(state.values.min_sample_tasks, 9);
    assert_eq!(state.values.raw_buffer_days, 7);
    assert_eq!(
        state
            .values
            .extractor_agent
            .as_ref()
            .map(|a| a.agent_id.as_str()),
        Some(fixture.agent_id.as_str())
    );
    assert_eq!(state.own.raw_buffer_days, None);
}

#[tokio::test]
async fn applies_project_update_preserving_config_and_git_settings() {
    let fixture = Fixture::new();
    let repo = fixture.folder("partial-project");
    let project = fixture.create_project_with_git(
        json!({
            "name": "Project One",
            "key": "project-one",
            "repo_path": repo.to_string_lossy(),
            "description": "before",
            "config": {
                "source_type": "folder",
                "custom": "kept",
                "extra_env": {
                    "API_KEY": "secret-key",
                    "PLAIN": "old",
                    "REMOVE": "gone"
                }
            }
        }),
        json!({
            "auto_review": true,
            "base_branch": "main",
            "git_agent_id": fixture.agent_id,
            "commit_pattern": "^T:"
        }),
    );

    let mut extra_env = BTreeMap::new();
    extra_env.insert("PLAIN".to_string(), Some("new".to_string()));
    extra_env.insert("REMOVE".to_string(), None);
    extra_env.insert("NEW".to_string(), Some("added".to_string()));
    let proposal = fixture.proposal(
        SettingsProposalScope::Project,
        Some(&project.id),
        vec![SettingsChangeOp::ProjectUpdate {
            patch: ProjectUpdatePatch {
                name: Some("Renamed".to_string()),
                description: Some("after".to_string()),
                extra_env: Some(extra_env),
                git_settings: Some(GitSettingsPatch(PartialGitSettings {
                    mr_squash: Some(true),
                    ..PartialGitSettings::default()
                })),
                git_settings_reset: vec!["base_branch".to_string()],
                ..ProjectUpdatePatch::default()
            },
        }],
    );
    let (view, areas) = fixture.apply_applied(&proposal.id).await;
    assert_eq!(view.status, SettingsProposalStatus::Applied);
    assert!(areas.contains(&SettingsChangedArea::Projects));
    assert!(areas.contains(&SettingsChangedArea::GitSettings));

    let updated = fixture
        .projects
        .get_project(&project.id)
        .expect("get project")
        .expect("project exists");
    assert_eq!(updated.name, "Renamed");
    assert_eq!(updated.description, "after");
    assert_eq!(updated.key.as_deref(), Some("project-one"));
    assert_eq!(updated.config["source_type"], json!("folder"));
    assert_eq!(updated.config["custom"], json!("kept"));
    assert_eq!(updated.config["extra_env"]["API_KEY"], json!("secret-key"));
    assert_eq!(updated.config["extra_env"]["PLAIN"], json!("new"));
    assert_eq!(updated.config["extra_env"]["NEW"], json!("added"));
    assert!(updated.config["extra_env"].get("REMOVE").is_none());

    let git = Settings::parse_stored_git_settings(&updated.git_settings);
    assert_eq!(git.auto_review, Some(true));
    assert_eq!(git.commit_pattern.as_deref(), Some("^T:"));
    assert_eq!(git.git_agent_id.as_deref(), Some(fixture.agent_id.as_str()));
    assert_eq!(git.mr_squash, Some(true));
    assert_eq!(git.base_branch, None);

    let serialized = serde_json::to_value(&view).expect("serialize view");
    assert_eq!(serialized["status"], json!("applied"));
}

#[tokio::test]
async fn applies_group_updates_and_repo_link_operations() {
    let fixture = Fixture::new();
    let group = fixture.create_group("Links group");
    let first = fixture.create_project(json!({
        "name": "First",
        "key": "first",
        "group_id": group.id,
        "repo_path": fixture.folder("first").to_string_lossy(),
    }));
    let second = fixture.create_project(json!({
        "name": "Second",
        "key": "second",
        "group_id": group.id,
        "repo_path": fixture.folder("second").to_string_lossy(),
    }));

    let group_update = fixture.proposal(
        SettingsProposalScope::Group,
        Some(&group.id),
        vec![SettingsChangeOp::ProjectUpdate {
            patch: ProjectUpdatePatch {
                description: Some("Group description".to_string()),
                ..ProjectUpdatePatch::default()
            },
        }],
    );
    let (_, areas) = fixture.apply_applied(&group_update.id).await;
    assert!(areas.contains(&SettingsChangedArea::Projects));
    let updated_group = fixture
        .projects
        .get_project(&group.id)
        .expect("get group")
        .expect("group exists");
    assert_eq!(updated_group.description, "Group description");
    let readme = fs::read_to_string(Path::new(&updated_group.repo_path).join("README.md"))
        .expect("group README");
    assert!(readme.contains("Group description"));

    let create = fixture.proposal(
        SettingsProposalScope::Group,
        Some(&group.id),
        vec![SettingsChangeOp::GroupRepoLinkCreate {
            upstream_project_id: first.id.clone(),
            target_project_id: second.id.clone(),
            position: Some(2),
            copy_files: Some(vec![GroupRepoLinkCopyRule {
                from: "src".to_string(),
                to: "dst".to_string(),
                cleanup: None,
            }]),
            after_complete: Some("after".to_string()),
            before_start: Some("before".to_string()),
            before_finish: Some("finish".to_string()),
        }],
    );
    let (_, areas) = fixture.apply_applied(&create.id).await;
    assert!(areas.contains(&SettingsChangedArea::RepoLinks));
    let links = fixture
        .projects
        .list_group_repo_links(&group.id)
        .expect("links");
    assert_eq!(links.len(), 1);
    let link = links[0].clone();
    assert_eq!(link.upstream_project_id, first.id);
    assert_eq!(link.target_project_id, second.id);
    assert_eq!(link.position, 2);
    assert_eq!(link.copy_files.len(), 1);
    assert_eq!(link.after_complete, "after");
    assert_eq!(link.before_start, "before");
    assert_eq!(link.before_finish, "finish");

    let update = fixture.proposal(
        SettingsProposalScope::Group,
        Some(&group.id),
        vec![SettingsChangeOp::GroupRepoLinkUpdate {
            link_id: link.id.clone(),
            patch: GroupRepoLinkUpdatePatch {
                position: Some(5),
                after_complete: Some("after-updated".to_string()),
                ..GroupRepoLinkUpdatePatch::default()
            },
        }],
    );
    let (_, areas) = fixture.apply_applied(&update.id).await;
    assert!(areas.contains(&SettingsChangedArea::RepoLinks));
    let updated = fixture
        .projects
        .list_group_repo_links(&group.id)
        .expect("links")
        .into_iter()
        .next()
        .expect("link");
    assert_eq!(updated.position, 5);
    assert_eq!(updated.after_complete, "after-updated");
    assert_eq!(updated.before_start, "before");
    assert_eq!(updated.copy_files.len(), 1);

    let delete = fixture.proposal(
        SettingsProposalScope::Group,
        Some(&group.id),
        vec![SettingsChangeOp::GroupRepoLinkDelete {
            link_id: link.id.clone(),
        }],
    );
    let (_, areas) = fixture.apply_applied(&delete.id).await;
    assert!(areas.contains(&SettingsChangedArea::RepoLinks));
    assert!(fixture
        .projects
        .list_group_repo_links(&group.id)
        .expect("links")
        .is_empty());
}

#[tokio::test]
async fn applies_source_and_agent_updates() {
    let fixture = Fixture::new();
    let source = fixture.create_project(json!({
        "kind": "source",
        "name": "Source",
        "key": "docs",
        "repo_path": fixture.folder("source").to_string_lossy(),
    }));
    let source_update = fixture.proposal(
        SettingsProposalScope::Source,
        Some(&source.id),
        vec![SettingsChangeOp::SourceUpdate {
            patch: SourceUpdatePatch {
                name: Some("Renamed source".to_string()),
                key: Some(Some("docs-new".to_string())),
                description: Some("Source description".to_string()),
                ..SourceUpdatePatch::default()
            },
        }],
    );
    let (_, areas) = fixture.apply_applied(&source_update.id).await;
    assert!(areas.contains(&SettingsChangedArea::Sources));
    let updated_source = fixture
        .projects
        .get_project(&source.id)
        .expect("get source")
        .expect("source exists");
    assert_eq!(updated_source.name, "Renamed source");
    assert_eq!(updated_source.key.as_deref(), Some("docs-new"));
    assert_eq!(updated_source.description, "Source description");

    let agent_update = fixture.proposal(
        SettingsProposalScope::Agent,
        Some(&fixture.agent_id),
        vec![SettingsChangeOp::AgentUpdate {
            patch: AgentUpdatePatch {
                name: Some("Renamed Agent".to_string()),
                model: Some("new-model".to_string()),
                reasoning_effort: Some("low".to_string()),
                ..AgentUpdatePatch::default()
            },
        }],
    );
    let (_, areas) = fixture.apply_applied(&agent_update.id).await;
    assert!(areas.contains(&SettingsChangedArea::Agents));
    let updated_agent = fixture
        .settings
        .get_agent(&fixture.agent_id)
        .expect("get agent")
        .expect("agent exists");
    assert_eq!(updated_agent.name, "Renamed Agent");
    assert_eq!(updated_agent.model, "new-model");
    assert_eq!(updated_agent.reasoning_effort, "low");
}

#[tokio::test]
async fn marks_proposal_stale_when_target_changes_manually() {
    let fixture = Fixture::new();
    let project = fixture.create_project(json!({
        "name": "Stale project",
        "key": "stale-project",
        "repo_path": fixture.folder("stale-project").to_string_lossy(),
        "description": "before",
    }));
    let proposal = fixture.proposal(
        SettingsProposalScope::Project,
        Some(&project.id),
        vec![SettingsChangeOp::ProjectUpdate {
            patch: ProjectUpdatePatch {
                description: Some("from proposal".to_string()),
                ..ProjectUpdatePatch::default()
            },
        }],
    );
    plangent_projects::unchecked::update_project(
        &fixture.projects,
        &project.id,
        &json!({ "description": "manual" }),
        None,
        &NoDocsHooks,
    )
    .expect("manual update")
    .expect("project exists");

    match fixture.apply(&proposal.id).await.expect("apply stale") {
        ApplySettingsProposalOutcome::Stale { proposal, reason } => {
            assert_eq!(proposal.status, SettingsProposalStatus::Stale);
            assert!(!reason.is_empty());
        }
        other => panic!("expected stale outcome, got {other:?}"),
    }
    let stored = fixture
        .assistant
        .get_proposal(&proposal.id)
        .expect("stored proposal");
    assert_eq!(stored.status, SettingsProposalStatus::Stale);
    assert!(stored.stale_reason.is_some());
    let project_after = fixture
        .projects
        .get_project(&project.id)
        .expect("get project")
        .expect("project exists");
    assert_eq!(project_after.description, "manual");
}

#[tokio::test]
async fn rejects_repeated_apply_with_conflict() {
    let fixture = Fixture::new();
    let proposal = fixture.proposal(
        SettingsProposalScope::Global,
        None,
        vec![SettingsChangeOp::AppSetting {
            key: "command_slots".to_string(),
            value: "3".to_string(),
        }],
    );
    fixture.apply_applied(&proposal.id).await;
    let error = fixture
        .apply(&proposal.id)
        .await
        .expect_err("second apply must conflict");
    assert!(matches!(error, WorkflowError::Conflict { .. }));
    assert_eq!(error.code(), "conflict");
    assert_eq!(error.status(), 409);
    assert_eq!(
        fixture
            .settings
            .read_setting("command_slots")
            .expect("read setting")
            .value,
        "3"
    );
}

#[tokio::test]
async fn agent_use_proxy_change_conflicts_with_active_turn() {
    let fixture = Fixture::new();
    let agent = fixture
        .settings
        .create_agent(AgentInput {
            name: "Proxy agent".to_string(),
            acp_command: "echo".to_string(),
            active: Some(true),
            ..AgentInput::default()
        })
        .expect("create proxy agent");
    let session = fixture
        .agents
        .create_session(CreateSessionInput {
            project_id: None,
            task_id: None,
            step_ids: Vec::new(),
            role: "chat".to_string(),
            agent_id: agent.id.clone(),
            model: String::new(),
            title: None,
            policy: "ask".to_string(),
            metadata: Value::Null,
        })
        .expect("session");
    let queued = fixture
        .agents
        .enqueue_prompt(&session.id, "hold")
        .expect("queue prompt");
    let proposal = fixture.proposal(
        SettingsProposalScope::Agent,
        Some(&agent.id),
        vec![SettingsChangeOp::AgentUpdate {
            patch: AgentUpdatePatch {
                use_proxy: Some(true),
                ..AgentUpdatePatch::default()
            },
        }],
    );
    let error = fixture
        .apply(&proposal.id)
        .await
        .expect_err("active turn blocks proxy change");
    assert!(matches!(error, WorkflowError::Conflict { .. }));
    assert_eq!(error.status(), 409);
    assert!(
        !fixture
            .settings
            .get_agent(&agent.id)
            .expect("get agent")
            .expect("agent exists")
            .use_proxy
    );
    assert_eq!(
        fixture
            .assistant
            .get_proposal(&proposal.id)
            .expect("proposal")
            .status,
        SettingsProposalStatus::Pending
    );

    fixture
        .agents
        .edit_queued_prompt(&session.id, &queued.id, None)
        .expect("clear queue");
    let (_, areas) = fixture.apply_applied(&proposal.id).await;
    assert!(areas.contains(&SettingsChangedArea::Agents));
    assert!(
        fixture
            .settings
            .get_agent(&agent.id)
            .expect("get agent")
            .expect("agent exists")
            .use_proxy
    );
    fixture.agents.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn regroup_syncs_instruction_files_and_refreshes_group_readmes() {
    let fixture = Fixture::new();
    let old_group = fixture.create_group("Old group");
    let new_group = fixture.create_group("New group");
    let repo = fixture.folder("regroup-project");
    init_repo(&repo);
    let project = fixture.create_project(json!({
        "name": "Regroup project",
        "key": "regroup-project",
        "group_id": old_group.id,
        "repo_path": repo.to_string_lossy(),
    }));
    let global = fixture._temp.path().join("global-regroup");
    fixture.create_layout_agent("Regroup agent", &global);
    fixture
        .instructions
        .save_library_item(skill_input(
            "old-skill",
            "old body",
            vec![old_group.id.clone()],
        ))
        .await
        .expect("save old skill");
    fixture
        .instructions
        .save_library_item(skill_input(
            "new-skill",
            "new body",
            vec![new_group.id.clone()],
        ))
        .await
        .expect("save new skill");
    assert!(skill_path(&repo, ".agent/skills", "old-skill").exists());
    assert!(!skill_path(&repo, ".agent/skills", "new-skill").exists());
    let old_readme_path = Path::new(&old_group.repo_path).join("README.md");
    let new_readme_path = Path::new(&new_group.repo_path).join("README.md");
    assert!(fs::read_to_string(&old_readme_path)
        .expect("old README")
        .contains("Regroup project"));
    assert!(fs::read_to_string(&new_readme_path)
        .expect("new README")
        .contains("в группе пока нет проектов"));

    let proposal = fixture.proposal(
        SettingsProposalScope::Project,
        Some(&project.id),
        vec![SettingsChangeOp::ProjectUpdate {
            patch: ProjectUpdatePatch {
                group_id: Some(Some(new_group.id.clone())),
                ..ProjectUpdatePatch::default()
            },
        }],
    );
    let (view, areas) = fixture.apply_applied(&proposal.id).await;
    assert_eq!(view.status, SettingsProposalStatus::Applied);
    assert!(areas.contains(&SettingsChangedArea::Projects));

    let updated = fixture
        .projects
        .get_project(&project.id)
        .expect("get project")
        .expect("project exists");
    assert_eq!(updated.group_id.as_deref(), Some(new_group.id.as_str()));
    assert!(!skill_path(&repo, ".agent/skills", "old-skill").exists());
    assert!(skill_path(&repo, ".agent/skills", "new-skill").exists());
    let old_readme = fs::read_to_string(&old_readme_path).expect("old README");
    assert!(!old_readme.contains("Regroup project"));
    let new_readme = fs::read_to_string(&new_readme_path).expect("new README");
    assert!(new_readme.contains("Regroup project"));
    assert!(new_readme.contains("@regroup-project"));
    let exclude =
        fs::read_to_string(repo.join(".git").join("info").join("exclude")).expect("exclude file");
    assert!(exclude.contains(".agent/skills/plangent-*"));
}

#[tokio::test]
async fn failed_instruction_write_rolls_back_database_and_files() {
    let fixture = Fixture::new();
    let old_group = fixture.create_group("Rollback old");
    let new_group = fixture.create_group("Rollback new");
    let repo = fixture.folder("rollback-project");
    let project = fixture.create_project(json!({
        "name": "Rollback project",
        "key": "rollback-project",
        "group_id": old_group.id,
        "repo_path": repo.to_string_lossy(),
        "description": "before",
    }));
    let global = fixture._temp.path().join("global-rollback");
    fixture.create_layout_agent("Rollback agent", &global);
    fixture
        .instructions
        .save_library_item(skill_input(
            "old-skill",
            "old body",
            vec![old_group.id.clone()],
        ))
        .await
        .expect("save old skill");
    fixture
        .instructions
        .save_library_item(skill_input(
            "new-skill",
            "new body",
            vec![new_group.id.clone()],
        ))
        .await
        .expect("save new skill");
    let old_path = skill_path(&repo, ".agent/skills", "old-skill");
    let new_path = skill_path(&repo, ".agent/skills", "new-skill");
    assert!(old_path.exists());
    let blocker = repo
        .join(".agent")
        .join("skills")
        .join("plangent-new-skill");
    fs::write(&blocker, "not a directory").expect("blocker");

    let proposal = fixture.proposal(
        SettingsProposalScope::Project,
        Some(&project.id),
        vec![SettingsChangeOp::ProjectUpdate {
            patch: ProjectUpdatePatch {
                description: Some("after".to_string()),
                group_id: Some(Some(new_group.id.clone())),
                ..ProjectUpdatePatch::default()
            },
        }],
    );
    let error = fixture
        .apply(&proposal.id)
        .await
        .expect_err("instruction write failure must abort apply");
    assert_eq!(error.status(), 500);
    let stored = fixture
        .projects
        .get_project(&project.id)
        .expect("get project")
        .expect("project exists");
    assert_eq!(stored.group_id.as_deref(), Some(old_group.id.as_str()));
    assert_eq!(stored.description, "before");
    assert!(old_path.exists());
    assert_eq!(
        fs::read_to_string(&old_path).expect("old skill content"),
        "---\nname: old-skill\ndescription: Skill desc\n---\n\nold body"
    );
    assert!(!new_path.exists());
    assert_eq!(
        fixture
            .assistant
            .get_proposal(&proposal.id)
            .expect("proposal")
            .status,
        SettingsProposalStatus::Pending
    );

    fs::remove_file(&blocker).expect("remove blocker");
    let (_, areas) = fixture.apply_applied(&proposal.id).await;
    assert!(areas.contains(&SettingsChangedArea::Projects));
    let updated = fixture
        .projects
        .get_project(&project.id)
        .expect("get project")
        .expect("project exists");
    assert_eq!(updated.group_id.as_deref(), Some(new_group.id.as_str()));
    assert_eq!(updated.description, "after");
    assert!(!old_path.exists());
    assert!(new_path.exists());
}
