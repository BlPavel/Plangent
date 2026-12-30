//! Integration tests of the SQLite agent session repository.

use std::thread;

use plangent_agents::models::{AgentsError, CreateSessionInput, SessionEventRecord, SessionPatch};
use plangent_agents::repositories::sqlite::{
    init_sessions, init_sqlite_schema, SqliteAgentSessionsRepository, RESTART_REASON,
};
use plangent_agents::repositories::AgentSessionsRepository;
use plangent_agents::test_support::MockReviewSessionCleaner;
use plangent_platform::db::sqlite::SqliteDatabase;
use serde_json::{json, Value};

fn database() -> SqliteDatabase {
    let db = SqliteDatabase::open_in_memory().expect("open database");
    init_sqlite_schema(&db).expect("schema fixture");
    db
}

fn repository(db: &SqliteDatabase) -> SqliteAgentSessionsRepository {
    SqliteAgentSessionsRepository::new(db.clone())
}

fn create_input(project: &str, role: &str, agent: &str) -> CreateSessionInput {
    CreateSessionInput {
        project_id: Some(project.to_string()),
        task_id: None,
        step_ids: Vec::new(),
        role: role.to_string(),
        agent_id: agent.to_string(),
        model: String::new(),
        title: None,
        policy: "ask".to_string(),
        metadata: Value::Null,
    }
}

fn set_status(repo: &SqliteAgentSessionsRepository, id: &str, status: &str, reason: &str) {
    repo.update_session(
        id,
        &SessionPatch {
            status: Some(status.to_string()),
            reason: Some(reason.to_string()),
            ..SessionPatch::default()
        },
    )
    .expect("update status");
}

#[test]
fn schema_fixture_is_idempotent_and_init_sessions_restores_interrupted_roles() {
    let db = SqliteDatabase::open_in_memory().expect("open database");
    init_sqlite_schema(&db).expect("first schema");
    init_sqlite_schema(&db).expect("second schema");
    let repo = repository(&db);

    let reviewer = repo
        .create_session(&create_input("project-1", "task-reviewer", "agent-a"))
        .expect("reviewer");
    set_status(&repo, &reviewer.id, "starting", "old");
    let fixer = repo
        .create_session(&create_input("project-1", "code-fixer", "agent-a"))
        .expect("fixer");
    set_status(&repo, &fixer.id, "thinking", "old");
    let resolver = repo
        .create_session(&create_input("project-1", "conflict-resolver", "agent-a"))
        .expect("resolver");
    set_status(&repo, &resolver.id, "waiting", "old");
    let chat = repo
        .create_session(&create_input("project-1", "chat", "agent-a"))
        .expect("chat");
    set_status(&repo, &chat.id, "thinking", "old");
    let executor = repo
        .create_session(&create_input("project-1", "executor", "agent-a"))
        .expect("executor");
    // `starting` is the default status of a freshly created session.
    let ready_chat = repo
        .create_session(&create_input("project-1", "chat", "agent-a"))
        .expect("ready chat");
    set_status(&repo, &ready_chat.id, "ready", "keep-me");
    let complete_chat = repo
        .create_session(&create_input("project-1", "chat", "agent-a"))
        .expect("complete chat");
    set_status(&repo, &complete_chat.id, "complete", "done");

    repo.init_sessions().expect("init sessions");
    // The free function is the same operation and remains idempotent.
    init_sessions(&db).expect("init sessions again");

    let reviewer = repo.get_session(&reviewer.id).expect("reviewer");
    assert_eq!(reviewer.status, "error");
    assert_eq!(reviewer.reason, RESTART_REASON);
    let fixer = repo.get_session(&fixer.id).expect("fixer");
    assert_eq!(fixer.status, "ready");
    assert_eq!(fixer.reason, RESTART_REASON);
    let resolver = repo.get_session(&resolver.id).expect("resolver");
    assert_eq!(resolver.status, "ready");
    assert_eq!(resolver.reason, RESTART_REASON);
    let chat = repo.get_session(&chat.id).expect("chat");
    assert_eq!(chat.status, "waiting");
    assert_eq!(chat.reason, RESTART_REASON);
    let executor = repo.get_session(&executor.id).expect("executor");
    assert_eq!(executor.status, "waiting");
    assert_eq!(executor.reason, RESTART_REASON);

    let ready = repo.get_session(&ready_chat.id).expect("ready");
    assert_eq!(ready.status, "ready");
    assert_eq!(ready.reason, "keep-me");
    let complete = repo.get_session(&complete_chat.id).expect("complete");
    assert_eq!(complete.status, "complete");
    assert_eq!(complete.reason, "done");
}

