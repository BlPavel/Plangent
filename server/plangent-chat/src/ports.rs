//! Ports through which chat consumers plug domain contexts, context-key
//! resolution, application-tool recognition and event delivery into
//! `plangent-chat`.

use plangent_agents::AgentSessionRecord;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::models::{
    ChatError, ChatEvent, ChatProfile, ChatResult, CommandExecutionContext, DynamicTurnContext,
    TurnContextRequest,
};

/// Resolver of the context key from persisted session fields (compatibility
/// with sessions created before `metadata.context_key` existed).
pub trait ContextKeyResolver: Send + Sync {
    /// Returns the context key of a stored session.
    fn resolve_context_key(&self, session: &AgentSessionRecord) -> String;
}

/// Isolated contract of one domain chat context (`1 context_key = 1 owner`).
#[async_trait::async_trait]
pub trait ChatContext: Send + Sync {
    /// Unique context key owned by exactly one context.
    fn key(&self) -> &str;

    /// Static declarative rules of the context.
    fn profile(&self, session: &AgentSessionRecord) -> ChatResult<ChatProfile>;

    /// Dynamic context prepared before a session start or a turn.
    async fn prepare_turn(
        &self,
        session: &AgentSessionRecord,
        request: TurnContextRequest,
    ) -> ChatResult<DynamicTurnContext>;

    /// Context of a command executed through `run_command`.
    async fn prepare_command(
        &self,
        _session: &AgentSessionRecord,
        _cancel: CancellationToken,
    ) -> ChatResult<CommandExecutionContext> {
        Err(ChatError::forbidden(
            "Commands are not available in this chat context",
        ))
    }
}

/// Recognizer of Plangent's own MCP tools.
pub trait ApplicationToolRecognizer: Send + Sync {
    /// Whether the tool call is one of Plangent's application tools.
    fn is_application_tool(&self, tool_name: &str, tool_call: &Value) -> bool;
}

/// Subscriber of chat events (analogous to `EventSink` in `plangent-terminals`).
pub trait ChatEventSink: Send + Sync {
    /// Emits one event to outer subscribers.
    fn emit(&self, event: ChatEvent);
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use plangent_agents::SessionIdlePolicy;
    use plangent_commands::{PermissionPolicy, WriteScopeRule};
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::models::{
        ChatCommandSummary, ChatEvent, DiscussionMode, FileAccessMode, PolicyMode,
        PromptGuidanceFlags, SendPromptOptions, TurnEndBehavior,
    };

    fn session() -> AgentSessionRecord {
        AgentSessionRecord {
            id: "session-1".to_string(),
            project_id: None,
            task_id: None,
            step_ids: Vec::new(),
            role: "assistant".to_string(),
            agent_id: "agent-claude".to_string(),
            model: String::new(),
            acp_session_id: None,
            title: "Title".to_string(),
            status: "ready".to_string(),
            reason: String::new(),
            policy: "read-only".to_string(),
            metadata: json!({}),
            created_at: "2026-01-01 00:00:00".to_string(),
            updated_at: "2026-01-01 00:00:00".to_string(),
            last_message_at: None,
        }
    }

    struct MockContext;

    #[async_trait::async_trait]
    impl ChatContext for MockContext {
        fn key(&self) -> &str {
            "mock"
        }

        fn profile(&self, _session: &AgentSessionRecord) -> ChatResult<ChatProfile> {
            Ok(ChatProfile {
                policy_mode: PolicyMode::FixedReadOnly,
                discussion_mode: DiscussionMode::Never,
                ignore_readonly_preferred_mode: false,
                auto_title: false,
                allow_agent_switch: false,
                allow_git_for_turn: false,
                allow_shell_commands: false,
                file_access: FileAccessMode::None,
                write_scope: WriteScopeRule::Standard,
                require_verified_fs_interception: false,
                idle_policy: SessionIdlePolicy::default(),
                turn_end: TurnEndBehavior {
                    status: "ready".to_string(),
                    reason: String::new(),
                    readonly_reason: String::new(),
                },
                recover_unexplained_routing: false,
                slash_commands: Vec::new(),
                guidance: PromptGuidanceFlags {
                    include_command_guidance: false,
                    include_git_guidance: false,
                    include_mcp_guidance: false,
                    include_file_link_guidance: false,
                },
                has_run_command_tool: false,
                has_git_action_tool: false,
            })
        }

