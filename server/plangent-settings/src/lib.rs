//! Settings domain module of the Plangent server.
//!
//! The crate owns application settings, the hierarchical Git settings,
//! agent selection by role and the agent-proxy configuration. It stores
//! values in the `app_settings` table and never applies them at runtime:
//! the loopback proxy, the command-slot queue and the agent launcher stay in
//! Node.js.
//!
//! Layers follow the standard database-domain layout: `models/` (data types
//! and errors), `services/` (business rules), `repositories/` (storage) and
//! `api.rs` (the public facade [`api::Settings`]). The crate depends only on
//! the Level 0 platform and utility crates; project data arrives through the
//! [`repositories::ProjectSettingsLookup`] trait implemented at the
//! composition level.

#![forbid(unsafe_code)]

pub mod api;
pub mod models;
pub mod repositories;
pub mod services;

#[cfg(test)]
mod test_support;

pub use api::Settings;
pub use models::{
    AgentChoice, AgentChoiceInput, AgentProxySettings, AgentPurpose, AppSetting,
    ExplicitAgentOverride, GitSettings, PartialGitSettings, ProjectSettingsRecord, ProxyConnection,
    ResolvedGitSettings, ResolvedRestrictionRule, RestrictionAction, RestrictionMatchMode,
    RestrictionRuleInput, RestrictionRuleKind, RestrictionRuleOverrides, RestrictionRuleRecord,
    RestrictionScope, SavedAgentProxy, SettingSource, SettingsError, SettingsResult, WorkspacePort,
};