#[test]
fn init_sessions_does_not_own_production_ddl() {
    let db = SqliteDatabase::open_in_memory().expect("open database");
    let error = init_sessions(&db).expect_err("schema was not created");
    assert_eq!(error.code(), "internal");
    assert!(error.to_string().contains("agent_sessions"));

    let repo = repository(&db);
    let error = repo.init_sessions().expect_err("schema was not created");
    assert!(matches!(error, AgentsError::Internal { .. }));
}

#[test]
fn session_crud_updates_lists_and_last_message_activity() {
    let db = database();
    let repo = repository(&db);

    let mut first_input = create_input("project-1", "chat", "agent-codex");
    first_input.task_id = Some("task-1".to_string());
    first_input.step_ids = vec!["p1".to_string(), "p2".to_string()];
    first_input.model = "gpt-5".to_string();
    first_input.title = Some("Named chat".to_string());
    first_input.metadata = json!({"existing": true});
    let first = repo.create_session(&first_input).expect("create first");
    assert_eq!(first.status, "starting");
    assert_eq!(first.title, "Named chat");
    assert_eq!(first.step_ids, vec!["p1", "p2"]);
    assert_eq!(first.model, "gpt-5");
    assert_eq!(first.acp_session_id, None);
    assert_eq!(first.metadata["existing"], json!(true));
    assert_eq!(first.metadata["titleSource"], json!("custom"));
    assert!(!first.created_at.is_empty());
    assert!(!first.updated_at.is_empty());
    assert_eq!(first.last_message_at, None);

    let second = repo
        .create_session(&create_input("project-2", "executor", "agent-claude"))
        .expect("create second");
    assert_eq!(second.title, "Новый чат");
    assert_eq!(second.metadata, json!({}));
    assert_eq!(second.task_id, None);

    let missing = repo.get_session("missing").expect_err("missing");
    assert!(matches!(missing, AgentsError::NotFound { .. }));
    assert_eq!(missing.to_string(), "Сессия не найдена");

    let updated = repo
        .update_session(
            &first.id,
            &SessionPatch {
                title: Some("Renamed".to_string()),
                status: Some("thinking".to_string()),
                reason: Some("working".to_string()),
                agent_id: Some("agent-claude".to_string()),
                model: Some("claude".to_string()),
                acp_session_id: Some("acp-1".to_string()),
                policy: Some("allow-edits".to_string()),
                metadata: Some(json!({"titleSource": "manual"})),
            },
        )
        .expect("update");
    assert_eq!(updated.title, "Renamed");
    assert_eq!(updated.status, "thinking");
    assert_eq!(updated.reason, "working");
    assert_eq!(updated.agent_id, "agent-claude");
    assert_eq!(updated.model, "claude");
    assert_eq!(updated.acp_session_id.as_deref(), Some("acp-1"));
    assert_eq!(updated.policy, "allow-edits");
    assert_eq!(updated.metadata, json!({"titleSource": "manual"}));
    assert_eq!(
        repo.update_session(&first.id, &SessionPatch::default())
            .expect("empty patch"),
        updated
    );
    let missing_update = repo
        .update_session("missing", &SessionPatch::default())
        .expect_err("missing update");
    assert!(matches!(missing_update, AgentsError::NotFound { .. }));

    let all = repo.list_sessions(None).expect("list all");
    assert_eq!(
        all.iter()
            .map(|session| session.id.as_str())
            .collect::<Vec<_>>(),
        vec![second.id.as_str(), first.id.as_str()]
    );
    let project_one = repo.list_sessions(Some("project-1")).expect("project");
    assert_eq!(
        project_one
            .iter()
            .map(|session| session.id.as_str())
            .collect::<Vec<_>>(),
        vec![first.id.as_str()]
    );
    assert!(repo
        .list_task_sessions("project-2", "task-1")
        .expect("none")
        .is_empty());

    // Events of different types update last_message_at only for chat sessions
    // and only for the latest user/assistant message.
    let user_event = repo
        .add_event(&first.id, "user", json!({"text": "hello"}))
        .expect("user event");
    std::thread::sleep(std::time::Duration::from_millis(20));
    let assistant_event = repo
        .add_event(&first.id, "assistant", json!({"text": "hi"}))
        .expect("assistant event");
    let _tool_event = repo
        .add_event(&first.id, "tool_call", json!({"toolCallId": "call-1"}))
        .expect("tool event");
    let task_chat = repo
        .list_task_sessions("project-1", "task-1")
        .expect("task sessions");
    assert_eq!(task_chat.len(), 1);
    assert_eq!(
        task_chat[0].last_message_at.as_deref(),
        Some(assistant_event.created_at.as_str())
    );
    assert_ne!(
        task_chat[0].last_message_at.as_deref(),
        Some(user_event.created_at.as_str())
    );

    let mut executor_input = create_input("project-1", "executor", "agent-claude");
    executor_input.task_id = Some("task-1".to_string());
    let executor = repo.create_session(&executor_input).expect("executor");
    repo.add_event(&executor.id, "assistant", json!({"text": "done"}))
        .expect("assistant event");
    let task_sessions = repo
        .list_task_sessions("project-1", "task-1")
        .expect("task sessions");
    assert_eq!(task_sessions.len(), 2);
    let executor_record = task_sessions
        .iter()
        .find(|session| session.id == executor.id)
        .expect("executor listed");
    assert_eq!(executor_record.last_message_at, None);
}

