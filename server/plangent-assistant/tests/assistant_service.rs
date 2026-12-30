//! Integration tests of `plangent-assistant` over temporary SQLite and the
//! real Level 1 facades (`Settings`, `Projects`, `Agents`, `ChatService`).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use plangent_agents::repositories::sqlite::{
    init_sqlite_schema as init_agents_schema, SqliteAgentSessionsRepository,
};
use plangent_agents::test_support::MockReviewSessionCleaner;
use plangent_agents::{Agents, AgentsConfig};
use plangent_assistant::models::{AgentUpdatePatch, ProjectUpdatePatch, SourceUpdatePatch};
use plangent_assistant::{
    Assistant, AssistantError, AssistantResult, CreateAssistantSessionInput,
    CreateSettingsProposalInput, GitSettingsPatch, GroupRepoLinkUpdatePatch, ProposalFreshness,
    QueueOrchestratorSettingsPatch, RoleAgentSettingsPatch, SettingsChangeOp,
    SettingsProposalScope, SettingsProposalStatus,
};
use plangent_chat::models::{
    ChatProfile, DiscussionMode, FileAccessMode, PolicyMode, TurnContextRequest,
};
use plangent_chat::ports::{ChatContext, ContextKeyResolver};
use plangent_chat::{ChatService, ChatServiceConfig};
use plangent_commands::Commands;
use plangent_git::Git;
use plangent_integrations::repositories::sqlite::init_sqlite_schema as init_integrations_schema;
use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::{SqliteDatabase, SqliteTransaction};
use plangent_platform::db::{DbError, DbResult};
use plangent_platform::secrets::InMemoryVault;
use plangent_projects::models::{GroupRepoLinkInput, ProjectKind, ProjectsResult, SourceType};
use plangent_projects::repositories::sqlite::{
    init_sqlite_schema as init_projects_schema, SqliteProjectsRepository,
};
use plangent_projects::repositories::{ActiveTasksCounter, NewProjectRecord, ProjectsRepository};
use plangent_projects::Projects;
use plangent_settings::models::{
    AgentInput, FeedbackSettingsPatch, PartialGitSettings, RestrictionAction, RestrictionMatchMode,
    RestrictionRuleInput, RestrictionRuleKind, RestrictionScope,
};
use plangent_settings::repositories::sqlite::{
    init_sqlite_schema as init_settings_schema, SqliteSettingsRepository,
};
use plangent_settings::Settings;
use serde_json::{json, Value};

struct NoTasks;

impl ActiveTasksCounter for NoTasks {
    fn count_active_by_project(&self) -> ProjectsResult<HashMap<String, u64>> {
        Ok(HashMap::new())
    }
}

struct StaticMcp;

impl plangent_assistant::McpConfigProvider for StaticMcp {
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

struct Fixture {
    _temp: tempfile::TempDir,
    db: SqliteDatabase,
    settings: Arc<Settings>,
    projects: Arc<Projects>,
    settings_repo: Arc<SqliteSettingsRepository>,
    projects_repo: Arc<SqliteProjectsRepository>,
    assistant: Arc<Assistant>,
    context: Arc<dyn ChatContext>,
    assistant_work_dir: PathBuf,
    agent_id: String,
    custom_agent_id: String,
    session_id: String,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path().to_path_buf();
        let data_dir = root.join("data");
        std::fs::create_dir_all(&data_dir).expect("data dir");

        let db = SqliteDatabase::open_in_memory().expect("open db");
        init_projects_schema(&db).expect("projects schema");
        init_settings_schema(&db).expect("settings schema");
        init_agents_schema(&db).expect("agents schema");
        init_integrations_schema(&db).expect("integrations schema");
        Assistant::init_sqlite_schema(&db).expect("assistant schema");

        let integrations = Arc::new(
            Integrations::with_sqlite(db.clone(), Arc::new(InMemoryVault::new()))
                .expect("integrations"),
        );
        let projects_repo = Arc::new(SqliteProjectsRepository::new(db.clone()));
        let projects = Arc::new(Projects::new(
            projects_repo.clone(),
            integrations,
            Git::default(),
            Arc::new(NoTasks),
            data_dir.clone(),
        ));
        let settings_repo = Arc::new(SqliteSettingsRepository::new(db.clone()));
        let settings = Arc::new(Settings::with_sqlite(
            db.clone(),
            Arc::new(InMemoryVault::new()),
            projects.clone(),
        ));
        let agents = Arc::new(Agents::new(AgentsConfig {
            repository: Arc::new(SqliteAgentSessionsRepository::new(db.clone())),
            settings: settings.clone(),
            review_cleaner: Arc::new(MockReviewSessionCleaner::new()),
            callbacks: None,
            base_env: std::env::vars().collect(),
            data_dir: data_dir.clone(),
        }));
        let config = ChatServiceConfig {
            client_version: "1.0.0".to_string(),
            native_tool_hook_url: "http://127.0.0.1:3001/mcp/native-tool".to_string(),
            native_tool_bearer_token: "a".repeat(64),
        };
        let service = Arc::new(ChatService::new(
            agents.clone(),
            Arc::new(Commands::new()),
            settings.clone(),
            projects.clone(),
            Arc::new(SimpleResolver),
            config,
        ));
        let assistant_work_dir = data_dir.join("assistant");
        let assistant = Arc::new(Assistant::with_sqlite(
            db.clone(),
            service.clone(),
            settings.clone(),
            projects.clone(),
            help_dir(),
            assistant_work_dir.clone(),
        ));
        let context = assistant.chat_context(Arc::new(StaticMcp));
        service
            .register_context(context.clone())
            .expect("register assistant context");
        agents.configure_host_callbacks(service.agent_bridge());

