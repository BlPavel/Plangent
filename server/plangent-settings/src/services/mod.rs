//! Business rules of the settings domain.
//!
//! Each module owns one area: general `app_settings`, hierarchical Git
//! settings, the agent catalog and presets, agent selection by role and the
//! agent-proxy configuration. The modules know nothing about the transport
//! layer and receive storage, vault and the direct projects facade through
//! [`crate::repositories`] and `plangent-projects`.

pub mod agent_presets;
pub mod agent_proxy;
pub mod agent_selection;
pub mod agents;
pub mod app_settings;
pub mod feedback_settings;
pub mod git_settings;
pub mod instructions;
pub mod restrictions;

pub use self::agent_presets::{agent_presets, initialize_agent_presets, preset_for_agent_id};
pub use self::agent_proxy::{
    agent_proxy_connection, agent_proxy_settings, save_agent_proxy, AGENT_PROXY_KEY,
};
pub use self::agent_selection::{
    conflict_agent, fixer_agent, git_agent, orchestrator_agent, queue_agent, resolve_agent_choice,
    review_agent,
};
pub use self::agents::{
    create_agent, finish_agent_deletion, get_agent, get_agent_in_tx, list_agents,
    list_agents_in_tx, list_all_agents, list_all_agents_in_tx, soft_delete_agent, update_agent,
    update_agent_in_tx,
};
pub use self::app_settings::{
    read_setting, read_setting_in_tx, require_known_key, write_setting, write_setting_in_tx,
    AGENT_CLI_INSTALL_KEY, COMMAND_SLOTS_KEY, IMPROVEMENT_NOTES_KEY, SETTING_KEYS,
};
pub use self::feedback_settings::{
    feedback_settings_key, get_feedback_settings, get_feedback_settings_in_tx,
    parse_feedback_settings_patch, parse_save_feedback_settings_input,
    parse_stored_feedback_settings, resolve_feedback_settings_state, save_feedback_settings,
    save_feedback_settings_in_tx, FEEDBACK_SETTINGS_KEY_PREFIX,
};
pub use self::git_settings::{
    default_git_settings, effective_git_settings, global_git_settings, global_git_settings_in_tx,
    parse_port_setting, resolve_git_settings, save_global_git_settings,
    save_global_git_settings_in_tx, validate_git_settings, without_project_only, GIT_SETTINGS_KEY,
    LEGACY_GIT_SETTING_KEYS, PROJECT_ONLY_KEYS,
};
pub use self::restrictions::{
    create_restriction_rule, delete_restriction_rule, detach_restriction_rule,
    effective_restriction_rules, list_restriction_rules, set_restriction_rule_excluded,
    update_restriction_rule,
};