#[test]
fn delete_session_clears_review_reference_and_removes_related_rows() {
    let db = database();
    let repo = repository(&db);
    let session = repo
        .create_session(&create_input("project-1", "chat", "agent-a"))
        .expect("session");
    repo.add_event(&session.id, "assistant", json!({"text": "hello"}))
        .expect("event");
    repo.enqueue_prompt(&session.id, "queued").expect("queued");
    let cleaner = MockReviewSessionCleaner::new();
    repo.delete_session(&session.id, &cleaner).expect("delete");
    assert_eq!(cleaner.cleared_ids(), vec![session.id.clone()]);
    assert!(matches!(
        repo.get_session(&session.id).expect_err("deleted"),
        AgentsError::NotFound { .. }
    ));
    assert!(repo.queued_prompts(&session.id).expect("queue").is_empty());
    db.with_connection(|conn| {
        let events: i64 =
            conn.query_row("SELECT COUNT(*) FROM agent_session_events", [], |row| {
                row.get(0)
            })?;
        let queue: i64 = conn.query_row("SELECT COUNT(*) FROM agent_prompt_queue", [], |row| {
            row.get(0)
        })?;
        assert_eq!(events, 0);
        assert_eq!(queue, 0);
        Ok(())
    })
    .expect("cascade counts");

    let failing = MockReviewSessionCleaner::new();
    failing.fail_with("review cleanup failed");
    let kept = repo
        .create_session(&create_input("project-1", "chat", "agent-a"))
        .expect("kept session");
    let error = repo
        .delete_session(&kept.id, &failing)
        .expect_err("cleaner failure");
    assert!(error.to_string().contains("review cleanup failed"));
    assert!(repo.get_session(&kept.id).is_ok());
}