        async fn prepare_turn(
            &self,
            session: &AgentSessionRecord,
            request: TurnContextRequest,
        ) -> ChatResult<DynamicTurnContext> {
            Ok(DynamicTurnContext {
                cwd: PathBuf::from("/tmp/chat"),
                writable_roots: Vec::new(),
                extra_read_only_roots: Vec::new(),
                folder_scope_override: None,
                extra_env: Default::default(),
                mcp_servers: Vec::new(),
                system_blocks: vec![json!({"type": "text", "text": request.prompt_text})],
                reference_query_text: session.project_id.clone(),
                marks_briefed: true,
            })
        }
    }

    struct MockResolver;

    impl ContextKeyResolver for MockResolver {
        fn resolve_context_key(&self, session: &AgentSessionRecord) -> String {
            session
                .metadata
                .get("context_key")
                .and_then(Value::as_str)
                .unwrap_or(&session.role)
                .to_string()
        }
    }

    struct MockRecognizer;

    impl ApplicationToolRecognizer for MockRecognizer {
        fn is_application_tool(&self, tool_name: &str, _tool_call: &Value) -> bool {
            tool_name.starts_with("plangent_")
        }
    }

    #[derive(Default)]
    struct RecordingSink {
        events: Mutex<Vec<ChatEvent>>,
    }

    impl ChatEventSink for RecordingSink {
        fn emit(&self, event: ChatEvent) {
            self.events.lock().unwrap().push(event);
        }
    }

    #[tokio::test]
    async fn chat_context_prepare_command_defaults_to_forbidden() {
        let context = MockContext;
        let error = context
            .prepare_command(&session(), CancellationToken::new())
            .await
            .expect_err("default command preparation must be forbidden");
        assert_eq!(error.code(), "forbidden");
        assert!(error.to_string().contains("Commands are not available"));
    }

    #[tokio::test]
    async fn ports_work_as_trait_objects() {
        let context: Arc<dyn ChatContext> = Arc::new(MockContext);
        let session = session();
        assert_eq!(context.key(), "mock");
        let profile = context.profile(&session).unwrap();
        assert_eq!(profile.policy_mode, PolicyMode::FixedReadOnly);
        let request = TurnContextRequest {
            session_id: session.id.clone(),
            for_boot: false,
            prompt_text: "hello".to_string(),
            git_for_turn: false,
            needs_context: false,
            briefed: false,
            mcp_http: true,
        };
        let dynamic = context.prepare_turn(&session, request).await.unwrap();
        assert_eq!(dynamic.cwd, PathBuf::from("/tmp/chat"));
        assert_eq!(dynamic.system_blocks[0]["text"], json!("hello"));

        let resolver: Arc<dyn ContextKeyResolver> = Arc::new(MockResolver);
        assert_eq!(resolver.resolve_context_key(&session), "assistant");

        let recognizer: Arc<dyn ApplicationToolRecognizer> = Arc::new(MockRecognizer);
        assert!(recognizer.is_application_tool("plangent_read", &json!({})));
        assert!(!recognizer.is_application_tool("read_file", &json!({})));

        let sink = Arc::new(RecordingSink::default());
        let dyn_sink: Arc<dyn ChatEventSink> = sink.clone();
        dyn_sink.emit(ChatEvent::QueueChanged {
            session_id: "session-1".to_string(),
        });
        assert_eq!(sink.events.lock().unwrap().len(), 1);

        let _ = ChatCommandSummary {
            name: "x".to_string(),
            description: "X".to_string(),
            source: "plangent".to_string(),
        };
        let _ = SendPromptOptions::default();
        let _ = PermissionPolicy::Ask;
    }
}
