//! Session runtime, live ACP lifecycle, hooks and policy helpers.
//!
//! All behavior in this module is role-independent: application roles,
//! briefings and permission evaluation stay in the Node host, while this crate
//! owns the transport, state machine, queue, idle lifecycle and guard rules.

pub mod fs_guard;
pub mod guard;
pub mod hooks;
pub mod idle;
pub mod native_tool_policy;
pub mod runtime;
pub mod session_modes;
pub mod session_settings;
pub mod tool_call_updates;

pub use fs_guard::{resolve_physical_target, resolve_request_path};
pub use guard::{
    validate_agent_mutation, AgentMutationGuard, AgentMutationGuardState, MutationBlockers,
    ProbeGuard,
};
pub use hooks::{
    cleanup_antigravity_state, codex_hook_action, configure_antigravity_hook,
    configure_claude_hook, configure_codex_hook, configure_opencode_permissions,
    configure_qwen_hook, ensure_codex_hook, native_tool_hook_command, uses_antigravity_adapter,
    uses_claude_adapter, uses_codex_adapter, uses_opencode_adapter, uses_qwen_adapter,
    CodexHookAction, HookSettings, NativeToolHook,
};
pub use idle::{idle_deadline, idle_timeout, should_release_idle, IdleBlockers};
pub use native_tool_policy::{
    describe_native_tool, describe_native_tool_envelope, NativeToolDescriptor, NativeToolLabel,
    NativeToolOperation,
};
pub use session_modes::{is_bypass_mode, is_readonly_preference, select_session_mode};
pub use session_settings::{
    agent_session_settings, available_mode_ids, offered_config_values, select_session_settings,
    SessionSelection, SessionSelectionInput,
};
pub use tool_call_updates::is_terminal_output_delta;