        let mut env = BTreeMap::new();
        env.insert("OPENAI_API_KEY".to_string(), "sk-secret-value".to_string());
        env.insert("PLAIN_ENV".to_string(), "visible-env".to_string());
        let verified = settings
            .create_agent(AgentInput {
                name: "Verified Agent".to_string(),
                acp_command: "node".to_string(),
                acp_args: vec![mock_script(), "claude-agent-acp".to_string()],
                env: env.clone(),
                command: "node".to_string(),
                model: "mock".to_string(),
                active: Some(true),
                ..AgentInput::default()
            })
            .expect("verified agent");
        let custom = settings
            .create_agent(AgentInput {
                name: "Custom Agent".to_string(),
                acp_command: "node".to_string(),
                acp_args: vec![mock_script()],
                command: "node".to_string(),
                model: "mock".to_string(),
                active: Some(true),
                ..AgentInput::default()
            })
            .expect("custom agent");

        let fixture = Self {
            agent_id: verified.id,
            custom_agent_id: custom.id,
            db,
            settings,
            projects,
            settings_repo,
            projects_repo,
            assistant,
            context,
            assistant_work_dir,
            session_id: String::new(),
            _temp: temp,
        };
        fixture.seed_projects(data_dir);
        fixture.seed_proxy();
        let session = fixture
            .assistant
            .create_session(CreateAssistantSessionInput {
                agent_id: fixture.agent_id.clone(),
                model: Some("mock".to_string()),
                title: Some("Помощник".to_string()),
                ..CreateAssistantSessionInput::default()
            })
            .expect("assistant session");
        Self {
            session_id: session.id,
            ..fixture
        }
    }

    fn project_record(
        &self,
        id: &str,
        kind: ProjectKind,
        name: &str,
        key: Option<&str>,
        group_id: Option<&str>,
        config: Value,
    ) -> NewProjectRecord {
        NewProjectRecord {
            id: id.to_string(),
            kind,
            name: name.to_string(),
            key: key.map(str::to_string),
            repo_path: self
                ._temp
                .path()
                .join("folders")
                .join(id)
                .to_string_lossy()
                .into_owned(),
            group_id: group_id.map(str::to_string),
            icon: String::new(),
            description: format!("{name} description"),
            default_agent_id: None,
            config,
            hide_from_git: false,
            clone_url: String::new(),
            host_project_path: String::new(),
            git_settings: json!({}),
            source_type: SourceType::Folder,
            connection_id: None,
            docs_config: json!({}),
            docs_selection: Vec::new(),
        }
    }

    fn seed_projects(&self, data_dir: PathBuf) {
        for folder in ["project-1", "project-2", "source-1", "group-1"] {
            let _ = std::fs::create_dir_all(data_dir.join("folders").join(folder));
        }
        self.projects_repo
            .insert(&self.project_record(
                "group-1",
                ProjectKind::Group,
                "Группа",
                None,
                None,
                json!({"source_type": "folder"}),
            ))
            .expect("insert group");
        self.projects_repo
            .insert(&self.project_record(
                "project-1",
                ProjectKind::Project,
                "Проект",
                Some("project"),
                Some("group-1"),
                json!({
                    "extra_env": {
                        "API_KEY": "project-secret-key",
                        "OLD_PASSWORD": "old-secret-pw",
                        "PLAIN": "visible"
                    },
                    "source_type": "folder"
                }),
            ))
            .expect("insert project 1");
        self.projects_repo
            .insert(&self.project_record(
                "project-2",
                ProjectKind::Project,
                "Второй",
                Some("project-2"),
                Some("group-1"),
                json!({"source_type": "folder"}),
            ))
            .expect("insert project 2");
        self.projects_repo
            .insert(&self.project_record(
                "source-1",
                ProjectKind::Source,
                "Справочник",
                Some("docs"),
                None,
                json!({"source_type": "folder"}),
            ))
            .expect("insert source");
    }

    fn seed_proxy(&self) {
        plangent_settings::services::agent_proxy::save_agent_proxy(
            self.settings_repo.as_ref(),
            &InMemoryVault::new(),
            &json!({
                "url": "http://proxy.example:3128",
                "username": "alice",
                "password": "proxy-secret"
            }),
        )
        .expect("save proxy");
    }

    fn create_proposal(
        &self,
        scope: SettingsProposalScope,
        target_id: Option<&str>,
        operations: Vec<SettingsChangeOp>,
    ) -> AssistantResult<plangent_assistant::SettingsProposalView> {
        self.assistant.create_proposal(
            &self.session_id,
            CreateSettingsProposalInput {
                scope,
                target_id: target_id.map(str::to_string),
                explanation: "Изменение настроек".to_string(),
                operations,
            },
        )
    }
}

