//! Settings domain module of the Plangent server.
//!
//! The crate owns application settings, the hierarchical Git settings, the
//! agent catalog and presets, agent selection by role and the agent-proxy
//! configuration. It stores values in `app_settings`, `restriction_rules` and
//! `agents` and never applies them at runtime: the loopback proxy, the
//! command-slot queue and the agent launcher stay in Node.js / the agent
//! runtime. Catalog mutations are coordinated with the runtime through the
//! [`repositories::AgentRuntimeGuard`] and
//! [`repositories::ProjectAgentCleaner`] traits implemented at the
//! composition level.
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
    AgentChoice, AgentChoiceInput, AgentInput, AgentPatch, AgentPreset, AgentProxySettings,
    AgentPurpose, AgentRecord, AppSetting, ExplicitAgentOverride, GitSettings, LayoutProfile,
    LayoutSlot, MainLayout, PartialGitSettings, ProjectSettingsRecord, ProxyConnection,
    ResolvedGitSettings, ResolvedRestrictionRule, RestrictionAction, RestrictionMatchMode,
    RestrictionRuleInput, RestrictionRuleKind, RestrictionRuleOverrides, RestrictionRuleRecord,
    RestrictionScope, SavedAgentProxy, SettingSource, SettingsError, SettingsResult, WorkspacePort,
};
pub use repositories::{AgentRuntimeGuard, AgentsRepository, ProjectAgentCleaner};
