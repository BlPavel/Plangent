//! Settings domain module of the Plangent server.
//!
//! The crate owns application settings, the hierarchical Git settings, the
//! agent catalog and presets, agent selection by role, the agent-proxy
//! configuration and the instruction library: metadata, stored texts, agent
//! overrides, type validation from `common/library-types.json` and effective
//! text resolution across `direct → group → global → plangent-builtins`.
//! Instructions are stored in SQLite only; file projection belongs to Level 3
//! workflows and `plangent-agent-instructions`.
//!
//! Layers follow the standard database-domain layout: `models/` (data types
//! and errors), `services/` (business rules), `repositories/` (storage) and
//! `api.rs` (the public facade [`api::Settings`]). The low-level transactional
//! primitives for Level 3 workflows live in the `unchecked` module. The crate
//! depends on the Level 0 platform, utility and builtins crates and on
//! `plangent-projects`.

#![forbid(unsafe_code)]

pub mod api;
pub mod models;
pub mod repositories;
pub mod services;
pub mod unchecked;

#[cfg(test)]
mod test_support;

pub use api::Settings;
pub use models::{
    AgentChoice, AgentChoiceInput, AgentInput, AgentPatch, AgentPreset, AgentProxySettings,
    AgentPurpose, AgentRecord, AgentUpdateOutcome, AppSetting, CodeReviewSkillSelection,
    DeletedAgentRecord, ExplicitAgentOverride, FeedbackAgentSelection, FeedbackSettingKey,
    FeedbackSettingSource, FeedbackSettings, FeedbackSettingsPatch, FeedbackSettingsScope,
    FeedbackSettingsState, GitSettings, InstructionLevel, InstructionTextSource,
    InstructionTextState, LibraryAvailability, LibraryItemFilter, LibraryItemRecord,
    LibraryItemType, LibraryItemWithContent, LibraryOrigin, LibraryScope, MaterialReviewSkillType,
    PartialGitSettings, ProxyConnection, ResolvedGitSettings, ResolvedInstructionText,
    ResolvedLibraryItem, ResolvedRestrictionRule, ResolvedReviewSkill, RestrictionAction,
    RestrictionMatchMode, RestrictionRuleInput, RestrictionRuleKind, RestrictionRuleOverrides,
    RestrictionRuleRecord, RestrictionScope, ReviewSkillSummary, SaveFeedbackSettingsInput,
    SavedAgentProxy, SettingSource, SettingsError, SettingsResult, WorkspacePort,
};
pub use repositories::{AgentsRepository, InstructionsRepository};