fn in_tx<T>(
    db: &SqliteDatabase,
    work: impl FnOnce(&mut SqliteTransaction<'_>) -> AssistantResult<T>,
) -> AssistantResult<T> {
    let mut value = None;
    let mut error = None;
    let result: DbResult<()> = db.in_transaction(|tx| match work(tx) {
        Ok(result) => {
            value = Some(result);
            Ok(())
        }
        Err(failure) => {
            error = Some(failure);
            Err(DbError::Query {
                message: "assistant failure".to_string(),
            })
        }
    });
    if let Some(failure) = error {
        return Err(failure);
    }
    result?;
    value.ok_or_else(|| AssistantError::internal("missing transaction result"))
}

fn empty_project_update() -> ProjectUpdatePatch {
    ProjectUpdatePatch::default()
}

#[test]
fn help_loading_and_path_traversal_rejection() {
    let fixture = Fixture::new();
    let topics = fixture.assistant.list_help_topics().expect("topics");
    assert!(topics.len() >= 12);
    assert!(topics.iter().any(|topic| topic.slug == "overview"));
    assert!(topics
        .iter()
        .any(|topic| topic.slug == "settings-reference"));

    let overview = fixture
        .assistant
        .read_help_topic("overview")
        .expect("overview");
    assert!(overview.content.contains("# Plangent: обзорная карта"));
    let reference = fixture
        .assistant
        .read_help_topic("settings-reference")
        .expect("settings reference");
    assert!(reference.content.contains("global → group → project"));
    assert!(reference.content.contains("feedback_settings"));
    assert!(reference.content.contains("use_proxy"));

    for bad in ["../overview", "..\\overview", "settings/../../secret", ""] {
        let error = fixture.assistant.read_help_topic(bad).unwrap_err();
        assert_eq!(error.code(), "validation", "topic {bad:?}");
        assert_eq!(error.status(), 400);
    }
    let missing = fixture
        .assistant
        .read_help_topic("missing-topic")
        .unwrap_err();
    assert_eq!(missing.code(), "not_found");
    assert_eq!(missing.status(), 404);

    // A malicious index entry escaping the help directory is rejected too.
    let malicious = tempfile::tempdir().expect("malicious help");
    std::fs::write(
        malicious.path().join("index.json"),
        r#"{"version":1,"overview":"overview.md","topics":[
            {"slug":"escape","title":"Escape","file":"../secret.md","summary":"","keywords":[]}
        ]}"#,
    )
    .expect("write index");
    let error = plangent_assistant::help::read_topic(malicious.path(), "escape").unwrap_err();
    assert_eq!(error.code(), "validation");
}

#[test]
fn inspection_masks_secrets_and_exposes_only_safe_proxy_metadata() {
    let fixture = Fixture::new();
    fixture
        .settings
        .create_restriction_rule(RestrictionRuleInput {
            scope: RestrictionScope::Global,
            target_id: None,
            kind: RestrictionRuleKind::Command,
            pattern: "supersecret-pattern".to_string(),
            match_mode: RestrictionMatchMode::Substring,
            action: RestrictionAction::Ask,
            enabled: true,
            title: "Secret rule title".to_string(),
            description: String::new(),
        })
        .expect("restriction rule");

    let overview = fixture.assistant.get_overview().expect("overview");
    let overview_json = serde_json::to_value(&overview).expect("overview json");
    let text = overview_json.to_string();
    assert!(!text.contains("project-secret-key"));
    assert!(!text.contains("old-secret-pw"));
    assert!(!text.contains("sk-secret-value"));
    assert!(!text.contains("proxy-secret"));
    assert!(!text.contains("alice"));
    assert!(!text.contains("supersecret-pattern"));
    assert!(!text.contains("Secret rule title"));
    assert!(text.contains("[REDACTED]"));
    assert!(text.contains("visible"));
    assert!(text.contains("visible-env"));
    assert!(overview_json.get("restriction_rules").is_none());
    assert_eq!(
        overview_json["proxy"]["url"],
        json!("http://proxy.example:3128")
    );
    assert_eq!(overview_json["proxy"]["hasPassword"], json!(true));
    assert!(overview_json["proxy"].get("password").is_none());
    assert!(overview_json["proxy"].get("username").is_none());
    assert!(overview_json["proxy"].get("ca").is_none());
    assert!(!overview.effective_git_settings.values.orchestrator_enabled);
    assert_eq!(overview.projects.len(), 2);
    assert_eq!(overview.groups.len(), 1);
    assert_eq!(overview.sources.len(), 1);

    let project = fixture
        .assistant
        .get_target_settings(SettingsProposalScope::Project, Some("project-1"))
        .expect("project settings");
    let project_text = serde_json::to_string(&project).expect("project json");
    assert!(!project_text.contains("project-secret-key"));
    assert!(!project_text.contains("old-secret-pw"));
    assert!(project_text.contains("[REDACTED]"));
    assert!(project.proxy.is_none());
    assert!(project.feedback_settings.is_some());
    assert_eq!(project.project.as_ref().unwrap().name, "Проект");

    let link = fixture
        .projects
        .create_group_repo_link(
            "group-1",
            &GroupRepoLinkInput {
                upstream_project_id: "project-1".to_string(),
                target_project_id: "project-2".to_string(),
                position: None,
                copy_files: Vec::new(),
                after_complete: String::new(),
                before_start: String::new(),
                before_finish: String::new(),
            },
        )
        .expect("repo link");
    let group = fixture
        .assistant
        .get_target_settings(SettingsProposalScope::Group, Some("group-1"))
        .expect("group settings");
    assert_eq!(group.target_name, "Группа");
    assert_eq!(group.repo_links.as_ref().unwrap().len(), 1);
    assert_eq!(group.repo_links.as_ref().unwrap()[0].id, link.id);
    assert_eq!(group.members.as_ref().unwrap().len(), 2);
    assert!(group.feedback_settings.is_some());
    assert!(group.git_settings.is_some());

    let source = fixture
        .assistant
        .get_target_settings(SettingsProposalScope::Source, Some("source-1"))
        .expect("source settings");
    assert_eq!(source.project.as_ref().unwrap().kind, ProjectKind::Source);

    let agent = fixture
        .assistant
        .get_target_settings(SettingsProposalScope::Agent, Some(&fixture.agent_id))
        .expect("agent settings");
    let agent_details = agent.agent.expect("agent details");
    assert_eq!(
        agent_details.env.get("OPENAI_API_KEY").map(String::as_str),
        Some("[REDACTED]")
    );
    assert_eq!(
        agent_details.env.get("PLAIN_ENV").map(String::as_str),
        Some("visible-env")
    );

    let global = fixture
        .assistant
        .get_target_settings(SettingsProposalScope::Global, None)
        .expect("global settings");
    assert!(global.app_settings.is_some());
    assert!(global.proxy.is_some());
    assert!(global.connections.is_some());
    assert!(global.agents.is_some());

    assert_eq!(
        fixture
            .assistant
            .get_target_settings(SettingsProposalScope::Agent, Some("missing"))
            .unwrap_err()
            .code(),
        "not_found"
    );
}