#[test]
fn events_have_atomic_monotonic_sequences_and_tool_call_payload_lookup() {
    let db = database();
    let repo = repository(&db);
    let session = repo
        .create_session(&create_input("project-1", "chat", "agent-a"))
        .expect("session");
    let first = repo
        .add_event(&session.id, "user", json!({"text": "one"}))
        .expect("first");
    let second = repo
        .add_event(&session.id, "assistant", json!({"text": "two"}))
        .expect("second");
    let third = repo
        .add_event(
            &session.id,
            "tool_call",
            json!({"toolCallId": "call-1", "status": "pending"}),
        )
        .expect("third");
    assert_eq!((first.seq, second.seq, third.seq), (1, 2, 3));
    assert!(!first.created_at.is_empty());
    assert!(first.created_at.contains('T'));
    assert!(first.created_at.ends_with('Z'));

    let history = repo.history(&session.id).expect("history");
    assert_eq!(
        history
            .iter()
            .map(|event| (event.seq, event.event_type.as_str()))
            .collect::<Vec<_>>(),
        vec![(1, "user"), (2, "assistant"), (3, "tool_call")]
    );
    assert_eq!(history[0].payload, json!({"text": "one"}));
    assert!(matches!(
        repo.history("missing").expect_err("missing history"),
        AgentsError::NotFound { .. }
    ));

    repo.add_event(
        &session.id,
        "tool_call",
        json!({"toolCallId": "call-1", "status": "completed"}),
    )
    .expect("tool update");
    repo.add_event(
        &session.id,
        "tool_call",
        json!({"toolCallId": "call-2", "status": "pending"}),
    )
    .expect("other tool");
    let payload = repo
        .tool_call_payload(&session.id, "call-1")
        .expect("tool payload")
        .expect("found");
    assert_eq!(payload["status"], json!("completed"));
    assert_eq!(
        repo.tool_call_payload(&session.id, "missing")
            .expect("lookup"),
        None
    );

    let concurrent_session = repo
        .create_session(&create_input("project-1", "executor", "agent-b"))
        .expect("concurrent session");
    let mut handles = Vec::new();
    for worker in 0..4 {
        let repo = repo.clone();
        let session_id = concurrent_session.id.clone();
        handles.push(thread::spawn(move || {
            let mut sequences = Vec::new();
            for item in 0..10 {
                let event = repo
                    .add_event(
                        &session_id,
                        "assistant",
                        json!({"worker": worker, "item": item}),
                    )
                    .expect("concurrent event");
                sequences.push(event.seq);
            }
            sequences
        }));
    }
    let mut sequences: Vec<i64> = Vec::new();
    for handle in handles {
        sequences.extend(handle.join().expect("worker join"));
    }
    sequences.sort_unstable();
    assert_eq!(sequences, (1..=40).collect::<Vec<i64>>());
    let history: Vec<SessionEventRecord> = repo.history(&concurrent_session.id).expect("history");
    assert_eq!(history.len(), 40);
    assert_eq!(
        history.iter().map(|event| event.seq).collect::<Vec<_>>(),
        (1..=40).collect::<Vec<i64>>()
    );
}

