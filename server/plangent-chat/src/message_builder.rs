//! Outbound prompt assembly for a chat turn.
//!
//! The builder produces `TurnLaunchContext.prompt_blocks` from static guidance
//! flags, dynamic system blocks supplied by the chat context owner, external
//! `@key` references, the chat transcript when context restoration is needed
//! and the user content with declarative Plangent slash commands expanded. The
//! original developer `content_blocks` stay untouched in history and the
//! queue; only the outbound copy is transformed.

use plangent_agents::{AgentSessionRecord, SessionEventRecord};
use plangent_commands::PermissionPolicy;
use plangent_projects::Projects;
use serde_json::{json, Value};

use crate::models::{ChatProfile, ChatResult, DynamicTurnContext, PolicyMode};

/// Maximum number of transcript characters included when context is restored.
pub const TRANSCRIPT_CHAR_LIMIT: usize = 60_000;

/// Guidance for reading files and running plain read-only shell commands.
pub const NATIVE_READ_GUIDANCE: &str = "Use native file tools or a single plain shell command for file reads, listings and searches. A single read-only Git command such as git status, git diff, git log or git tag --list (optionally piped into a read-only filter) may also use the native shell.";

/// Guidance for simple file writes through native tools.
pub const NATIVE_WRITE_GUIDANCE: &str = "For simple native shell writes use Set-Content or Add-Content with -LiteralPath and -Value, or New-Item -Path with -ItemType File and optional -Value (single command, absolute path, single-quoted literals). Use native editing tools for other file changes when supported.";

/// Guidance for other shell commands through the `run_command` MCP tool.
pub const PLANGENT_RUN_COMMAND_GUIDANCE: &str = "For all other shell commands, including Remove-Item, docker, scripts, tests, builds and chained commands, call the Plangent MCP tool \"run_command\" (on the \"plangent\" MCP server). Pass heavy: true for tests, builds, linters and type checks (with a larger timeout_seconds for long runs), or heavy: false for quick commands. If the native shell is refused by Plangent routing, use run_command for that operation.";

/// Warning about unavailable non-read commands in a read-only session.
pub const READ_ONLY_SHELL_GUIDANCE: &str = "This session is read-only: other shell commands (such as gh, curl, scripts, or build/test tools) are not permitted and will be denied.";

/// Guidance for calling Plangent MCP tools directly or lazily.
pub const MCP_TOOL_GUIDANCE: &str = "Plangent tools are provided by the \"plangent\" MCP server. Call them directly when exposed by your adapter, or via call_mcp_tool (with ServerName \"plangent\" and ToolName \"<tool>\") when your adapter exposes MCP tools as lazy.";

/// Guidance for project file links in assistant replies.
pub const FILE_LINK_GUIDANCE: &str = "When referring to a project file or a place in the code, use a Markdown link instead of a bare path or inline code: [src/app.ts:42](src/app.ts#L42) or [readme.md](readme.md). Use a path relative to the project root (or an absolute path inside the project) as the target, with an optional #L12 or :12 line suffix. Such links open in the code panel. Keep external web links as ordinary Markdown links with http/https URLs; they open in the browser. Do not link files outside the project folder.";

/// Guidance for recovering after a failed tool call.
pub const FAILURE_RECOVERY_GUIDANCE: &str = "After a tool failure, check the reason and finish the current request. For a routing or argument error, use the permitted tool or correct the arguments. If permission was denied or approval was cancelled, skip that operation and continue independent work. If that is impossible, send a final reply explaining the specific blocker.";

const INDEPENDENT_CALLS_GUIDANCE: &str = "Keep independent file reads, listings and searches in separate calls. Avoid nested shell commands and command separators for these operations.";
const NEVER_SHELL_GIT_GUIDANCE: &str = "Never use shell commands for Git changes.";
const GIT_ACTION_AVAILABLE_GUIDANCE: &str = "Use Plangent MCP tool \"git_action\" (on the \"plangent\" MCP server) for Git changes and publishing. If an action is cancelled, stop that operation and report it.";
const GIT_ACTION_UNAVAILABLE_GUIDANCE: &str = "Plangent git_action is unavailable in this session. Leave repository changes to the developer or the applicable Plangent workflow.";
const COMMAND_REDIRECT_BASE: &str = "Native shell command refused by Plangent routing: call the Plangent MCP tool \"run_command\" (on the \"plangent\" MCP server) for this command. Pass heavy: true for tests, builds, linters and type checks (with a larger timeout_seconds for long runs), or heavy: false for quick commands.";