#[test]
fn proposal_redaction_internal_snapshot_and_redacted_literal_rejection() {
    let fixture = Fixture::new();
    let operations = vec![SettingsChangeOp::ProjectUpdate {
        patch: ProjectUpdatePatch {
            name: Some("Новое имя".to_string()),
            extra_env: Some(BTreeMap::from([
                ("API_KEY".to_string(), Some("new-secret-key".to_string())),
                ("OLD_PASSWORD".to_string(), None),
                ("PLAIN".to_string(), Some("new-visible".to_string())),
            ])),
            ..empty_project_update()
        },
    }];
    let view = fixture
        .create_proposal(
            SettingsProposalScope::Project,
            Some("project-1"),
            operations.clone(),
        )
        .expect("create proposal");
    let json_value = serde_json::to_value(&view).expect("public json");
    let text = json_value.to_string();
    assert!(json_value.get("before_snapshot").is_none());
    assert!(!text.contains("before_snapshot"));
    assert!(!text.contains("new-secret-key"));
    assert!(!text.contains("project-secret-key"));
    assert!(!text.contains("old-secret-pw"));
    assert!(text.contains("[REDACTED]"));

    let patch = &json_value["operations"][0]["patch"];
    assert_eq!(patch["extra_env"]["API_KEY"], json!("[REDACTED]"));
    assert_eq!(patch["extra_env"]["OLD_PASSWORD"], Value::Null);
    assert_eq!(patch["extra_env"]["PLAIN"], json!("new-visible"));

    let diff = json_value["diff"].as_array().expect("diff array");
    let api_key_diff = diff
        .iter()
        .find(|entry| entry["path"] == "project.config.extra_env.API_KEY")
        .expect("API_KEY diff");
    assert_eq!(api_key_diff["before"], json!("[REDACTED]"));
    assert_eq!(api_key_diff["after"], json!("[REDACTED]"));
    let old_diff = diff
        .iter()
        .find(|entry| entry["path"] == "project.config.extra_env.OLD_PASSWORD")
        .expect("OLD_PASSWORD diff");
    assert_eq!(old_diff["before"], json!("[REDACTED]"));
    assert_eq!(old_diff["after"], Value::Null);
    let plain_diff = diff
        .iter()
        .find(|entry| entry["path"] == "project.config.extra_env.PLAIN")
        .expect("PLAIN diff");
    assert_eq!(plain_diff["before"], json!("visible"));
    assert_eq!(plain_diff["after"], json!("new-visible"));

    let proposal_id = view.id.clone();
    let stored = in_tx(&fixture.db, |tx| {
        fixture
            .assistant
            .load_pending_proposal_in_tx(tx, &proposal_id)
    })
    .expect("stored proposal");
    assert!(stored.before_snapshot.is_object());
    assert_eq!(stored.internal_operations, operations);
    match &stored.internal_operations[0] {
        SettingsChangeOp::ProjectUpdate { patch } => {
            let env = patch.extra_env.as_ref().expect("raw extra_env");
            assert_eq!(env["API_KEY"], Some("new-secret-key".to_string()));
            assert_eq!(env["OLD_PASSWORD"], None);
        }
        other => panic!("unexpected op: {other:?}"),
    }
    assert!(!stored
        .before_snapshot
        .to_string()
        .contains("before_snapshot"));

    let error = fixture
        .create_proposal(
            SettingsProposalScope::Project,
            Some("project-1"),
            vec![SettingsChangeOp::ProjectUpdate {
                patch: ProjectUpdatePatch {
                    extra_env: Some(BTreeMap::from([(
                        "NEW_TOKEN".to_string(),
                        Some("[REDACTED]".to_string()),
                    )])),
                    ..empty_project_update()
                },
            }],
        )
        .unwrap_err();
    assert_eq!(error.code(), "validation");
    assert_eq!(error.status(), 400);
    assert!(error.to_string().contains("[REDACTED]"));
}

#[test]
fn proposal_diff_tracks_the_cumulative_result_of_sequential_operations() {
    let fixture = Fixture::new();
    let original = fixture
        .settings
        .read_setting("improvement-notes")
        .expect("read setting")
        .value;

    let restored = fixture
        .create_proposal(
            SettingsProposalScope::Global,
            None,
            vec![
                SettingsChangeOp::AppSetting {
                    key: "improvement-notes".to_string(),
                    value: "temporary".to_string(),
                },
                SettingsChangeOp::AppSetting {
                    key: "improvement-notes".to_string(),
                    value: original.clone(),
                },
            ],
        )
        .expect("restoring proposal");
    assert_eq!(restored.operations.len(), 2);
    assert!(
        restored
            .diff
            .iter()
            .all(|entry| entry.path != "app_settings.improvement-notes"),
        "a setting restored to its initial value is absent from the cumulative diff: {:?}",
        restored.diff
    );

    let changed = fixture
        .create_proposal(
            SettingsProposalScope::Global,
            None,
            vec![
                SettingsChangeOp::AppSetting {
                    key: "improvement-notes".to_string(),
                    value: "intermediate".to_string(),
                },
                SettingsChangeOp::AppSetting {
                    key: "improvement-notes".to_string(),
                    value: "final".to_string(),
                },
            ],
        )
        .expect("cumulative proposal");
    let entries: Vec<_> = changed
        .diff
        .iter()
        .filter(|entry| entry.path == "app_settings.improvement-notes")
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].before, json!(original));
    assert_eq!(entries[0].after, json!("final"));
}

