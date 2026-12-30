//! Native `plangent_chat::ChatContext` implementation for the global Assistant.
//!
//! The context has key `"assistant"`, fixed read-only policy, read-only access
//! to every registered project, requires verified adapter filesystem
//! interception, allows switching agents and automatic titles, and never
//! exposes `run_command` or `git_action`. Its first turn (or restored context)
//! embeds `help/overview.md` and the ready `help/index.json` table of contents.

use std::collections::BTreeMap;
use std::sync::Arc;

use plangent_agents::{AgentSessionRecord, SessionIdlePolicy};
use plangent_chat::models::{
    ChatCommandSpec, ChatError, ChatProfile, ChatResult, DiscussionMode, DynamicTurnContext,
    FileAccessMode, PolicyMode, PromptGuidanceFlags, TurnContextRequest, TurnEndBehavior,
};
use plangent_chat::ports::ChatContext;
use plangent_commands::WriteScopeRule;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::api::Assistant;
use crate::help;
use crate::ports::McpConfigProvider;

/// Context key owned by `plangent-assistant`.
pub const ASSISTANT_CONTEXT_KEY: &str = "assistant";

/// Static profile of the Assistant chat.
pub fn assistant_profile() -> ChatProfile {
    ChatProfile {
        policy_mode: PolicyMode::FixedReadOnly,
        discussion_mode: DiscussionMode::Never,
        ignore_readonly_preferred_mode: false,
        auto_title: true,
        allow_agent_switch: true,
        allow_git_for_turn: false,
        allow_shell_commands: false,
        file_access: FileAccessMode::AllProjectsReadOnly,
        write_scope: WriteScopeRule::Standard,
        require_verified_fs_interception: true,
        idle_policy: SessionIdlePolicy::default(),
        turn_end: TurnEndBehavior {
            status: "ready".to_string(),
            reason: String::new(),
            readonly_reason: "Обсуждение завершено".to_string(),
        },
        recover_unexplained_routing: false,
        slash_commands: Vec::<ChatCommandSpec>::new(),
        guidance: PromptGuidanceFlags {
            include_command_guidance: true,
            include_git_guidance: false,
            include_mcp_guidance: true,
            include_file_link_guidance: true,
        },
        has_run_command_tool: false,
        has_git_action_tool: false,
    }
}

/// Native Assistant context registered in `ChatService` under `"assistant"`.
pub struct AssistantChatContext {
    assistant: Arc<Assistant>,
    mcp: Arc<dyn McpConfigProvider>,
}

impl AssistantChatContext {
    /// Builds the context over the owning facade and MCP provider.
    pub fn new(assistant: Arc<Assistant>, mcp: Arc<dyn McpConfigProvider>) -> Self {
        Self { assistant, mcp }
    }
}

#[async_trait::async_trait]
impl ChatContext for AssistantChatContext {
    fn key(&self) -> &str {
        ASSISTANT_CONTEXT_KEY
    }

    fn profile(&self, _session: &AgentSessionRecord) -> ChatResult<ChatProfile> {
        Ok(assistant_profile())
    }

    async fn prepare_turn(
        &self,
        session: &AgentSessionRecord,
        request: TurnContextRequest,
    ) -> ChatResult<DynamicTurnContext> {
        let cwd = self.assistant.assistant_work_dir.clone();
        std::fs::create_dir_all(&cwd)
            .map_err(|error| ChatError::internal(format!("Assistant work dir: {error}")))?;

        let system_blocks = if !request.briefed || request.needs_context {
            let overview =
                help::overview_text(&self.assistant.help_dir).map_err(ChatError::from)?;
            let index = help::index_json(&self.assistant.help_dir).map_err(ChatError::from)?;
            vec![
                json!({
                    "type": "text",
                    "text": format!(
                        "База знаний Помощника Plangent (help/overview.md):\n\n{overview}"
                    )
                }),
                json!({
                    "type": "text",
                    "text": format!(
                        "Оглавление справки Помощника (help/index.json):\n\n{index}"
                    )
                }),
            ]
        } else {
            Vec::new()
        };

        Ok(DynamicTurnContext {
            cwd,
            writable_roots: Vec::new(),
            extra_read_only_roots: Vec::new(),
            folder_scope_override: None,
            extra_env: BTreeMap::new(),
            mcp_servers: self.mcp.session_mcp_servers(session, request.mcp_http),
            system_blocks,
            reference_query_text: None,
            marks_briefed: true,
        })
    }

    async fn prepare_command(
        &self,
        _session: &AgentSessionRecord,
        _cancel: CancellationToken,
    ) -> ChatResult<plangent_chat::models::CommandExecutionContext> {
        Err(ChatError::forbidden(
            "Commands are not available in this chat context",
        ))
    }
}