#[test]
fn prompt_queue_options_cache_and_deleted_agent_metadata() {
    let db = database();
    let repo = repository(&db);
    let session = repo
        .create_session(&create_input("project-1", "chat", "agent-a"))
        .expect("session");
    assert!(repo.queued_prompts(&session.id).expect("empty").is_empty());
    let first = repo
        .enqueue_prompt(&session.id, "first")
        .expect("first prompt");
    let second = repo
        .enqueue_prompt(&session.id, "second")
        .expect("second prompt");
    assert_ne!(first.id, second.id);
    let queued = repo.queued_prompts(&session.id).expect("queued");
    assert_eq!(
        queued
            .iter()
            .map(|prompt| prompt.content.as_str())
            .collect::<Vec<_>>(),
        vec!["first", "second"]
    );
    repo.edit_queued_prompt(
        &session.id,
        &first.id,
        Some("[{\"type\":\"text\",\"text\":\"edited\"}]"),
    )
    .expect("edit");
    repo.edit_queued_prompt("other-session", &second.id, Some("ignored"))
        .expect("wrong session edit");
    let queued = repo.queued_prompts(&session.id).expect("queued after edit");
    assert_eq!(
        queued[0].content,
        "[{\"type\":\"text\",\"text\":\"edited\"}]"
    );
    assert_eq!(queued[1].content, "second");
    repo.edit_queued_prompt(&session.id, &first.id, None)
        .expect("remove");
    let queued = repo.queued_prompts(&session.id).expect("after remove");
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].id, second.id);

    assert_eq!(repo.read_agent_options("agent-a").expect("empty"), None);
    repo.write_agent_options("agent-a", "{\"at\":1}", 100)
        .expect("write a");
    repo.write_agent_options("agent-b", "{\"at\":2}", 200)
        .expect("write b");
    assert_eq!(
        repo.read_agent_options("agent-a").expect("read"),
        Some("{\"at\":1}".to_string())
    );
    repo.write_agent_options("agent-a", "{\"at\":3}", 300)
        .expect("overwrite");
    assert_eq!(
        repo.read_agent_options("agent-a").expect("read"),
        Some("{\"at\":3}".to_string())
    );
    repo.clear_agent_options("agent-a").expect("clear");
    assert_eq!(repo.read_agent_options("agent-a").expect("read"), None);
    assert_eq!(
        repo.read_agent_options("agent-b").expect("read b"),
        Some("{\"at\":2}".to_string())
    );

    let mut other_input = create_input("project-1", "chat", "agent-b");
    other_input.metadata = json!({"keep": true});
    let other_session = repo.create_session(&other_input).expect("other session");
    repo.set_deleted_agent_name("agent-a", "Deleted Agent")
        .expect("mark deleted");
    let deleted = repo.get_session(&session.id).expect("deleted metadata");
    assert_eq!(deleted.metadata["deletedAgentName"], json!("Deleted Agent"));
    let untouched = repo.get_session(&other_session.id).expect("other");
    assert_eq!(untouched.metadata, json!({"keep": true}));
    assert!(untouched.metadata.get("deletedAgentName").is_none());

    let mut invalid = create_input("project-1", "chat", "agent-a");
    invalid.metadata = json!("not an object");
    let error = repo.create_session(&invalid).expect_err("invalid metadata");
    assert_eq!(error.code(), "validation");
}

#[test]
fn nullable_project_sessions_and_role_listing() {
    let db = database();
    let repo = repository(&db);

    let mut global_input = create_input("ignored", "assistant", "agent-a");
    global_input.project_id = None;
    let global = repo.create_session(&global_input).expect("global session");
    assert_eq!(global.project_id, None);
    assert_eq!(
        repo.get_session(&global.id)
            .expect("read global")
            .project_id,
        None
    );

    let project = repo
        .create_session(&create_input("project-1", "assistant", "agent-a"))
        .expect("project session");
    let assistants = repo
        .list_sessions_by_role("assistant")
        .expect("assistant sessions");
    assert_eq!(
        assistants
            .iter()
            .map(|session| session.id.as_str())
            .collect::<Vec<_>>(),
        vec![project.id.as_str(), global.id.as_str()]
    );
    assert!(repo
        .list_sessions_by_role("chat")
        .expect("chat sessions")
        .is_empty());

    let project_only = repo.list_sessions(Some("project-1")).expect("project");
    assert_eq!(
        project_only
            .iter()
            .map(|session| session.id.as_str())
            .collect::<Vec<_>>(),
        vec![project.id.as_str()]
    );
    let all = repo.list_sessions(None).expect("all");
    assert_eq!(all.len(), 2);
    assert_eq!(
        all.iter()
            .find(|session| session.id == global.id)
            .and_then(|session| session.project_id.as_deref()),
        None
    );
}
