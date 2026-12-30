//! Data types, defaults and errors of the settings domain.

mod agent;
mod agent_choice;
mod agent_proxy;
mod app_setting;
mod error;
mod feedback_settings;
mod git_settings;
mod instructions;
mod restrictions;

pub(crate) use self::agent::duplicate_agent_name_error;
pub use self::agent::{
    preset_id_for_seeded_agent, seeded_agent_id_for_preset, AgentInput, AgentPatch, AgentPreset,
    AgentRecord, AgentUpdateOutcome, DeletedAgentRecord, LayoutProfile, LayoutSlot, MainLayout,
};
pub use self::agent_choice::{AgentChoice, AgentChoiceInput, AgentPurpose, ExplicitAgentOverride};
pub use self::agent_proxy::{AgentProxySettings, ProxyConnection, SavedAgentProxy};
pub use self::app_setting::AppSetting;
pub use self::error::{SettingsError, SettingsResult};
pub use self::feedback_settings::{
    FeedbackAgentSelection, FeedbackSettingKey, FeedbackSettingSource, FeedbackSettings,
    FeedbackSettingsPatch, FeedbackSettingsScope, FeedbackSettingsState, SaveFeedbackSettingsInput,
    FEEDBACK_SETTING_FIELDS,
};
pub use self::git_settings::{
    GitSettings, PartialGitSettings, ResolvedGitSettings, SettingSource, WorkspacePort,
    GIT_SETTING_FIELDS,
};
pub use self::instructions::{
    is_global_only_type, is_text_instruction_type, library_type_rule, library_type_rules,
    CodeReviewSkillSelection, InheritedInstructionText, InstructionLevel, InstructionProjectInfo,
    InstructionTextSource, InstructionTextSourceLevel, InstructionTextState, LibraryAvailability,
    LibraryItemFilter, LibraryItemMutationOutcome, LibraryItemRecord, LibraryItemRemovalOutcome,
    LibraryItemType, LibraryItemWithContent, LibraryItemWriteValues, LibraryOrigin, LibraryScope,
    LibraryTypeRule, MaterialReviewSkillType, ResolvedInstructionText, ResolvedLibraryItem,
    ResolvedLibraryItemWithContent, ResolvedReviewSkill, ReviewSkillSummary, SaveLibraryItemInput,
};
pub use self::restrictions::{
    ResolvedRestrictionRule, RestrictionAction, RestrictionMatchMode, RestrictionRuleInput,
    RestrictionRuleKind, RestrictionRuleOverrides, RestrictionRuleRecord, RestrictionScope,
};