fn windows_suffix() -> &'static str {
    if cfg!(windows) {
        " On Windows run_command uses cmd.exe. For PowerShell commands such as Remove-Item, pass a command starting with powershell.exe -NoProfile -NonInteractive -Command."
    } else {
        ""
    }
}

/// Reason returned when native shell routing redirects a call to `run_command`.
pub fn command_redirect_reason() -> String {
    format!("{COMMAND_REDIRECT_BASE}{}", windows_suffix())
}

fn run_command_guidance() -> String {
    format!("{PLANGENT_RUN_COMMAND_GUIDANCE}{}", windows_suffix())
}

/// Git guidance matching whether the context exposes the `git_action` tool.
pub fn git_tool_guidance(profile: &ChatProfile) -> String {
    if profile.has_git_action_tool {
        GIT_ACTION_AVAILABLE_GUIDANCE.to_string()
    } else {
        GIT_ACTION_UNAVAILABLE_GUIDANCE.to_string()
    }
}

/// Standard system guidance composed according to `profile.guidance` flags and
/// the effective session policy. Returns an empty string when no section is
/// enabled (for example a global restriction chat without filesystem access).
pub fn guidance_text(profile: &ChatProfile, policy: PermissionPolicy) -> String {
    let mut lines: Vec<String> = Vec::new();
    let is_fixed_read_only = matches!(profile.policy_mode, PolicyMode::FixedReadOnly);
    let read_only_policy = is_fixed_read_only || policy == PermissionPolicy::ReadOnly;

    if profile.guidance.include_command_guidance {
        let commands = if !read_only_policy && profile.has_run_command_tool {
            format!(
                "{NATIVE_READ_GUIDANCE}\n{NATIVE_WRITE_GUIDANCE}\n{}",
                run_command_guidance()
            )
        } else if read_only_policy {
            format!("{NATIVE_READ_GUIDANCE} {READ_ONLY_SHELL_GUIDANCE}")
        } else {
            NATIVE_READ_GUIDANCE.to_string()
        };
        lines.push(commands);
        lines.push(INDEPENDENT_CALLS_GUIDANCE.to_string());
    }
    if profile.guidance.include_git_guidance {
        lines.push(NEVER_SHELL_GIT_GUIDANCE.to_string());
        lines.push(git_tool_guidance(profile));
    }
    if profile.guidance.include_mcp_guidance {
        lines.push(MCP_TOOL_GUIDANCE.to_string());
    }
    if profile.guidance.include_file_link_guidance {
        lines.push(FILE_LINK_GUIDANCE.to_string());
    }
    if profile.guidance.include_command_guidance {
        lines.push(FAILURE_RECOVERY_GUIDANCE.to_string());
    }
    lines.join("\n")
}

