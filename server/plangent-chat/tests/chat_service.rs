//! Integration tests of `ChatService` over temporary SQLite, the real
//! `Agents` runtime with the stdio mock ACP adapter, real `Settings`/`Projects`
//! and mock `ChatContext`/`ChatEventSink` implementations.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use plangent_agents::models::{
    AgentSessionRecord, CreateSessionInput, FsAuthDecision, FsAuthRequest, FsOperation,
    PermissionAuthRequest, SessionIdlePolicy, SessionPatch,
};
use plangent_agents::repositories::sqlite::{
    init_sqlite_schema as init_agents_schema, SqliteAgentSessionsRepository,
};
use plangent_agents::test_support::MockReviewSessionCleaner;
use plangent_agents::{Agents, AgentsConfig};
use plangent_chat::models::{
    ChatCommandSpec, ChatError, ChatEvent, ChatProfile, CommandExecutionContext, DiscussionMode,
    DynamicTurnContext, FileAccessMode, PendingPermission, PolicyMode, PromptGuidanceFlags,
    SendPromptOptions, SessionCommandInput, TurnContextRequest, TurnEndBehavior,
};
use plangent_chat::ports::{ChatContext, ChatEventSink, ContextKeyResolver};
use plangent_chat::{ChatResult, ChatService, ChatServiceConfig};
use plangent_commands::{
    CommandLogQuery, Commands, FolderScope, PermissionPolicy, RestrictionAction, RestrictionKind,
    WriteScopeRule,
};
use plangent_git::Git;
use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::secrets::InMemoryVault;
use plangent_projects::repositories::sqlite::{
    init_sqlite_schema as init_projects_schema, SqliteProjectsRepository,
};
use plangent_projects::repositories::{ActiveTasksCounter, NewProjectRecord, ProjectsRepository};
use plangent_projects::{ProjectKind, Projects, ProjectsResult, SourceType};
use plangent_settings::repositories::sqlite::init_sqlite_schema as init_settings_schema;
use plangent_settings::{
    AgentInput, RestrictionAction as SettingsRestrictionAction,
    RestrictionMatchMode as SettingsRestrictionMatchMode, RestrictionRuleInput,
    RestrictionRuleKind, RestrictionScope, Settings,
};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

struct NoTasks;

impl ActiveTasksCounter for NoTasks {
    fn count_active_by_project(&self) -> ProjectsResult<HashMap<String, u64>> {
        Ok(HashMap::new())
    }
}

#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<ChatEvent>>,
}

impl RecordingSink {
    fn events(&self) -> Vec<ChatEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl ChatEventSink for RecordingSink {
    fn emit(&self, event: ChatEvent) {
        self.events.lock().unwrap().push(event);
    }
}

struct SimpleResolver;

impl ContextKeyResolver for SimpleResolver {
    fn resolve_context_key(&self, session: &AgentSessionRecord) -> String {
        session
            .metadata
            .get("context_key")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| session.role.clone())
    }
}

struct PrepareGate {
    calls: AtomicUsize,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    fail_first: bool,
}

impl PrepareGate {
    fn new(fail_first: bool) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
            fail_first,
        }
    }
}

struct TestContext {
    key: String,
    profile: ChatProfile,
    cwd: PathBuf,
    writable_roots: Vec<PathBuf>,
    extra_read_only_roots: Vec<PathBuf>,
    folder_scope_override: Mutex<Option<FolderScope>>,
    briefing: Option<String>,
    extra_env: BTreeMap<String, String>,
    prepare_gate: Mutex<Option<Arc<PrepareGate>>>,
    prepare_calls: Mutex<Vec<TurnContextRequest>>,
    command_context: Mutex<Option<CommandExecutionContext>>,
}

impl TestContext {
    fn new(key: &str, profile: ChatProfile, cwd: PathBuf, writable_roots: Vec<PathBuf>) -> Self {
        Self {
            key: key.to_string(),
            profile,
            cwd,
            writable_roots,
            extra_read_only_roots: Vec::new(),
            folder_scope_override: Mutex::new(None),
            briefing: None,
            extra_env: BTreeMap::new(),
            prepare_gate: Mutex::new(None),
            prepare_calls: Mutex::new(Vec::new()),
            command_context: Mutex::new(None),
        }
    }

    fn with_briefing(mut self, briefing: &str) -> Self {
        self.briefing = Some(briefing.to_string());
        self
    }

    fn with_prepare_gate(self, gate: Arc<PrepareGate>) -> Self {
        *self.prepare_gate.lock().unwrap() = Some(gate);
        self
    }

    fn with_command_context(self, context: CommandExecutionContext) -> Self {
        *self.command_context.lock().unwrap() = Some(context);
        self
    }

    fn calls(&self) -> Vec<TurnContextRequest> {
        self.prepare_calls.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl ChatContext for TestContext {
    fn key(&self) -> &str {
        &self.key
    }

    fn profile(&self, _session: &AgentSessionRecord) -> ChatResult<ChatProfile> {
        Ok(self.profile.clone())
    }

    async fn prepare_turn(
        &self,
        _session: &AgentSessionRecord,
        request: TurnContextRequest,
    ) -> ChatResult<DynamicTurnContext> {
        let gate = { self.prepare_gate.lock().unwrap().clone() };
        if let Some(gate) = gate {
            if gate.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                gate.entered.notify_one();
                gate.release.notified().await;
                if gate.fail_first {
                    return Err(ChatError::internal("prepare failed"));
                }
            }
        }
        let briefing = match &self.briefing {
            Some(text) if !request.briefed || request.needs_context => {
                vec![json!({"type": "text", "text": text})]
            }
            _ => Vec::new(),
        };
        self.prepare_calls.lock().unwrap().push(request);
        Ok(DynamicTurnContext {
            cwd: self.cwd.clone(),
            writable_roots: self.writable_roots.clone(),
            extra_read_only_roots: self.extra_read_only_roots.clone(),
            folder_scope_override: self.folder_scope_override.lock().unwrap().clone(),
            extra_env: self.extra_env.clone(),
            mcp_servers: Vec::new(),
            system_blocks: briefing,
            reference_query_text: None,
            marks_briefed: true,
        })
    }

    async fn prepare_command(
        &self,
        _session: &AgentSessionRecord,
        _cancel: CancellationToken,
    ) -> ChatResult<CommandExecutionContext> {
        self.command_context
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| ChatError::forbidden("Commands are not available in this chat context"))
    }
}