#[test]
fn proposal_matrix_covers_all_eleven_operations_without_global_proxy() {
    let fixture = Fixture::new();
    let link = fixture
        .projects
        .create_group_repo_link(
            "group-1",
            &GroupRepoLinkInput {
                upstream_project_id: "project-1".to_string(),
                target_project_id: "project-2".to_string(),
                position: None,
                copy_files: Vec::new(),
                after_complete: String::new(),
                before_start: String::new(),
                before_finish: String::new(),
            },
        )
        .expect("existing link");

    let global = fixture
        .create_proposal(
            SettingsProposalScope::Global,
            None,
            vec![
                SettingsChangeOp::AppSetting {
                    key: "improvement-notes".to_string(),
                    value: "note".to_string(),
                },
                SettingsChangeOp::GlobalGitSettings {
                    patch: Some(GitSettingsPatch(
                        Settings::validate_git_settings(&json!({"auto_review": true}))
                            .expect("valid git settings"),
                    )),
                    reset: Vec::new(),
                },
                SettingsChangeOp::RoleAgentsUpdate {
                    patch: Some(RoleAgentSettingsPatch {
                        git_agent_id: Some(fixture.agent_id.clone()),
                        ..RoleAgentSettingsPatch::default()
                    }),
                    reset: Vec::new(),
                },
                SettingsChangeOp::QueueOrchestratorUpdate {
                    patch: Some(QueueOrchestratorSettingsPatch {
                        orchestrator_enabled: Some(true),
                        queue_agent_id: Some(fixture.agent_id.clone()),
                        ..QueueOrchestratorSettingsPatch::default()
                    }),
                    reset: Vec::new(),
                },
                SettingsChangeOp::FeedbackSettingsUpdate {
                    settings: Some(FeedbackSettingsPatch {
                        capture_enabled: Some(false),
                        min_sample_tasks: Some(3),
                        ..FeedbackSettingsPatch::default()
                    }),
                    reset: Vec::new(),
                },
            ],
        )
        .expect("global proposal");
    assert_eq!(global.status, SettingsProposalStatus::Pending);
    assert_eq!(global.operations.len(), 5);
    assert!(global.target_id.is_none());

    let group = fixture
        .create_proposal(
            SettingsProposalScope::Group,
            Some("group-1"),
            vec![
                SettingsChangeOp::ProjectUpdate {
                    patch: ProjectUpdatePatch {
                        description: Some("Новое описание группы".to_string()),
                        ..empty_project_update()
                    },
                },
                SettingsChangeOp::RoleAgentsUpdate {
                    patch: Some(RoleAgentSettingsPatch {
                        review_agent_id: Some(fixture.agent_id.clone()),
                        ..RoleAgentSettingsPatch::default()
                    }),
                    reset: Vec::new(),
                },
                SettingsChangeOp::QueueOrchestratorUpdate {
                    patch: Some(QueueOrchestratorSettingsPatch {
                        orchestrator_enabled: Some(true),
                        queue_agent_id: Some(fixture.agent_id.clone()),
                        ..QueueOrchestratorSettingsPatch::default()
                    }),
                    reset: Vec::new(),
                },
                SettingsChangeOp::FeedbackSettingsUpdate {
                    settings: Some(FeedbackSettingsPatch {
                        min_sample_tasks: Some(2),
                        ..FeedbackSettingsPatch::default()
                    }),
                    reset: Vec::new(),
                },
                SettingsChangeOp::GroupRepoLinkCreate {
                    upstream_project_id: "project-2".to_string(),
                    target_project_id: "project-1".to_string(),
                    position: None,
                    copy_files: Some(Vec::new()),
                    after_complete: Some("echo after".to_string()),
                    before_start: None,
                    before_finish: None,
                },
                SettingsChangeOp::GroupRepoLinkUpdate {
                    link_id: link.id.clone(),
                    patch: GroupRepoLinkUpdatePatch {
                        after_complete: Some("echo updated".to_string()),
                        ..GroupRepoLinkUpdatePatch::default()
                    },
                },
                SettingsChangeOp::GroupRepoLinkDelete {
                    link_id: link.id.clone(),
                },
            ],
        )
        .expect("group proposal");
    assert_eq!(group.operations.len(), 7);

    let project = fixture
        .create_proposal(
            SettingsProposalScope::Project,
            Some("project-1"),
            vec![
                SettingsChangeOp::ProjectUpdate {
                    patch: ProjectUpdatePatch {
                        description: Some("Новое описание проекта".to_string()),
                        ..empty_project_update()
                    },
                },
                SettingsChangeOp::RoleAgentsUpdate {
                    patch: Some(RoleAgentSettingsPatch {
                        review_agent_id: Some(fixture.agent_id.clone()),
                        ..RoleAgentSettingsPatch::default()
                    }),
                    reset: Vec::new(),
                },
                SettingsChangeOp::QueueOrchestratorUpdate {
                    patch: Some(QueueOrchestratorSettingsPatch {
                        queue_agent_id: Some(fixture.agent_id.clone()),
                        ..QueueOrchestratorSettingsPatch::default()
                    }),
                    reset: Vec::new(),
                },
                SettingsChangeOp::FeedbackSettingsUpdate {
                    settings: Some(FeedbackSettingsPatch {
                        min_sample_tasks: Some(4),
                        ..FeedbackSettingsPatch::default()
                    }),
                    reset: Vec::new(),
                },
            ],
        )
        .expect("project proposal");
    assert_eq!(project.operations.len(), 4);

    let source = fixture
        .create_proposal(
            SettingsProposalScope::Source,
            Some("source-1"),
            vec![SettingsChangeOp::SourceUpdate {
                patch: SourceUpdatePatch {
                    description: Some("Новое описание справочника".to_string()),
                    ..SourceUpdatePatch::default()
                },
            }],
        )
        .expect("source proposal");

    let agent = fixture
        .create_proposal(
            SettingsProposalScope::Agent,
            Some(&fixture.agent_id),
            vec![SettingsChangeOp::AgentUpdate {
                patch: AgentUpdatePatch {
                    name: Some("Renamed Agent".to_string()),
                    model: Some("new-model".to_string()),
                    reasoning_effort: Some("high".to_string()),
                    use_proxy: Some(true),
                    active: Some(true),
                },
            }],
        )
        .expect("agent proposal");
    assert_eq!(agent.operations.len(), 1);

    let mut kinds = std::collections::BTreeSet::new();
    for proposal in [&global, &group, &project, &source, &agent] {
        for op in &proposal.operations {
            let value = serde_json::to_value(op).expect("op json");
            kinds.insert(value["kind"].as_str().unwrap().to_string());
        }
    }
    let expected: std::collections::BTreeSet<String> = [
        "app_setting",
        "global_git_settings",
        "role_agents_update",
        "queue_orchestrator_update",
        "feedback_settings_update",
        "project_update",
        "source_update",
        "group_repo_link_create",
        "group_repo_link_update",
        "group_repo_link_delete",
        "agent_update",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    assert_eq!(kinds, expected);

    // Scope mismatch and single-target matrix violations are rejected with 400.
    let invalid_cases: Vec<(SettingsProposalScope, Option<&str>, Vec<SettingsChangeOp>)> = vec![
        (
            SettingsProposalScope::Global,
            Some("project-1"),
            vec![SettingsChangeOp::AppSetting {
                key: "improvement-notes".to_string(),
                value: "x".to_string(),
            }],
        ),
        (
            SettingsProposalScope::Global,
            None,
            vec![SettingsChangeOp::ProjectUpdate {
                patch: ProjectUpdatePatch {
                    description: Some("x".to_string()),
                    ..empty_project_update()
                },
            }],
        ),
        (
            SettingsProposalScope::Global,
            None,
            vec![SettingsChangeOp::SourceUpdate {
                patch: SourceUpdatePatch {
                    description: Some("x".to_string()),
                    ..SourceUpdatePatch::default()
                },
            }],
        ),
        (
            SettingsProposalScope::Global,
            None,
            vec![SettingsChangeOp::AgentUpdate {
                patch: AgentUpdatePatch {
                    model: Some("x".to_string()),
                    ..AgentUpdatePatch::default()
                },
            }],
        ),
        (
            SettingsProposalScope::Group,
            Some("group-1"),
            vec![SettingsChangeOp::AppSetting {
                key: "improvement-notes".to_string(),
                value: "x".to_string(),
            }],
        ),
        (
            SettingsProposalScope::Group,
            Some("group-1"),
            vec![SettingsChangeOp::SourceUpdate {
                patch: SourceUpdatePatch {
                    description: Some("x".to_string()),
                    ..SourceUpdatePatch::default()
                },
            }],
        ),
        (
            SettingsProposalScope::Group,
            Some("group-1"),
            vec![SettingsChangeOp::AgentUpdate {
                patch: AgentUpdatePatch {
                    model: Some("x".to_string()),
                    ..AgentUpdatePatch::default()
                },
            }],
        ),
        (
            SettingsProposalScope::Project,
            Some("project-1"),
            vec![SettingsChangeOp::AppSetting {
                key: "improvement-notes".to_string(),
                value: "x".to_string(),
            }],
        ),
        (
            SettingsProposalScope::Project,
            Some("project-1"),
            vec![SettingsChangeOp::GlobalGitSettings {
                patch: Some(GitSettingsPatch(PartialGitSettings::default())),
                reset: Vec::new(),
            }],
        ),
        (
            SettingsProposalScope::Project,
            Some("project-1"),
            vec![SettingsChangeOp::SourceUpdate {
                patch: SourceUpdatePatch {
                    description: Some("x".to_string()),
                    ..SourceUpdatePatch::default()
                },
            }],
        ),
        (
            SettingsProposalScope::Project,
            Some("project-1"),
            vec![SettingsChangeOp::AgentUpdate {
                patch: AgentUpdatePatch {
                    model: Some("x".to_string()),
                    ..AgentUpdatePatch::default()
                },
            }],
        ),
        (
            SettingsProposalScope::Source,
            Some("source-1"),
            vec![SettingsChangeOp::ProjectUpdate {
                patch: ProjectUpdatePatch {
                    description: Some("x".to_string()),
                    ..empty_project_update()
                },
            }],
        ),
        (
            SettingsProposalScope::Source,
            Some("source-1"),
            vec![SettingsChangeOp::AgentUpdate {
                patch: AgentUpdatePatch {
                    model: Some("x".to_string()),
                    ..AgentUpdatePatch::default()
                },
            }],
        ),
        (
            SettingsProposalScope::Agent,
            Some("missing-agent"),
            vec![SettingsChangeOp::AgentUpdate {
                patch: AgentUpdatePatch {
                    model: Some("x".to_string()),
                    ..AgentUpdatePatch::default()
                },
            }],
        ),
        (
            SettingsProposalScope::Agent,
            Some("not-a-project"),
            vec![SettingsChangeOp::AgentUpdate {
                patch: AgentUpdatePatch {
                    model: Some("x".to_string()),
                    ..AgentUpdatePatch::default()
                },
            }],
        ),
        (
            SettingsProposalScope::Agent,
            Some("source-1"),
            vec![SettingsChangeOp::AgentUpdate {
                patch: AgentUpdatePatch {
                    model: Some("x".to_string()),
                    ..AgentUpdatePatch::default()
                },
            }],
        ),
        (
            SettingsProposalScope::Project,
            None,
            vec![SettingsChangeOp::ProjectUpdate {
                patch: ProjectUpdatePatch {
                    description: Some("x".to_string()),
                    ..empty_project_update()
                },
            }],
        ),
        (
            SettingsProposalScope::Group,
            Some("project-1"),
            vec![SettingsChangeOp::ProjectUpdate {
                patch: ProjectUpdatePatch {
                    description: Some("x".to_string()),
                    ..empty_project_update()
                },
            }],
        ),
        (
            SettingsProposalScope::Project,
            Some("group-1"),
            vec![SettingsChangeOp::ProjectUpdate {
                patch: ProjectUpdatePatch {
                    description: Some("x".to_string()),
                    ..empty_project_update()
                },
            }],
        ),
    ];
    for (scope, target_id, operations) in invalid_cases {
        let error = fixture
            .create_proposal(scope, target_id, operations)
            .expect_err("scope matrix violation must fail");
        assert_eq!(error.code(), "validation", "scope {scope:?}");
        assert_eq!(error.status(), 400);
    }

    // Agent scope accepts exactly one agent_update.
    let error = fixture
        .create_proposal(
            SettingsProposalScope::Agent,
            Some(&fixture.agent_id),
            vec![
                SettingsChangeOp::AgentUpdate {
                    patch: AgentUpdatePatch {
                        model: Some("one".to_string()),
                        ..AgentUpdatePatch::default()
                    },
                },
                SettingsChangeOp::AgentUpdate {
                    patch: AgentUpdatePatch {
                        model: Some("two".to_string()),
                        ..AgentUpdatePatch::default()
                    },
                },
            ],
        )
        .expect_err("two agent updates must fail");
    assert_eq!(error.code(), "validation");

    // Unknown agent references are rejected by role/queue validation.
    let error = fixture
        .create_proposal(
            SettingsProposalScope::Global,
            None,
            vec![SettingsChangeOp::RoleAgentsUpdate {
                patch: Some(RoleAgentSettingsPatch {
                    git_agent_id: Some("missing-agent".to_string()),
                    ..RoleAgentSettingsPatch::default()
                }),
                reset: Vec::new(),
            }],
        )
        .expect_err("missing role agent must fail");
    assert_eq!(error.code(), "validation");

    // Global proxy operations/fields are not part of the contract.
    assert!(serde_json::from_value::<SettingsChangeOp>(json!({
        "kind": "global_proxy_update",
        "url": "http://proxy.example:3128",
        "username": "alice",
        "password": "secret",
        "ca": null
    }))
    .is_err());
    assert!(serde_json::from_value::<SettingsChangeOp>(json!({
        "kind": "agent_update",
        "patch": { "use_proxy": true, "proxy_url": "http://proxy.example:3128" }
    }))
    .is_err());
    assert!(serde_json::from_value::<SettingsChangeOp>(json!({
        "kind": "global_git_settings",
        "patch": { "agent_proxy": { "url": "http://proxy.example:3128" } }
    }))
    .is_err());
}

#[test]
fn stale_detection_and_status_transitions() {
    let fixture = Fixture::new();
    let view = fixture
        .create_proposal(
            SettingsProposalScope::Global,
            None,
            vec![SettingsChangeOp::AppSetting {
                key: "improvement-notes".to_string(),
                value: "planned".to_string(),
            }],
        )
        .expect("proposal");
    let id = view.id.clone();

    let freshness = in_tx(&fixture.db, |tx| {
        let stored = fixture.assistant.load_pending_proposal_in_tx(tx, &id)?;
        fixture
            .assistant
            .check_proposal_freshness_in_tx(tx, &stored)
    })
    .expect("freshness");
    assert_eq!(freshness, ProposalFreshness::Fresh);

    fixture
        .settings
        .write_setting("improvement-notes", "manual-change")
        .expect("manual change");
    let freshness = in_tx(&fixture.db, |tx| {
        let stored = fixture.assistant.load_pending_proposal_in_tx(tx, &id)?;
        fixture
            .assistant
            .check_proposal_freshness_in_tx(tx, &stored)
    })
    .expect("freshness after manual change");
    assert!(matches!(freshness, ProposalFreshness::Stale { .. }));
    assert!(!freshness.is_fresh());

    let stale_view = in_tx(&fixture.db, |tx| {
        fixture
            .assistant
            .mark_proposal_stale_in_tx(tx, &id, "manual change")
    })
    .expect("mark stale");
    assert_eq!(stale_view.status, SettingsProposalStatus::Stale);
    assert_eq!(stale_view.stale_reason.as_deref(), Some("manual change"));
    assert_eq!(
        fixture.assistant.get_proposal(&id).expect("reload").status,
        SettingsProposalStatus::Stale
    );
    let reload_error = in_tx(&fixture.db, |tx| {
        fixture.assistant.load_pending_proposal_in_tx(tx, &id)
    })
    .expect_err("stale proposal is not pending");
    assert_eq!(reload_error.code(), "conflict");
    assert_eq!(reload_error.status(), 409);

    let second = fixture
        .create_proposal(
            SettingsProposalScope::Global,
            None,
            vec![SettingsChangeOp::AppSetting {
                key: "improvement-notes".to_string(),
                value: "second".to_string(),
            }],
        )
        .expect("second proposal");
    let applied = in_tx(&fixture.db, |tx| {
        fixture
            .assistant
            .mark_proposal_applied_in_tx(tx, &second.id)
    })
    .expect("mark applied");
    assert_eq!(applied.status, SettingsProposalStatus::Applied);
    assert_eq!(
        fixture
            .assistant
            .get_proposal(&second.id)
            .expect("applied reload")
            .status,
        SettingsProposalStatus::Applied
    );
    let reject_applied = fixture
        .assistant
        .reject_proposal(&second.id)
        .expect_err("applied proposal cannot be rejected");
    assert_eq!(reject_applied.code(), "conflict");
    assert_eq!(reject_applied.status(), 409);

    let third = fixture
        .create_proposal(
            SettingsProposalScope::Global,
            None,
            vec![SettingsChangeOp::AppSetting {
                key: "improvement-notes".to_string(),
                value: "third".to_string(),
            }],
        )
        .expect("third proposal");
    let rejected = fixture
        .assistant
        .reject_proposal(&third.id)
        .expect("reject");
    assert_eq!(rejected.status, SettingsProposalStatus::Rejected);
    assert_eq!(
        fixture
            .assistant
            .reject_proposal(&third.id)
            .unwrap_err()
            .status(),
        409
    );
    assert_eq!(
        fixture
            .assistant
            .get_proposal("missing-proposal")
            .unwrap_err()
            .code(),
        "not_found"
    );
    let listed = fixture
        .assistant
        .list_proposals(Some(&fixture.session_id))
        .expect("list proposals");
    assert_eq!(listed.len(), 3);
}

#[test]
fn opening_proposal_for_wrong_target_kind_or_session_is_rejected() {
    let fixture = Fixture::new();
    let error = fixture
        .assistant
        .create_proposal(
            "missing-session",
            CreateSettingsProposalInput {
                scope: SettingsProposalScope::Global,
                target_id: None,
                explanation: "x".to_string(),
                operations: vec![SettingsChangeOp::AppSetting {
                    key: "improvement-notes".to_string(),
                    value: "x".to_string(),
                }],
            },
        )
        .unwrap_err();
    assert_eq!(error.code(), "not_found");
    assert_eq!(
        fixture
            .create_proposal(
                SettingsProposalScope::Group,
                Some("missing-group"),
                vec![SettingsChangeOp::ProjectUpdate {
                    patch: ProjectUpdatePatch {
                        description: Some("x".to_string()),
                        ..empty_project_update()
                    },
                }],
            )
            .unwrap_err()
            .code(),
        "validation"
    );
}

#[tokio::test]
async fn assistant_session_and_starting_briefing_embed_overview_and_index() {
    let fixture = Fixture::new();
    let session = fixture
        .assistant
        .list_sessions()
        .expect("sessions")
        .into_iter()
        .find(|session| session.id == fixture.session_id)
        .expect("created session");
    assert_eq!(session.role, "assistant");
    assert_eq!(session.project_id, None);
    assert_eq!(session.task_id, None);
    assert_eq!(session.policy, "read-only");
    assert_eq!(session.metadata["context_key"], json!("assistant"));

    let profile: ChatProfile = fixture.context.profile(&session).expect("profile");
    assert_eq!(profile.policy_mode, PolicyMode::FixedReadOnly);
    assert_eq!(profile.discussion_mode, DiscussionMode::Never);
    assert_eq!(profile.file_access, FileAccessMode::AllProjectsReadOnly);
    assert!(profile.require_verified_fs_interception);
    assert!(profile.allow_agent_switch);
    assert!(profile.auto_title);
    assert!(!profile.has_run_command_tool);
    assert!(!profile.has_git_action_tool);
    assert!(!profile.allow_shell_commands);
    assert!(!profile.allow_git_for_turn);

    let request = |briefed: bool, needs_context: bool| TurnContextRequest {
        session_id: session.id.clone(),
        for_boot: false,
        prompt_text: "Что такое Plangent?".to_string(),
        git_for_turn: false,
        needs_context,
        briefed,
        mcp_http: true,
    };
    let dynamic = fixture
        .context
        .prepare_turn(&session, request(false, false))
        .await
        .expect("prepare first turn");
    assert_eq!(dynamic.cwd, fixture.assistant_work_dir);
    assert!(fixture.assistant_work_dir.exists());
    assert!(dynamic.writable_roots.is_empty());
    assert!(dynamic.extra_read_only_roots.is_empty());
    assert_eq!(
        dynamic.mcp_servers,
        vec![json!({
            "name": "plangent",
            "type": "http",
            "url": "http://127.0.0.1:3001/mcp"
        })]
    );
    assert!(dynamic.marks_briefed);
    assert_eq!(dynamic.system_blocks.len(), 2);
    let briefing = dynamic
        .system_blocks
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(briefing.contains("# Plangent: обзорная карта"));
    assert!(briefing.contains("global → group → project"));
    assert!(briefing.contains("settings-reference"));
    assert!(briefing.contains("overview.md"));
    assert!(briefing.contains("\"slug\": \"overview\""));
    assert!(briefing.contains("\"slug\": \"iterative-tasks\""));

    let next = fixture
        .context
        .prepare_turn(&session, request(true, false))
        .await
        .expect("prepare next turn");
    assert!(next.system_blocks.is_empty());
    let restored = fixture
        .context
        .prepare_turn(&session, request(true, true))
        .await
        .expect("prepare restored context");
    assert_eq!(restored.system_blocks.len(), 2);

    let unverified = fixture
        .assistant
        .create_session(CreateAssistantSessionInput {
            agent_id: fixture.custom_agent_id.clone(),
            ..CreateAssistantSessionInput::default()
        })
        .expect_err("custom adapter has no verified fs interception");
    assert_eq!(unverified.code(), "validation");
    assert_eq!(unverified.status(), 400);
}