/// Builds a single text content block.
pub fn text_block(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

/// Joins the text of all `text` blocks with newlines.
pub fn content_text(content: &[Value]) -> String {
    content
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Formats the chat transcript from `user` and `assistant` events and keeps
/// only the trailing [`TRANSCRIPT_CHAR_LIMIT`] characters.
pub fn transcript_text(events: &[SessionEventRecord]) -> String {
    let joined = events
        .iter()
        .filter(|event| event.event_type == "user" || event.event_type == "assistant")
        .map(|event| {
            let text = event
                .payload
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("");
            format!("{}: {text}", event.event_type)
        })
        .collect::<Vec<_>>()
        .join("\n");
    tail_chars(&joined, TRANSCRIPT_CHAR_LIMIT).to_string()
}

fn tail_chars(text: &str, limit: usize) -> &str {
    let count = text.chars().count();
    if count <= limit {
        return text;
    }
    let skip = count.saturating_sub(limit);
    match text.char_indices().nth(skip) {
        Some((index, _)) => &text[index..],
        None => "",
    }
}

fn is_command_boundary(rest: &str) -> bool {
    rest.chars().next().is_none_or(char::is_whitespace)
}

fn expand_text(profile: &ChatProfile, original: &str) -> Option<String> {
    let mut text = original.to_string();
    for spec in &profile.slash_commands {
        if !spec.allow_agent_namespace_bypass {
            continue;
        }
        let prefix = format!("/agent:{}", spec.name);
        if let Some(rest) = text.strip_prefix(&prefix) {
            if is_command_boundary(rest) {
                text = format!("/{}{}", spec.name, rest);
                break;
            }
        }
    }
    for spec in &profile.slash_commands {
        let prefix = format!("/{}", spec.name);
        if let Some(rest) = text.strip_prefix(&prefix) {
            if !is_command_boundary(rest) {
                continue;
            }
            let wish = rest.trim_start();
            let expanded = if wish.is_empty() {
                spec.prompt_template.clone()
            } else {
                format!("{}\nDeveloper wish: {wish}", spec.prompt_template)
            };
            return Some(expanded);
        }
    }
    (text != original).then_some(text)
}

/// Expands declarative Plangent slash commands in the first text block only.
/// Other blocks (including their `_meta`) are preserved as-is.
pub fn expand_slash_commands(profile: &ChatProfile, content: &[Value]) -> Vec<Value> {
    if profile.slash_commands.is_empty() {
        return content.to_vec();
    }
    let Some(index) = content
        .iter()
        .position(|block| block.get("type").and_then(Value::as_str) == Some("text"))
    else {
        return content.to_vec();
    };
    let Some(original) = content[index].get("text").and_then(Value::as_str) else {
        return content.to_vec();
    };
    let Some(expanded) = expand_text(profile, original) else {
        return content.to_vec();
    };
    let mut result = content.to_vec();
    if let Some(object) = result[index].as_object_mut() {
        object.insert("text".to_string(), Value::String(expanded));
    }
    result
}

/// Resolves the outbound `@key` references block for a session from the
/// explicitly mentioned keys in `query_text`. Returns `None` for global
/// sessions without a project and when no registered reference was mentioned.
pub fn reference_block(
    projects: &Projects,
    session: &AgentSessionRecord,
    query_text: &str,
) -> ChatResult<Option<String>> {
    let Some(project_id) = session.project_id.as_deref() else {
        return Ok(None);
    };
    let Some(project) = projects.get_project(project_id)? else {
        return Ok(None);
    };
    let block = projects.mentioned_references(&project, query_text)?;
    Ok((!block.is_empty()).then_some(block))
}

/// Input of [`build_prompt_blocks`].
pub struct PromptBuildInput<'a> {
    /// Profile of the chat context.
    pub profile: &'a ChatProfile,
    /// Effective permission policy of the session.
    pub policy: PermissionPolicy,
    /// Original developer content blocks (never mutated).
    pub content: &'a [Value],
    /// Dynamic context returned by the chat context owner.
    pub dynamic: &'a DynamicTurnContext,
    /// Whether the chat history must be replayed with this message.
    pub needs_context: bool,
    /// Session history used to format the transcript when `needs_context`.
    pub transcript_events: &'a [SessionEventRecord],
    /// Outbound `@key` references block, when the owner resolved any.
    pub references: Option<&'a str>,
}

/// Outbound prompt assembled for one turn.
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltPrompt {
    /// Blocks sent to the adapter in `TurnLaunchContext.prompt_blocks`.
    pub prompt_blocks: Vec<Value>,
    /// Whether the turn carried a domain briefing (non-empty system blocks).
    pub briefing: bool,
}

/// Assembles `prompt_blocks` in the stable order: guidance, dynamic system
/// blocks, `@key` references, restored transcript when needed, then the user
/// content with expanded declarative slash commands.
pub fn build_prompt_blocks(input: &PromptBuildInput<'_>) -> BuiltPrompt {
    let mut prompt_blocks = Vec::new();
    let guidance = guidance_text(input.profile, input.policy);
    if !guidance.is_empty() {
        prompt_blocks.push(text_block(&guidance));
    }
    prompt_blocks.extend(input.dynamic.system_blocks.iter().cloned());
    if let Some(references) = input.references.filter(|block| !block.is_empty()) {
        prompt_blocks.push(text_block(references));
    }
    if input.needs_context {
        let transcript = transcript_text(input.transcript_events);
        prompt_blocks.push(text_block(&format!(
            "Previous conversation context (may be truncated):\n{transcript}\n\nNew message:"
        )));
    }
    prompt_blocks.extend(expand_slash_commands(input.profile, input.content));
    BuiltPrompt {
        prompt_blocks,
        briefing: !input.dynamic.system_blocks.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use plangent_agents::SessionIdlePolicy;
    use plangent_commands::WriteScopeRule;

    use super::*;
    use crate::models::{
        ChatCommandSpec, DiscussionMode, FileAccessMode, PromptGuidanceFlags, TurnEndBehavior,
    };

    fn profile() -> ChatProfile {
        ChatProfile {
            policy_mode: PolicyMode::Configurable {
                default_policy: PermissionPolicy::Ask,
            },
            discussion_mode: DiscussionMode::WhenReadOnly,
            ignore_readonly_preferred_mode: false,
            auto_title: true,
            allow_agent_switch: true,
            allow_git_for_turn: true,
            allow_shell_commands: true,
            file_access: FileAccessMode::Workspace,
            write_scope: WriteScopeRule::Standard,
            require_verified_fs_interception: false,
            idle_policy: SessionIdlePolicy::default(),
            turn_end: TurnEndBehavior {
                status: "ready".to_string(),
                reason: String::new(),
                readonly_reason: "Обсуждение завершено".to_string(),
            },
            recover_unexplained_routing: false,
            slash_commands: Vec::new(),
            guidance: PromptGuidanceFlags {
                include_command_guidance: true,
                include_git_guidance: true,
                include_mcp_guidance: true,
                include_file_link_guidance: true,
            },
            has_run_command_tool: true,
            has_git_action_tool: true,
        }
    }

    fn dynamic(system_blocks: Vec<Value>) -> DynamicTurnContext {
        DynamicTurnContext {
            cwd: PathBuf::from("/tmp/work"),
            writable_roots: vec![PathBuf::from("/tmp/work")],
            extra_read_only_roots: Vec::new(),
            folder_scope_override: None,
            extra_env: BTreeMap::new(),
            mcp_servers: Vec::new(),
            system_blocks,
            reference_query_text: None,
            marks_briefed: true,
        }
    }

    fn event(seq: i64, kind: &str, text: &str) -> SessionEventRecord {
        SessionEventRecord {
            session_id: "session-1".to_string(),
            seq,
            event_type: kind.to_string(),
            payload: json!({ "text": text }),
            created_at: "2026-01-01 00:00:00".to_string(),
        }
    }

    #[test]
    fn guidance_respects_flags_and_effective_policy() {
        let mut value = profile();
        let full = guidance_text(&value, PermissionPolicy::Ask);
        assert!(full.contains(NATIVE_READ_GUIDANCE));
        assert!(full.contains(NATIVE_WRITE_GUIDANCE));
        assert!(full.contains(PLANGENT_RUN_COMMAND_GUIDANCE));
        assert!(full.contains(GIT_ACTION_AVAILABLE_GUIDANCE));
        assert!(full.contains(MCP_TOOL_GUIDANCE));
        assert!(full.contains(FILE_LINK_GUIDANCE));
        assert!(full.contains(FAILURE_RECOVERY_GUIDANCE));
        assert!(!full.contains(READ_ONLY_SHELL_GUIDANCE));

        let readonly = guidance_text(&value, PermissionPolicy::ReadOnly);
        assert!(readonly.contains(NATIVE_READ_GUIDANCE));
        assert!(readonly.contains(READ_ONLY_SHELL_GUIDANCE));
        assert!(!readonly.contains(NATIVE_WRITE_GUIDANCE));
        assert!(!readonly.contains(PLANGENT_RUN_COMMAND_GUIDANCE));

        value.policy_mode = PolicyMode::FixedReadOnly;
        let fixed = guidance_text(&value, PermissionPolicy::AllowAll);
        assert!(fixed.contains(READ_ONLY_SHELL_GUIDANCE));
        assert!(!fixed.contains(PLANGENT_RUN_COMMAND_GUIDANCE));

        value.policy_mode = PolicyMode::Configurable {
            default_policy: PermissionPolicy::Ask,
        };
        value.has_run_command_tool = false;
        let no_tool = guidance_text(&value, PermissionPolicy::Ask);
        assert_eq!(no_tool.lines().next(), Some(NATIVE_READ_GUIDANCE));
        assert!(!no_tool.contains(NATIVE_WRITE_GUIDANCE));
        assert!(!no_tool.contains(READ_ONLY_SHELL_GUIDANCE));

        value.has_git_action_tool = false;
        let no_git = guidance_text(&value, PermissionPolicy::Ask);
        assert!(no_git.contains(GIT_ACTION_UNAVAILABLE_GUIDANCE));
        assert!(!no_git.contains(GIT_ACTION_AVAILABLE_GUIDANCE));

        value.guidance = PromptGuidanceFlags {
            include_command_guidance: false,
            include_git_guidance: true,
            include_mcp_guidance: false,
            include_file_link_guidance: true,
        };
        let selective = guidance_text(&value, PermissionPolicy::Ask);
        assert!(selective.contains(NEVER_SHELL_GIT_GUIDANCE));
        assert!(selective.contains(FILE_LINK_GUIDANCE));
        assert!(!selective.contains(NATIVE_READ_GUIDANCE));
        assert!(!selective.contains(MCP_TOOL_GUIDANCE));
        assert!(!selective.contains(FAILURE_RECOVERY_GUIDANCE));

        value.guidance = PromptGuidanceFlags {
            include_command_guidance: false,
            include_git_guidance: false,
            include_mcp_guidance: false,
            include_file_link_guidance: false,
        };
        assert!(guidance_text(&value, PermissionPolicy::Ask).is_empty());
    }

    #[test]
    fn command_redirect_reason_follows_platform() {
        let reason = command_redirect_reason();
        assert!(reason.contains("run_command"));
        assert_eq!(
            reason.contains("powershell.exe -NoProfile -NonInteractive -Command"),
            cfg!(windows)
        );
    }

    #[test]
    fn slash_commands_expand_only_outbound_blocks() {
        let mut value = profile();
        value.slash_commands = vec![ChatCommandSpec {
            name: "interview".to_string(),
            description: "Уточнить решения".to_string(),
            prompt_template:
                "The developer enabled Plangent interview mode. Call get_interview_guide and follow it."
                    .to_string(),
            allow_agent_namespace_bypass: true,
        }];
        let template = value.slash_commands[0].prompt_template.clone();

        let plain = expand_slash_commands(&value, &[json!({"type": "text", "text": "/interview"})]);
        assert_eq!(plain[0]["text"], json!(template));

        let with_wish = expand_slash_commands(
            &value,
            &[json!({"type": "text", "text": "/interview   native task  "})],
        );
        assert_eq!(
            with_wish[0]["text"],
            json!(format!("{template}\nDeveloper wish: native task  "))
        );

        let bypass = expand_slash_commands(
            &value,
            &[json!({"type": "text", "text": "/agent:interview native"})],
        );
        assert_eq!(
            bypass[0]["text"],
            json!(format!("{template}\nDeveloper wish: native"))
        );

        let unchanged = [
            json!({"type": "text", "text": "/interviewer"}),
            json!({"type": "text", "text": "mention /interview later"}),
            json!({"type": "text", "text": "/other"}),
        ];
        assert_eq!(expand_slash_commands(&value, &unchanged), unchanged);

        let mut no_bypass = value.clone();
        no_bypass.slash_commands[0].allow_agent_namespace_bypass = false;
        let untouched = vec![json!({"type": "text", "text": "/agent:interview native"})];
        assert_eq!(expand_slash_commands(&no_bypass, &untouched), untouched);

        let blocks = vec![
            json!({"type": "image", "data": "abc"}),
            json!({
                "type": "text",
                "text": "/interview native",
                "_meta": {"tag": "keep"}
            }),
            json!({"type": "text", "text": "/interview second"}),
        ];
        let expanded = expand_slash_commands(&value, &blocks);
        assert_eq!(expanded[0], blocks[0]);
        assert_eq!(
            expanded[1]["text"],
            json!(format!("{template}\nDeveloper wish: native"))
        );
        assert_eq!(expanded[1]["_meta"], json!({"tag": "keep"}));
        assert_eq!(expanded[2], blocks[2]);
        assert_eq!(blocks[1]["text"], json!("/interview native"));
    }

    #[test]
    fn transcript_filters_events_and_keeps_trailing_characters() {
        let events = vec![
            event(1, "user", "first"),
            event(2, "notice", "ignored"),
            event(3, "assistant", "second"),
            SessionEventRecord {
                session_id: "session-1".to_string(),
                seq: 4,
                event_type: "user".to_string(),
                payload: json!({"text": "third"}),
                created_at: "2026-01-01 00:00:00".to_string(),
            },
        ];
        assert_eq!(
            transcript_text(&events),
            "user: first\nassistant: second\nuser: third"
        );

        let big = "ж".repeat(TRANSCRIPT_CHAR_LIMIT + 5);
        let long_event = vec![event(1, "assistant", &big)];
        let transcript = transcript_text(&long_event);
        assert_eq!(transcript.chars().count(), TRANSCRIPT_CHAR_LIMIT);
        assert!(transcript.chars().all(|character| character == 'ж'));

        let small = vec![event(1, "assistant", &"a".repeat(100))];
        assert_eq!(
            transcript_text(&small).chars().count(),
            "assistant: ".len() + 100
        );
    }

    #[test]
    fn content_text_joins_only_text_blocks() {
        let content = vec![
            json!({"type": "text", "text": "first"}),
            json!({"type": "image", "data": "x"}),
            json!({"type": "text", "text": "second"}),
        ];
        assert_eq!(content_text(&content), "first\nsecond");
    }

    #[test]
    fn prompt_blocks_assemble_in_stable_order_and_keep_original_content() {
        let mut value = profile();
        value.slash_commands = vec![ChatCommandSpec {
            name: "interview".to_string(),
            description: "Interview".to_string(),
            prompt_template: "TEMPLATE".to_string(),
            allow_agent_namespace_bypass: true,
        }];
        let content = vec![json!({"type": "text", "text": "/interview native"})];
        let dynamic = dynamic(vec![
            json!({"type": "text", "text": "domain briefing"}),
            json!({"type": "text", "text": "section briefing"}),
        ]);
        let events = vec![event(1, "user", "hello"), event(2, "assistant", "hi")];
        let input = PromptBuildInput {
            profile: &value,
            policy: PermissionPolicy::Ask,
            content: &content,
            dynamic: &dynamic,
            needs_context: true,
            transcript_events: &events,
            references: Some("[Plangent] refs"),
        };
        let built = build_prompt_blocks(&input);
        assert!(built.briefing);
        assert_eq!(built.prompt_blocks.len(), 6);
        assert!(built.prompt_blocks[0]["text"]
            .as_str()
            .unwrap()
            .contains(NATIVE_READ_GUIDANCE));
        assert_eq!(built.prompt_blocks[1]["text"], json!("domain briefing"));
        assert_eq!(built.prompt_blocks[2]["text"], json!("section briefing"));
        assert_eq!(built.prompt_blocks[3]["text"], json!("[Plangent] refs"));
        assert_eq!(
            built.prompt_blocks[4]["text"],
            json!(
                "Previous conversation context (may be truncated):\nuser: hello\nassistant: hi\n\nNew message:"
            )
        );
        assert_eq!(
            built.prompt_blocks[5]["text"],
            json!("TEMPLATE\nDeveloper wish: native")
        );

        // The original developer content is never mutated by the expansion.
        assert_eq!(content[0]["text"], json!("/interview native"));
    }

    #[test]
    fn prompt_blocks_omit_empty_sections() {
        let mut value = profile();
        value.guidance = PromptGuidanceFlags {
            include_command_guidance: false,
            include_git_guidance: false,
            include_mcp_guidance: false,
            include_file_link_guidance: false,
        };
        let content = vec![json!({"type": "text", "text": "hello"})];
        let dynamic = dynamic(Vec::new());
        let built = build_prompt_blocks(&PromptBuildInput {
            profile: &value,
            policy: PermissionPolicy::ReadOnly,
            content: &content,
            dynamic: &dynamic,
            needs_context: false,
            transcript_events: &[],
            references: Some(""),
        });
        assert!(!built.briefing);
        assert_eq!(built.prompt_blocks, content);

        let single = build_prompt_blocks(&PromptBuildInput {
            profile: &value,
            policy: PermissionPolicy::ReadOnly,
            content: &content,
            dynamic: &dynamic,
            needs_context: false,
            transcript_events: &[],
            references: Some("refs"),
        });
        assert_eq!(single.prompt_blocks.len(), 2);
        assert_eq!(single.prompt_blocks[0]["text"], json!("refs"));
        assert_eq!(single.prompt_blocks[1]["text"], json!("hello"));
    }
}