fn base_profile(policy_mode: PolicyMode, file_access: FileAccessMode) -> ChatProfile {
    ChatProfile {
        policy_mode,
        discussion_mode: DiscussionMode::Never,
        ignore_readonly_preferred_mode: false,
        auto_title: true,
        allow_agent_switch: true,
        allow_git_for_turn: false,
        allow_shell_commands: false,
        file_access,
        write_scope: WriteScopeRule::Standard,
        require_verified_fs_interception: false,
        idle_policy: SessionIdlePolicy::default(),
        turn_end: TurnEndBehavior {
            status: "ready".to_string(),
            reason: String::new(),
            readonly_reason: "Обсуждение завершено".to_string(),
        },
        recover_unexplained_routing: false,
        slash_commands: Vec::<ChatCommandSpec>::new(),
        guidance: PromptGuidanceFlags {
            include_command_guidance: false,
            include_git_guidance: false,
            include_mcp_guidance: false,
            include_file_link_guidance: false,
        },
        has_run_command_tool: false,
        has_git_action_tool: false,
    }
}

fn configurable_ask_profile() -> ChatProfile {
    base_profile(
        PolicyMode::Configurable {
            default_policy: PermissionPolicy::Ask,
        },
        FileAccessMode::Workspace,
    )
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

static AGENT_COUNTER: AtomicUsize = AtomicUsize::new(0);
static TEST_TEMP_ROOT: OnceLock<()> = OnceLock::new();

fn isolate_command_logs() {
    TEST_TEMP_ROOT.get_or_init(|| {
        let base = std::env::temp_dir().join(format!("plangent-chat-tests-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&base);
        std::env::set_var("TMP", &base);
        std::env::set_var("TEMP", &base);
        #[cfg(unix)]
        std::env::set_var("TMPDIR", &base);
    });
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    work: PathBuf,
    repo: Arc<SqliteProjectsRepository>,
    settings: Arc<Settings>,
    agents: Arc<Agents>,
    service: Arc<ChatService>,
    sink: Arc<RecordingSink>,
    config: ChatServiceConfig,
}

impl Fixture {
    fn new() -> Self {
        isolate_command_logs();
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path().to_path_buf();
        let work = root.join("work");
        std::fs::create_dir_all(&work).expect("work dir");
        let db = SqliteDatabase::open_in_memory().expect("open db");
        init_settings_schema(&db).expect("settings schema");
        init_projects_schema(&db).expect("projects schema");
        init_agents_schema(&db).expect("agents schema");
        let integrations = Arc::new(
            Integrations::with_sqlite(db.clone(), Arc::new(InMemoryVault::new()))
                .expect("integrations"),
        );
        let repo = Arc::new(SqliteProjectsRepository::new(db.clone()));
        let projects = Arc::new(Projects::new(
            repo.clone(),
            integrations,
            Git::default(),
            Arc::new(NoTasks),
            root.join("data"),
        ));
        let settings = Arc::new(Settings::with_sqlite(
            db.clone(),
            Arc::new(InMemoryVault::new()),
            projects.clone(),
        ));
        let data_dir = root.join("data");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let agents = Arc::new(Agents::new(AgentsConfig {
            repository: Arc::new(SqliteAgentSessionsRepository::new(db)),
            settings: settings.clone(),
            review_cleaner: Arc::new(MockReviewSessionCleaner::new()),
            callbacks: None,
            base_env: std::env::vars().collect(),
            data_dir,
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
            projects,
            Arc::new(SimpleResolver),
            config.clone(),
        ));
        agents.configure_host_callbacks(service.agent_bridge());
        let sink = Arc::new(RecordingSink::default());
        service.set_event_sink(sink.clone());
        Self {
            _temp: temp,
            root,
            work,
            repo,
            settings,
            agents,
            service,
            sink,
            config,
        }
    }

    fn insert_project(&self, id: &str, name: &str, path: &Path) {
        self.repo
            .insert(&NewProjectRecord {
                id: id.to_string(),
                kind: ProjectKind::Project,
                name: name.to_string(),
                key: Some(id.to_string()),
                repo_path: path.to_string_lossy().into_owned(),
                group_id: None,
                icon: String::new(),
                description: String::new(),
                default_agent_id: None,
                config: json!({}),
                hide_from_git: true,
                clone_url: String::new(),
                host_project_path: String::new(),
                git_settings: json!({}),
                source_type: SourceType::Folder,
                connection_id: None,
                docs_config: json!({}),
                docs_selection: Vec::new(),
            })
            .expect("insert project");
    }

    fn create_agent(&self, verified: bool) -> String {
        let number = AGENT_COUNTER.fetch_add(1, Ordering::SeqCst);
        let mut args = vec![mock_script()];
        if verified {
            args.push("claude-agent-acp".to_string());
        }
        let record = self
            .settings
            .create_agent(AgentInput {
                name: format!("Mock Agent {number}"),
                acp_command: "node".to_string(),
                acp_args: args,
                command: "node".to_string(),
                model: "mock".to_string(),
                active: Some(true),
                ..AgentInput::default()
            })
            .expect("create agent");
        record.id
    }

    fn register(&self, context: Arc<TestContext>) {
        self.service
            .register_context(context)
            .expect("register context");
    }

    fn create_session(
        &self,
        project_id: Option<&str>,
        role: &str,
        agent_id: &str,
        key: &str,
        policy: &str,
    ) -> AgentSessionRecord {
        self.service
            .create_session(CreateSessionInput {
                project_id: project_id.map(str::to_string),
                task_id: None,
                step_ids: Vec::new(),
                role: role.to_string(),
                agent_id: agent_id.to_string(),
                model: String::new(),
                title: None,
                policy: policy.to_string(),
                metadata: json!({"context_key": key}),
            })
            .expect("create session")
    }

    fn events(&self) -> Vec<ChatEvent> {
        self.sink.events()
    }

    fn developer_messages(&self) -> Vec<(i64, String, Vec<Value>, String)> {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                ChatEvent::DeveloperMessage {
                    seq,
                    text,
                    content_blocks,
                    previous_assistant_text,
                    ..
                } => Some((seq, text, content_blocks, previous_assistant_text)),
                _ => None,
            })
            .collect()
    }
}

async fn wait_until<F: FnMut() -> bool>(mut predicate: F, label: &str) {
    for _ in 0..3000 {
        if predicate() {
            return;
        }
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("timed out waiting for {label}");
}

fn wall_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn try_symlink_dir(source: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(source, link).is_ok()
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(source, link).is_ok() {
            return true;
        }
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(source)
            .output()
            .is_ok_and(|output| output.status.success())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (source, link);
        false
    }
}

fn require_symlink_dir_or_skip(source: &Path, link: &Path, test: &str) -> bool {
    if try_symlink_dir(source, link) {
        return true;
    }
    if std::env::var_os("PLANGENT_ALLOW_SYMLINK_SKIP").is_some() {
        eprintln!(
            "SKIPPED {test}: symlink creation is unavailable and PLANGENT_ALLOW_SYMLINK_SKIP is set"
        );
        return false;
    }
    panic!(
        "{test} requires symlink support; set PLANGENT_ALLOW_SYMLINK_SKIP=1 to explicitly skip the physical boundary check"
    );
}

fn read_rule_input(
    scope: RestrictionScope,
    target_id: Option<&str>,
    pattern: &str,
    action: SettingsRestrictionAction,
    title: &str,
) -> RestrictionRuleInput {
    RestrictionRuleInput {
        scope,
        target_id: target_id.map(str::to_string),
        kind: RestrictionRuleKind::ReadFile,
        pattern: pattern.to_string(),
        match_mode: SettingsRestrictionMatchMode::Glob,
        action,
        enabled: true,
        title: title.to_string(),
        description: String::new(),
    }
}

fn command_rule_input(
    pattern: &str,
    action: SettingsRestrictionAction,
    title: &str,
) -> RestrictionRuleInput {
    RestrictionRuleInput {
        scope: RestrictionScope::Global,
        target_id: None,
        kind: RestrictionRuleKind::Command,
        pattern: pattern.to_string(),
        match_mode: SettingsRestrictionMatchMode::Substring,
        action,
        enabled: true,
        title: title.to_string(),
        description: String::new(),
    }
}

fn pending_permissions(service: &ChatService, id: &str) -> Vec<PendingPermission> {
    service.snapshot(id).expect("snapshot").permissions
}

async fn wait_permission(service: &ChatService, id: &str) -> PendingPermission {
    let mut found = None;
    for _ in 0..3000 {
        let permissions = pending_permissions(service, id);
        if let Some(permission) = permissions.into_iter().next() {
            found = Some(permission);
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    found.expect("pending permission")
}

#[tokio::test]
async fn registry_rejects_unknown_context_and_enforces_profiles_and_interception() {
    let fixture = Fixture::new();
    let unknown = fixture
        .service
        .create_session(CreateSessionInput {
            project_id: None,
            task_id: None,
            step_ids: Vec::new(),
            role: "chat".to_string(),
            agent_id: "missing".to_string(),
            model: String::new(),
            title: None,
            policy: "ask".to_string(),
            metadata: json!({"context_key": "missing"}),
        })
        .expect_err("unknown context");
    assert_eq!(unknown.code(), "unknown_context");

    let agent = fixture.create_agent(false);
    let mut fixed_profile = base_profile(PolicyMode::FixedReadOnly, FileAccessMode::Workspace);
    fixed_profile.auto_title = false;
    let fixed = Arc::new(TestContext::new(
        "fixed",
        fixed_profile,
        fixture.work.clone(),
        vec![fixture.work.clone()],
    ));
    fixture.register(fixed.clone());
    let duplicate = fixture.service.register_context(fixed.clone()).unwrap_err();
    assert_eq!(duplicate.code(), "validation");

    let session = fixture.create_session(None, "fixed", &agent, "fixed", "allow-all");
    assert_eq!(session.policy, "read-only");
    assert_eq!(
        session.metadata.get("context_key").and_then(Value::as_str),
        Some("fixed")
    );
    let update_error = fixture
        .service
        .update_session(
            &session.id,
            SessionPatch {
                policy: Some("allow-all".to_string()),
                ..SessionPatch::default()
            },
            false,
        )
        .expect_err("fixed read-only rejects policy changes");
    assert_eq!(update_error.code(), "validation");

    let mut secure_profile = base_profile(PolicyMode::FixedReadOnly, FileAccessMode::Workspace);
    secure_profile.require_verified_fs_interception = true;
    let secure = Arc::new(TestContext::new(
        "secure",
        secure_profile,
        fixture.work.clone(),
        vec![fixture.work.clone()],
    ));
    fixture.register(secure);
    let custom = fixture.create_agent(false);
    let rejected = fixture
        .service
        .create_session(CreateSessionInput {
            project_id: None,
            task_id: None,
            step_ids: Vec::new(),
            role: "secure".to_string(),
            agent_id: custom.clone(),
            model: String::new(),
            title: None,
            policy: "read-only".to_string(),
            metadata: json!({"context_key": "secure"}),
        })
        .expect_err("custom adapter rejected");
    assert_eq!(rejected.code(), "validation");
    assert!(rejected.to_string().contains("не поддерживает"));

    let verified = fixture.create_agent(true);
    let verified_session = fixture.create_session(None, "secure", &verified, "secure", "read-only");
    let switch_rejected = fixture
        .service
        .switch_agent(&verified_session.id, &custom)
        .await
        .expect_err("custom adapter cannot be selected");
    assert_eq!(switch_rejected.code(), "validation");

    let raw = fixture
        .agents
        .create_session(CreateSessionInput {
            project_id: None,
            task_id: None,
            step_ids: Vec::new(),
            role: "secure".to_string(),
            agent_id: custom.clone(),
            model: String::new(),
            title: None,
            policy: "read-only".to_string(),
            metadata: json!({"context_key": "secure"}),
        })
        .expect("raw session");
    let start_rejected = fixture
        .service
        .start_session(&raw.id)
        .await
        .expect_err("start rejects custom adapter");
    assert_eq!(start_rejected.code(), "validation");
    fixture.service.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn prompt_queue_republishes_prepared_turn_and_developer_message() {
    let fixture = Fixture::new();
    let agent = fixture.create_agent(false);
    let context = Arc::new(
        TestContext::new(
            "chat",
            configurable_ask_profile(),
            fixture.work.clone(),
            vec![fixture.work.clone()],
        )
        .with_briefing(""),
    );
    fixture.register(context.clone());
    let session = fixture.create_session(None, "chat", &agent, "chat", "ask");

    let first_content = vec![json!({
        "type": "text",
        "text": "permission",
        "_meta": {"plangent_interview": {"round_seq": 1}}
    })];
    fixture
        .service
        .send_prompt(
            &session.id,
            first_content.clone(),
            SendPromptOptions {
                git_for_turn: false,
                from_developer: true,
            },
        )
        .await
        .expect("send first prompt");

    let permission = wait_permission(&fixture.service, &session.id).await;
    assert_eq!(permission.session_id, session.id);
    let updated = fixture
        .agents
        .get_session(&session.id)
        .expect("session row");
    assert_eq!(updated.status, "waiting");
    assert_eq!(
        updated.metadata.get("awaiting_permission"),
        Some(&Value::Bool(true))
    );
    assert_eq!(
        updated.metadata.get("briefed"),
        Some(&Value::Bool(true)),
        "the first turn marks the session briefed"
    );

    let second_content = vec![json!({
        "type": "text",
        "text": "echo:second",
        "_meta": {"marker": 2}
    })];
    fixture
        .service
        .send_prompt(
            &session.id,
            second_content.clone(),
            SendPromptOptions {
                git_for_turn: false,
                from_developer: true,
            },
        )
        .await
        .expect("queue second prompt");
    let queued = fixture
        .agents
        .queued_prompts(&session.id)
        .expect("queued prompts");
    assert_eq!(queued.len(), 1);
    assert!(queued[0].content.contains("fromDeveloper"));
    assert_eq!(
        fixture
            .service
            .snapshot(&session.id)
            .expect("snapshot")
            .queue
            .len(),
        1
    );
    assert!(fixture.events().iter().any(|event| matches!(
        event,
        ChatEvent::QueueChanged { session_id } if session_id == &session.id
    )));

    fixture
        .service
        .answer_permission(&session.id, &permission.permission_id, "yes")
        .expect("answer allow");
    fixture.service.wait_for_turn_end(&session.id).await;
    wait_until(
        || fixture.developer_messages().len() >= 2,
        "both developer messages",
    )
    .await;

    let calls = context.calls();
    assert_eq!(calls.len(), 2, "prepare_turn runs for each queued turn");
    assert_eq!(calls[0].prompt_text, "permission");
    assert_eq!(calls[1].prompt_text, "echo:second");
    assert!(!calls[0].briefed);
    assert!(
        calls[1].briefed,
        "the session was marked briefed after the first turn"
    );

    let messages = fixture.developer_messages();
    let first = &messages[0];
    assert_eq!(first.1, "permission");
    assert_eq!(first.2[0]["_meta"]["plangent_interview"]["round_seq"], 1);
    assert_eq!(first.3, "");
    let second = &messages[1];
    assert_eq!(second.1, "echo:second");
    assert_eq!(second.2[0]["_meta"]["marker"], 2);
    assert!(
        !second.3.is_empty(),
        "previous assistant reply is captured before the queued message"
    );

    let history = fixture.agents.history(&session.id).expect("history");
    let user_events: Vec<_> = history
        .iter()
        .filter(|event| event.event_type == "user")
        .collect();
    assert_eq!(user_events.len(), 2);
    assert_eq!(
        user_events[0].payload["content"][0]["_meta"]["plangent_interview"]["round_seq"], 1,
        "history keeps original developer content blocks"
    );
    assert_eq!(user_events[1].payload["content"][0]["_meta"]["marker"], 2);

    let snapshot = fixture.service.snapshot(&session.id).expect("snapshot");
    assert!(snapshot.queue.is_empty());
    assert!(snapshot.permissions.is_empty());
    assert!(!fixture.service.turn_active(&session.id));
    fixture.service.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn acp_permission_ask_allow_and_deny_via_answer_permission() {
    let fixture = Fixture::new();
    let agent = fixture.create_agent(false);
    fixture.insert_project("project-1", "Project One", &fixture.work);
    fixture
        .settings
        .create_restriction_rule(command_rule_input(
            "session",
            SettingsRestrictionAction::Ask,
            "Ask shell",
        ))
        .expect("global command rule");
    let context = Arc::new(TestContext::new(
        "chat",
        configurable_ask_profile(),
        fixture.work.clone(),
        vec![fixture.work.clone()],
    ));
    fixture.register(context);
    let session = fixture.create_session(Some("project-1"), "chat", &agent, "chat", "ask");

    fixture
        .service
        .send_prompt(
            &session.id,
            vec![json!({"type": "text", "text": "permission"})],
            SendPromptOptions::default(),
        )
        .await
        .expect("send permission prompt");
    let permission = wait_permission(&fixture.service, &session.id).await;
    let summary = permission
        .restriction_rule
        .as_ref()
        .expect("restriction rule summary");
    assert_eq!(summary.title, "Ask shell");
    assert_eq!(summary.kind, RestrictionKind::Command);
    assert_eq!(summary.action, RestrictionAction::Ask);
    let summary_json = serde_json::to_value(summary).unwrap();
    assert!(summary_json.get("pattern").is_none());
    assert!(!summary_json.to_string().contains("session"));
    fixture
        .service
        .answer_permission(&session.id, &permission.permission_id, "yes")
        .expect("allow");
    fixture.service.wait_for_turn_end(&session.id).await;
    let first_reply = fixture
        .agents
        .history(&session.id)
        .unwrap()
        .into_iter()
        .filter(|event| event.event_type == "assistant")
        .filter_map(|event| {
            event
                .payload
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect::<Vec<_>>()
        .join("");
    assert!(first_reply.contains("selected"));
    assert!(first_reply.contains("yes"));

    fixture
        .service
        .send_prompt(
            &session.id,
            vec![json!({"type": "text", "text": "permission"})],
            SendPromptOptions::default(),
        )
        .await
        .expect("send second permission prompt");
    let second = wait_permission(&fixture.service, &session.id).await;
    fixture
        .service
        .answer_permission(&session.id, &second.permission_id, "no")
        .expect("reject");
    fixture.service.wait_for_turn_end(&session.id).await;
    let second_reply = fixture
        .agents
        .history(&session.id)
        .unwrap()
        .into_iter()
        .filter(|event| event.event_type == "assistant")
        .filter_map(|event| {
            event
                .payload
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect::<Vec<_>>()
        .join("");
    assert!(second_reply.contains("selected"));
    assert!(second_reply.contains("no"));

    let results: Vec<Value> = fixture
        .agents
        .history(&session.id)
        .unwrap()
        .into_iter()
        .filter(|event| event.event_type == "permission_result")
        .map(|event| event.payload)
        .collect();
    assert!(results.iter().any(|payload| payload["optionId"] == "yes"));
    assert!(results.iter().any(|payload| payload["optionId"] == "no"));
    fixture.service.shutdown().await.expect("shutdown");
}

fn native_read_input(cwd: &Path, file: &Path, id: &str) -> Value {
    json!({
        "cwd": cwd.to_string_lossy(),
        "tool_name": "Read",
        "tool_use_id": id,
        "tool_input": {"file_path": file.to_string_lossy()},
    })
}

#[tokio::test]
async fn native_ask_reject_is_cached_for_the_current_turn() {
    let fixture = Fixture::new();
    let agent = fixture.create_agent(false);
    fixture.insert_project("project-1", "Project One", &fixture.work);
    let rule = fixture
        .settings
        .create_restriction_rule(read_rule_input(
            RestrictionScope::Project,
            Some("project-1"),
            "secret.txt",
            SettingsRestrictionAction::Ask,
            "Secret ask",
        ))
        .expect("ask rule");
    let secret = fixture.work.join("secret.txt");
    std::fs::write(&secret, "secret").expect("secret file");
    let context = Arc::new(TestContext::new(
        "chat",
        configurable_ask_profile(),
        fixture.work.clone(),
        vec![fixture.work.clone()],
    ));
    fixture.register(context);
    let session = fixture.create_session(Some("project-1"), "chat", &agent, "chat", "ask");

    fixture
        .service
        .send_prompt(
            &session.id,
            vec![json!({"type": "text", "text": "hold"})],
            SendPromptOptions::default(),
        )
        .await
        .expect("start hold turn");
    wait_until(|| fixture.service.turn_active(&session.id), "active turn").await;

    let token = fixture.config.native_tool_bearer_token.clone();
    let input = native_read_input(&fixture.work, &secret, "call-secret");
    let check_service = fixture.service.clone();
    let check_session = session.id.clone();
    let check_token = token.clone();
    let first_check = tokio::spawn(async move {
        check_service
            .check_native_tool(
                &check_session,
                &check_token,
                input,
                CancellationToken::new(),
            )
            .await
    });
    let permission = wait_permission(&fixture.service, &session.id).await;
    assert_eq!(
        permission
            .restriction_rule
            .as_ref()
            .map(|rule| rule.title.as_str()),
        Some("Secret ask")
    );
    assert!(
        serde_json::to_value(permission.restriction_rule.as_ref().unwrap())
            .unwrap()
            .get("pattern")
            .is_none()
    );
    fixture
        .service
        .answer_permission(&session.id, &permission.permission_id, "reject")
        .expect("reject ask");
    let decision = first_check
        .await
        .expect("join")
        .expect("check result")
        .expect("decision");
    assert!(!decision.allowed);
    assert!(decision
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("Secret ask"));
    assert_eq!(
        fixture
            .service
            .rejected_restriction_rule(&session.id, &rule.id)
            .as_deref(),
        Some("Secret ask")
    );

    let second = fixture
        .service
        .check_native_tool(
            &session.id,
            &token,
            native_read_input(&fixture.work, &secret, "call-secret-2"),
            CancellationToken::new(),
        )
        .await
        .expect("second check")
        .expect("decision");
    assert!(!second.allowed);
    assert!(second
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("The developer did not allow this operation for the current turn"));
    assert!(
        pending_permissions(&fixture.service, &session.id).is_empty(),
        "cached rejection shows no second card"
    );

    fixture
        .service
        .cancel_session(&session.id)
        .await
        .expect("cancel hold");
    fixture.service.wait_for_turn_end(&session.id).await;
    fixture.service.shutdown().await.expect("shutdown");
}

fn command_context_for(work: &Path) -> CommandExecutionContext {
    let mut extra_env = BTreeMap::new();
    extra_env.insert("PLANGENT_UI_TOKEN".to_string(), "secret".to_string());
    extra_env.insert("VITE_PLANGENT_UI_TOKEN".to_string(), "secret".to_string());
    CommandExecutionContext {
        root: work.to_path_buf(),
        writable_roots: vec![work.to_path_buf()],
        extra_read_only_roots: Vec::new(),
        extra_env,
    }
}

#[tokio::test]
async fn run_session_command_strips_tokens_and_cancels_with_the_turn() {
    let fixture = Fixture::new();
    let agent = fixture.create_agent(false);
    let mut profile = base_profile(
        PolicyMode::Configurable {
            default_policy: PermissionPolicy::AllowAll,
        },
        FileAccessMode::Workspace,
    );
    profile.allow_shell_commands = true;
    profile.has_run_command_tool = true;
    let context = Arc::new(
        TestContext::new(
            "shell",
            profile,
            fixture.work.clone(),
            vec![fixture.work.clone()],
        )
        .with_command_context(command_context_for(&fixture.work)),
    );
    fixture.register(context);
    let session = fixture.create_session(None, "shell", &agent, "shell", "allow-all");

    fixture
        .service
        .send_prompt(
            &session.id,
            vec![json!({"type": "text", "text": "hold"})],
            SendPromptOptions::default(),
        )
        .await
        .expect("start hold turn");
    wait_until(|| fixture.service.turn_active(&session.id), "active turn").await;

    let env_check = fixture
        .service
        .run_session_command(
            &session.id,
            SessionCommandInput {
                command: "node -e \"console.log(!process.env.PLANGENT_UI_TOKEN && !process.env.VITE_PLANGENT_UI_TOKEN ? 'stripped' : 'leaked')\""
                    .to_string(),
                cwd: None,
                heavy: false,
                timeout_seconds: 60,
            },
            CancellationToken::new(),
        )
        .await
        .expect("run env check");
    assert_eq!(env_check.exit_code, Some(0));
    assert!(
        env_check.output.contains("stripped"),
        "output: {}",
        env_check.output
    );
    let slice = fixture
        .service
        .read_session_command_output(
            &session.id,
            CommandLogQuery {
                owner: "someone-else".to_string(),
                command_id: env_check.id.clone(),
                grep: Some("stripped".to_string()),
                from: None,
                count: None,
                max_chars: None,
            },
        )
        .expect("read command log");
    assert!(slice.text.contains("stripped"), "log: {}", slice.text);
    let foreign = fixture
        .service
        .read_session_command_output(
            "another-session",
            CommandLogQuery {
                owner: session.id.clone(),
                command_id: env_check.id.clone(),
                grep: None,
                from: None,
                count: None,
                max_chars: None,
            },
        )
        .expect_err("logs are owner-scoped");
    assert_eq!(foreign.code(), "not_found");
    let invalid_range = fixture
        .service
        .read_session_command_output(
            &session.id,
            CommandLogQuery {
                owner: session.id.clone(),
                command_id: env_check.id.clone(),
                grep: None,
                from: Some(0),
                count: None,
                max_chars: None,
            },
        )
        .expect_err("zero range rejected");
    assert_eq!(invalid_range.code(), "validation");

    let outside_error = fixture
        .service
        .run_session_command(
            &session.id,
            SessionCommandInput {
                command: "node -e \"console.log('should not run')\"".to_string(),
                cwd: Some("../".to_string()),
                heavy: false,
                timeout_seconds: 60,
            },
            CancellationToken::new(),
        )
        .await
        .expect_err("outside cwd rejected");
    assert_eq!(outside_error.code(), "validation");

    let long_service = fixture.service.clone();
    let session_id = session.id.clone();
    let running = tokio::spawn(async move {
        long_service
            .run_session_command(
                &session_id,
                SessionCommandInput {
                    command: "node -e \"setTimeout(function(){}, 30000)\"".to_string(),
                    cwd: None,
                    heavy: false,
                    timeout_seconds: 60,
                },
                CancellationToken::new(),
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(250)).await;
    fixture
        .service
        .cancel_session(&session.id)
        .await
        .expect("cancel turn");
    let result = running.await.expect("join").expect("command result");
    assert!(result.cancelled, "result: {result:?}");
    fixture.service.wait_for_turn_end(&session.id).await;
    assert!(!fixture.service.turn_active(&session.id));
    fixture.service.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn cancel_and_close_cancel_pending_permissions_and_clear_turn_state() {
    let fixture = Fixture::new();
    let agent = fixture.create_agent(false);
    fixture.insert_project("project-1", "Project One", &fixture.work);
    fixture
        .settings
        .create_restriction_rule(read_rule_input(
            RestrictionScope::Project,
            Some("project-1"),
            "secret.txt",
            SettingsRestrictionAction::Ask,
            "Secret ask",
        ))
        .expect("ask rule");
    let secret = fixture.work.join("secret.txt");
    std::fs::write(&secret, "secret").expect("secret file");
    let context = Arc::new(TestContext::new(
        "chat",
        configurable_ask_profile(),
        fixture.work.clone(),
        vec![fixture.work.clone()],
    ));
    fixture.register(context);
    let token = fixture.config.native_tool_bearer_token.clone();

    let cancelled_session =
        fixture.create_session(Some("project-1"), "chat", &agent, "chat", "ask");
    fixture
        .service
        .send_prompt(
            &cancelled_session.id,
            vec![json!({"type": "text", "text": "hold"})],
            SendPromptOptions::default(),
        )
        .await
        .expect("start hold");
    wait_until(
        || fixture.service.turn_active(&cancelled_session.id),
        "active hold turn",
    )
    .await;
    let check_service = fixture.service.clone();
    let check_session = cancelled_session.id.clone();
    let check_token = token.clone();
    let check_work = fixture.work.clone();
    let check_secret = secret.clone();
    let pending_check = tokio::spawn(async move {
        check_service
            .check_native_tool(
                &check_session,
                &check_token,
                native_read_input(&check_work, &check_secret, "call-cancel"),
                CancellationToken::new(),
            )
            .await
    });
    let permission = wait_permission(&fixture.service, &cancelled_session.id).await;
    fixture
        .service
        .cancel_session(&cancelled_session.id)
        .await
        .expect("cancel_session");
    let decision = pending_check
        .await
        .expect("join")
        .expect("result")
        .expect("decision");
    assert!(!decision.allowed);
    fixture
        .service
        .wait_for_turn_end(&cancelled_session.id)
        .await;
    assert!(pending_permissions(&fixture.service, &cancelled_session.id).is_empty());
    assert!(!fixture.service.turn_active(&cancelled_session.id));
    let result_events: Vec<Value> = fixture
        .agents
        .history(&cancelled_session.id)
        .unwrap()
        .into_iter()
        .filter(|event| event.event_type == "permission_result")
        .map(|event| event.payload)
        .collect();
    assert!(result_events.iter().any(|payload| {
        payload["permissionId"] == permission.permission_id.as_str() && payload["cancelled"] == true
    }));

    let closed_session = fixture.create_session(Some("project-1"), "chat", &agent, "chat", "ask");
    fixture
        .service
        .send_prompt(
            &closed_session.id,
            vec![json!({"type": "text", "text": "hold"})],
            SendPromptOptions::default(),
        )
        .await
        .expect("start hold");
    wait_until(
        || fixture.service.turn_active(&closed_session.id),
        "active hold turn",
    )
    .await;
    let check_service = fixture.service.clone();
    let check_session = closed_session.id.clone();
    let check_token = token.clone();
    let check_work = fixture.work.clone();
    let check_secret = secret.clone();
    let closed_check = tokio::spawn(async move {
        check_service
            .check_native_tool(
                &check_session,
                &check_token,
                native_read_input(&check_work, &check_secret, "call-close"),
                CancellationToken::new(),
            )
            .await
    });
    let closed_permission = wait_permission(&fixture.service, &closed_session.id).await;
    fixture
        .service
        .close_session(&closed_session.id)
        .await
        .expect("close_session");
    let closed_decision = closed_check
        .await
        .expect("join")
        .expect("result")
        .expect("decision");
    assert!(!closed_decision.allowed);
    let snapshot = fixture
        .service
        .snapshot(&closed_session.id)
        .expect("snapshot after close");
    assert!(snapshot.permissions.is_empty());
    assert!(!fixture.service.turn_active(&closed_session.id));
    assert!(!fixture.service.is_live(&closed_session.id));
    assert_eq!(snapshot.session.status, "ready");
    let closed_events: Vec<Value> = fixture
        .agents
        .history(&closed_session.id)
        .unwrap()
        .into_iter()
        .filter(|event| event.event_type == "permission_result")
        .map(|event| event.payload)
        .collect();
    assert!(closed_events.iter().any(|payload| {
        payload["permissionId"] == closed_permission.permission_id.as_str()
            && payload["cancelled"] == true
    }));
    fixture.service.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn all_projects_read_only_uses_owner_project_rules_and_blocks_escape() {
    let fixture = Fixture::new();
    let project_a = fixture.root.join("project-a");
    let project_b = fixture.root.join("project-b");
    let outside = fixture.root.join("outside");
    for directory in [&project_a, &project_b, &outside] {
        std::fs::create_dir_all(directory).expect("project dir");
    }
    fixture.insert_project("project-a", "Project A", &project_a);
    fixture.insert_project("project-b", "Project B", &project_b);
    let allowed_a = project_a.join("allowed.txt");
    let secret_a = project_a.join("secret.txt");
    let allowed_b = project_b.join("allowed.txt");
    let secret_b = project_b.join("secret.txt");
    let outside_file = outside.join("secret.txt");
    for file in [&allowed_a, &secret_a, &allowed_b, &secret_b, &outside_file] {
        std::fs::write(file, "content").expect("write file");
    }
    fixture
        .settings
        .create_restriction_rule(read_rule_input(
            RestrictionScope::Project,
            Some("project-a"),
            "secret.txt",
            SettingsRestrictionAction::Deny,
            "A secret",
        ))
        .expect("deny rule A");
    fixture
        .settings
        .create_restriction_rule(read_rule_input(
            RestrictionScope::Project,
            Some("project-b"),
            "secret.txt",
            SettingsRestrictionAction::Ask,
            "B secret",
        ))
        .expect("ask rule B");

    let work = fixture.root.join("assistant-work");
    std::fs::create_dir_all(&work).expect("assistant work dir");
    let mut profile = base_profile(
        PolicyMode::FixedReadOnly,
        FileAccessMode::AllProjectsReadOnly,
    );
    profile.require_verified_fs_interception = true;
    profile.allow_agent_switch = true;
    profile.auto_title = true;
    let context = Arc::new(TestContext::new(
        "assistant",
        profile,
        work.clone(),
        Vec::new(),
    ));
    fixture.register(context);
    let agent = fixture.create_agent(true);
    let session = fixture.create_session(None, "assistant", &agent, "assistant", "read-only");
    assert_eq!(session.project_id, None);

    fixture
        .service
        .send_prompt(
            &session.id,
            vec![json!({"type": "text", "text": "hold"})],
            SendPromptOptions::default(),
        )
        .await
        .expect("start hold");
    wait_until(|| fixture.service.turn_active(&session.id), "active turn").await;

    let token = fixture.config.native_tool_bearer_token.clone();
    let check = |path: PathBuf, id: &str| {
        let id = id.to_string();
        let service = fixture.service.clone();
        let token = token.clone();
        let session_id = session.id.clone();
        let work = work.clone();
        async move {
            service
                .check_native_tool(
                    &session_id,
                    &token,
                    native_read_input(&work, &path, &id),
                    CancellationToken::new(),
                )
                .await
                .expect("check")
                .expect("decision")
        }
    };

    let allowed = check(allowed_a.clone(), "call-a-allowed").await;
    assert!(allowed.allowed);
    let denied_a = check(secret_a.clone(), "call-a-secret").await;
    assert!(!denied_a.allowed);
    assert!(denied_a
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("A secret"));
    let decision_b = check(allowed_b.clone(), "call-b-allowed").await;
    assert!(decision_b.allowed);
    let outside_decision = check(outside_file.clone(), "call-outside").await;
    assert!(!outside_decision.allowed);
    assert!(outside_decision
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("outside"));

    let link = project_a.join("escape");
    if require_symlink_dir_or_skip(
        &outside,
        &link,
        "assistant_read_scope_reports_branching_enforces_redaction_and_checks_symlinks",
    ) {
        let escaped = link.join("secret.txt");
        let escaped_decision = check(escaped, "call-symlink").await;
        assert!(!escaped_decision.allowed);
        assert!(escaped_decision
            .reason
            .as_deref()
            .unwrap_or("")
            .contains("outside"));
    }

    let ask_service = fixture.service.clone();
    let ask_token = token.clone();
    let ask_session = session.id.clone();
    let ask_work = work.clone();
    let ask_path = secret_b.clone();
    let ask = tokio::spawn(async move {
        ask_service
            .check_native_tool(
                &ask_session,
                &ask_token,
                native_read_input(&ask_work, &ask_path, "call-b-secret"),
                CancellationToken::new(),
            )
            .await
    });
    let permission = wait_permission(&fixture.service, &session.id).await;
    let summary = permission.restriction_rule.as_ref().expect("rule summary");
    assert_eq!(summary.title, "B secret");
    assert_eq!(summary.action, RestrictionAction::Ask);
    assert!(serde_json::to_value(summary)
        .unwrap()
        .get("pattern")
        .is_none());
    fixture
        .service
        .answer_permission(&session.id, &permission.permission_id, "allow")
        .expect("allow B secret");
    let ask_decision = ask.await.expect("join").expect("result").expect("decision");
    assert!(ask_decision.allowed);

    let bridge = fixture.service.agent_bridge();
    let fs_denied = bridge
        .authorize_fs(
            &session.id,
            FsAuthRequest {
                operation: FsOperation::Read,
                path: secret_a.clone(),
            },
        )
        .await
        .expect("fs authorization");
    assert!(matches!(fs_denied, FsAuthDecision::Deny { .. }));
    let fs_allowed = bridge
        .authorize_fs(
            &session.id,
            FsAuthRequest {
                operation: FsOperation::Read,
                path: allowed_b.clone(),
            },
        )
        .await
        .expect("fs authorization");
    assert_eq!(fs_allowed, FsAuthDecision::Allow);
    let fs_outside = bridge
        .authorize_fs(
            &session.id,
            FsAuthRequest {
                operation: FsOperation::Read,
                path: outside_file.clone(),
            },
        )
        .await
        .expect("fs authorization");
    assert!(matches!(fs_outside, FsAuthDecision::Deny { .. }));
    if link.exists() {
        let fs_symlink = bridge
            .authorize_fs(
                &session.id,
                FsAuthRequest {
                    operation: FsOperation::Read,
                    path: link.join("secret.txt"),
                },
            )
            .await
            .expect("fs authorization");
        assert!(matches!(fs_symlink, FsAuthDecision::Deny { .. }));
    }
    let permission_response_a = bridge
        .authorize_permission(
            &session.id,
            PermissionAuthRequest {
                tool_call: json!({
                    "toolCallId": "acp-a-secret",
                    "kind": "read",
                    "title": "Read file",
                    "locations": [{"path": secret_a.to_string_lossy()}],
                    "rawInput": {"file_path": secret_a.to_string_lossy()}
                }),
                options: vec![
                    json!({"optionId": "allow", "kind": "allow_once"}),
                    json!({"optionId": "reject", "kind": "reject_once"}),
                ],
            },
        )
        .await
        .expect("permission");
    assert!(permission_response_a
        ._meta
        .as_ref()
        .and_then(|meta| meta.get("reason"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .contains("A secret"));

    fixture
        .service
        .cancel_session(&session.id)
        .await
        .expect("cancel hold");
    fixture.service.wait_for_turn_end(&session.id).await;
    fixture.service.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn git_action_uses_turn_approval_or_card_and_enable_execution_updates_policy() {
    let fixture = Fixture::new();
    let agent = fixture.create_agent(false);
    fixture.insert_project("project-git", "Git Project", &fixture.work);
    let mut profile = configurable_ask_profile();
    profile.allow_git_for_turn = true;
    profile.has_git_action_tool = true;
    let context = Arc::new(TestContext::new(
        "git",
        profile,
        fixture.work.clone(),
        vec![fixture.work.clone()],
    ));
    fixture.register(context);
    let session = fixture.create_session(Some("project-git"), "git", &agent, "git", "ask");

    fixture
        .service
        .send_prompt(
            &session.id,
            vec![json!({"type": "text", "text": "hold"})],
            SendPromptOptions {
                git_for_turn: true,
                from_developer: false,
            },
        )
        .await
        .expect("start approved git turn");
    wait_until(|| fixture.service.turn_active(&session.id), "active turn").await;
    let approved = fixture
        .service
        .authorize_git_action(&session.id, "Commit changes", CancellationToken::new())
        .await
        .expect("authorize git action");
    assert!(approved);
    assert!(fixture
        .agents
        .history(&session.id)
        .unwrap()
        .iter()
        .any(|event| event.event_type == "notice" && event.payload["text"] == "Commit changes"));
    fixture
        .service
        .cancel_session(&session.id)
        .await
        .expect("cancel turn");
    fixture.service.wait_for_turn_end(&session.id).await;

    let second = fixture.create_session(Some("project-git"), "git", &agent, "git", "ask");
    fixture
        .service
        .send_prompt(
            &second.id,
            vec![json!({"type": "text", "text": "hold"})],
            SendPromptOptions::default(),
        )
        .await
        .expect("start non-approved git turn");
    wait_until(|| fixture.service.turn_active(&second.id), "active turn").await;
    let service = fixture.service.clone();
    let session_id = second.id.clone();
    let pending = tokio::spawn(async move {
        service
            .authorize_git_action(&session_id, "Push branch", CancellationToken::new())
            .await
    });
    let permission = wait_permission(&fixture.service, &second.id).await;
    assert!(permission.restriction_rule.is_none());
    fixture
        .service
        .answer_permission(&second.id, &permission.permission_id, "allow")
        .expect("allow push");
    assert!(pending.await.expect("join").expect("authorize result"));
    fixture
        .service
        .cancel_session(&second.id)
        .await
        .expect("cancel turn");
    fixture.service.wait_for_turn_end(&second.id).await;

    let execution = fixture.create_session(None, "git", &agent, "git", "read-only");
    fixture
        .agents
        .update_session(
            &execution.id,
            SessionPatch {
                metadata: Some(json!({
                    "context_key": "git",
                    "modes": {"availableModes": [
                        {"id": "default"},
                        {"id": "workspace-write"},
                        {"id": "read-only"},
                        {"id": "bypassPermissions"}
                    ]}
                })),
                ..SessionPatch::default()
            },
            false,
        )
        .expect("modes metadata");
    fixture
        .service
        .enable_execution(&execution.id, PermissionPolicy::AllowAll)
        .await
        .expect("enable execution");
    let updated = fixture
        .agents
        .get_session(&execution.id)
        .expect("updated session");
    assert_eq!(updated.policy, "allow-all");
    assert_eq!(updated.status, "ready");
    assert_eq!(
        updated
            .metadata
            .get("preferredMode")
            .and_then(Value::as_str),
        Some("workspace-write")
    );

    fixture
        .service
        .update_agent_title(&execution.id, "  Agent   Title  ")
        .expect("update title");
    let renamed = fixture
        .agents
        .get_session(&execution.id)
        .expect("renamed session");
    assert_eq!(renamed.title, "Agent Title");
    assert_eq!(
        renamed.metadata.get("titleSource").and_then(Value::as_str),
        Some("agent")
    );
    fixture.service.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn stop_idle_sessions_releases_live_sessions_and_shutdown_clears_state() {
    let fixture = Fixture::new();
    let agent = fixture.create_agent(false);
    let mut profile = configurable_ask_profile();
    profile.idle_policy = SessionIdlePolicy {
        idle_timeout_ms: 60_000,
        work_finished_idle_timeout_ms: 60_000,
    };
    let context = Arc::new(TestContext::new(
        "idle",
        profile,
        fixture.work.clone(),
        vec![fixture.work.clone()],
    ));
    fixture.register(context);
    let session = fixture.create_session(None, "idle", &agent, "idle", "ask");
    fixture
        .service
        .start_session(&session.id)
        .await
        .expect("boot session");
    assert!(fixture.service.is_live(&session.id));
    fixture
        .service
        .stop_idle_sessions(Some(wall_now_ms() + 120_000))
        .await;
    assert!(!fixture.service.is_live(&session.id));

    let active = fixture.create_session(None, "idle", &agent, "idle", "ask");
    fixture
        .service
        .send_prompt(
            &active.id,
            vec![json!({"type": "text", "text": "hold"})],
            SendPromptOptions::default(),
        )
        .await
        .expect("start hold");
    wait_until(|| fixture.service.turn_active(&active.id), "active turn").await;
    fixture.service.shutdown().await.expect("shutdown");
    assert!(!fixture.service.turn_active(&active.id));
    assert!(!fixture.service.is_live(&active.id));
}

#[tokio::test]
async fn cancelled_preparation_cannot_launch_prompt_or_clear_new_turn() {
    let fixture = Fixture::new();
    let agent = fixture.create_agent(false);
    let gate = Arc::new(PrepareGate::new(false));
    let context = Arc::new(
        TestContext::new(
            "chat",
            configurable_ask_profile(),
            fixture.work.clone(),
            vec![fixture.work.clone()],
        )
        .with_prepare_gate(gate.clone()),
    );
    fixture.register(context);
    let session = fixture.create_session(None, "chat", &agent, "chat", "ask");

    let first_service = fixture.service.clone();
    let first_id = session.id.clone();
    let first = tokio::spawn(async move {
        first_service
            .send_prompt(
                &first_id,
                vec![json!({"type": "text", "text": "first"})],
                SendPromptOptions::default(),
            )
            .await
    });
    gate.entered.notified().await;
    fixture
        .service
        .cancel_session(&session.id)
        .await
        .expect("cancel first");
    fixture
        .service
        .send_prompt(
            &session.id,
            vec![json!({"type": "text", "text": "hold"})],
            SendPromptOptions::default(),
        )
        .await
        .expect("send second");
    wait_until(
        || {
            fixture
                .agents
                .history(&session.id)
                .map(|events| {
                    events.iter().any(|event| {
                        event.event_type == "user"
                            && event.payload.get("text").and_then(Value::as_str) == Some("hold")
                    })
                })
                .unwrap_or(false)
        },
        "second turn started",
    )
    .await;

    gate.release.notify_one();
    tokio::time::timeout(Duration::from_secs(3), first)
        .await
        .expect("first send returns")
        .expect("join")
        .expect("first send ok");
    tokio::time::sleep(Duration::from_millis(100)).await;

    let history = fixture.agents.history(&session.id).expect("history");
    assert!(
        !history.iter().any(|event| {
            event.event_type == "user"
                && event.payload.get("text").and_then(Value::as_str) == Some("first")
        }),
        "the cancelled preparation must not launch its prompt"
    );
    assert!(
        fixture
            .service
            .snapshot(&session.id)
            .expect("snapshot")
            .queue
            .is_empty(),
        "the cancelled preparation must not enqueue its prompt"
    );
    assert!(
        fixture.service.turn_active(&session.id),
        "the newer turn stays active"
    );

    fixture
        .service
        .cancel_session(&session.id)
        .await
        .expect("cancel second");
    fixture.service.wait_for_turn_end(&session.id).await;
    fixture.service.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn cancelled_preparation_failure_cannot_clear_new_turn_permission() {
    let fixture = Fixture::new();
    let agent = fixture.create_agent(false);
    let gate = Arc::new(PrepareGate::new(true));
    let context = Arc::new(
        TestContext::new(
            "chat",
            configurable_ask_profile(),
            fixture.work.clone(),
            vec![fixture.work.clone()],
        )
        .with_prepare_gate(gate.clone()),
    );
    fixture.register(context);
    let session = fixture.create_session(None, "chat", &agent, "chat", "ask");

    let first_service = fixture.service.clone();
    let first_id = session.id.clone();
    let first = tokio::spawn(async move {
        first_service
            .send_prompt(
                &first_id,
                vec![json!({"type": "text", "text": "first"})],
                SendPromptOptions::default(),
            )
            .await
    });
    gate.entered.notified().await;
    fixture
        .service
        .cancel_session(&session.id)
        .await
        .expect("cancel first");
    fixture
        .service
        .send_prompt(
            &session.id,
            vec![json!({"type": "text", "text": "permission"})],
            SendPromptOptions::default(),
        )
        .await
        .expect("send second");
    let permission = wait_permission(&fixture.service, &session.id).await;

    gate.release.notify_one();
    let first_result = tokio::time::timeout(Duration::from_secs(3), first)
        .await
        .expect("first send returns")
        .expect("join");
    assert!(
        first_result.is_err(),
        "the cancelled preparation still fails"
    );

    let pending = pending_permissions(&fixture.service, &session.id);
    assert_eq!(
        pending
            .iter()
            .map(|entry| entry.permission_id.as_str())
            .collect::<Vec<_>>(),
        vec![permission.permission_id.as_str()],
        "the newer turn keeps its pending permission"
    );
    fixture
        .service
        .answer_permission(&session.id, &permission.permission_id, "yes")
        .expect("answer new turn permission");
    fixture.service.wait_for_turn_end(&session.id).await;
    fixture.service.shutdown().await.expect("shutdown");
}
