//! Low-level write primitives for Level 3 workflows.
//!
//! Transactional library operations work strictly on the supplied transaction
//! without acquiring the SQLite database mutex again. Callers are responsible
//! for validation outside the transaction, coordination with the agent runtime
//! and keeping the transaction open until commit.

use plangent_platform::db::sqlite::SqliteTransaction;
use plangent_platform::secrets::SecretVault;
use serde_json::Value;

use crate::api::Settings;
use crate::models::{
    AgentPatch, AgentRecord, AgentUpdateOutcome, AppSetting, DeletedAgentRecord,
    FeedbackSettingsScope, FeedbackSettingsState, LibraryItemFilter, LibraryItemMutationOutcome,
    LibraryItemRemovalOutcome, LibraryItemType, LibraryItemWithContent, LibraryScope,
    PartialGitSettings, ResolvedInstructionText, ResolvedLibraryItemWithContent,
    SaveFeedbackSettingsInput, SaveLibraryItemInput, SavedAgentProxy, SettingsResult,
};
use crate::services;

/// Validates and updates an agent without coordinating the runtime, project
/// defaults or instruction files. `AgentWorkflows` owns that coordination.
pub fn update_agent(
    settings: &Settings,
    id: &str,
    patch: &AgentPatch,
) -> SettingsResult<Option<AgentUpdateOutcome>> {
    services::agents::update_agent(settings.agents_repository(), id, patch.clone())
}

/// Soft-deletes an agent (or returns a pending deleted record) without runtime
/// or instruction side effects.
pub fn soft_delete_agent(
    settings: &Settings,
    id: &str,
) -> SettingsResult<Option<DeletedAgentRecord>> {
    services::agents::soft_delete_agent(settings.agents_repository(), id)
}

/// Validates and persists the agent proxy settings, encrypting the password
/// through the explicit vault or the facade's configured vault.
pub fn save_agent_proxy(
    settings: &Settings,
    input: &Value,
    vault: Option<&dyn SecretVault>,
) -> SettingsResult<SavedAgentProxy> {
    let repo = settings.settings_repository();
    match vault {
        Some(vault) => services::agent_proxy::save_agent_proxy(repo, vault, input),
        None => services::agent_proxy::save_agent_proxy(repo, settings.secret_vault(), input),
    }
}

/// Marks deletion cleanup as finished (`deletion_cleaned = 1`).
pub fn finish_agent_deletion(settings: &Settings, id: &str) -> SettingsResult<()> {
    services::agents::finish_agent_deletion(settings.agents_repository(), id)
}

/// Reads one library item with content and overrides inside `tx`.
pub fn get_library_item_in_tx(
    settings: &Settings,
    tx: &mut SqliteTransaction<'_>,
    id: &str,
) -> SettingsResult<Option<LibraryItemWithContent>> {
    let repo = settings.instructions_repository();
    let tx_ref: &SqliteTransaction<'_> = tx;
    services::instructions::get_library_item_in_tx(repo, tx_ref, id)
}

/// Lists library items with content and overrides inside `tx`.
pub fn list_library_items_with_content_in_tx(
    settings: &Settings,
    tx: &mut SqliteTransaction<'_>,
    filter: LibraryItemFilter,
) -> SettingsResult<Vec<LibraryItemWithContent>> {
    let repo = settings.instructions_repository();
    let tx_ref: &SqliteTransaction<'_> = tx;
    services::instructions::list_library_items_with_content_in_tx(repo, tx_ref, &filter)
}

/// Items applicable to a project or group inside `tx`, with content and origin.
pub fn library_items_for_in_tx(
    settings: &Settings,
    tx: &mut SqliteTransaction<'_>,
    project_id: &str,
    item_type: Option<LibraryItemType>,
) -> SettingsResult<Vec<ResolvedLibraryItemWithContent>> {
    let repo = settings.instructions_repository();
    let tx_ref: &SqliteTransaction<'_> = tx;
    services::instructions::library_items_for_in_tx(repo, tx_ref, project_id, item_type)
}

/// Resolves the effective instruction text inside `tx`.
pub fn resolve_instruction_text_in_tx(
    settings: &Settings,
    tx: &mut SqliteTransaction<'_>,
    item_type: LibraryItemType,
    project_id: Option<&str>,
) -> SettingsResult<ResolvedInstructionText> {
    let repo = settings.instructions_repository();
    let tx_ref: &SqliteTransaction<'_> = tx;
    services::instructions::resolve_instruction_text_in_tx(repo, tx_ref, item_type, project_id)
}

/// Resolves the instruction text for a specific editing scope inside `tx`.
pub fn instruction_text_for_in_tx(
    settings: &Settings,
    tx: &mut SqliteTransaction<'_>,
    item_type: LibraryItemType,
    project_id: Option<&str>,
    scope: LibraryScope,
) -> SettingsResult<ResolvedInstructionText> {
    let repo = settings.instructions_repository();
    let tx_ref: &SqliteTransaction<'_> = tx;
    services::instructions::instruction_text_for_in_tx(repo, tx_ref, item_type, project_id, scope)
}

/// Creates, updates or detaches a library item inside `tx`.
pub fn save_library_item_in_tx(
    settings: &Settings,
    tx: &mut SqliteTransaction<'_>,
    input: SaveLibraryItemInput,
) -> SettingsResult<LibraryItemMutationOutcome> {
    let repo = settings.instructions_repository();
    services::instructions::save_library_item_in_tx(repo, tx, input)
}

/// Removes a library item or excludes a shared item from one project inside
/// `tx`.
pub fn remove_or_exclude_library_item_in_tx(
    settings: &Settings,
    tx: &mut SqliteTransaction<'_>,
    id: &str,
    project_id: Option<&str>,
) -> SettingsResult<LibraryItemRemovalOutcome> {
    let repo = settings.instructions_repository();
    services::instructions::remove_or_exclude_library_item_in_tx(repo, tx, id, project_id)
}

/// Stores or removes one agent override inside `tx`.
pub fn set_library_override_in_tx(
    settings: &Settings,
    tx: &mut SqliteTransaction<'_>,
    item_id: &str,
    agent_type: &str,
    content: Option<&str>,
) -> SettingsResult<LibraryItemWithContent> {
    let repo = settings.instructions_repository();
    services::instructions::set_library_override(repo, tx, item_id, agent_type, content)
}

// App settings and Git settings inside an active transaction -----------------

/// Reads a generic app setting inside `tx`; absent reads as empty.
pub fn read_setting_in_tx(
    settings: &Settings,
    tx: &SqliteTransaction<'_>,
    key: &str,
) -> SettingsResult<AppSetting> {
    services::app_settings::read_setting_in_tx(settings.settings_repository(), tx, key)
}

/// Validates and writes a generic app setting inside `tx`.
pub fn write_setting_in_tx(
    settings: &Settings,
    tx: &SqliteTransaction<'_>,
    key: &str,
    value: &str,
) -> SettingsResult<()> {
    services::app_settings::write_setting_in_tx(settings.settings_repository(), tx, key, value)
}

/// App-wide Git settings read inside `tx`.
pub fn global_git_settings_in_tx(
    settings: &Settings,
    tx: &SqliteTransaction<'_>,
) -> SettingsResult<PartialGitSettings> {
    services::git_settings::global_git_settings_in_tx(settings.settings_repository(), tx)
}

/// Validates and stores the app-wide Git settings inside `tx`.
pub fn save_global_git_settings_in_tx(
    settings: &Settings,
    tx: &SqliteTransaction<'_>,
    value: &Value,
) -> SettingsResult<PartialGitSettings> {
    services::git_settings::save_global_git_settings_in_tx(
        settings.settings_repository(),
        tx,
        value,
    )
}

// Feedback settings inside an active transaction ----------------------------

/// Effective feedback settings read inside `tx`.
pub fn get_feedback_settings_in_tx(
    settings: &Settings,
    tx: &SqliteTransaction<'_>,
    scope: FeedbackSettingsScope,
    scope_id: Option<&str>,
) -> SettingsResult<FeedbackSettingsState> {
    let repo = settings.settings_repository();
    let instructions = settings.instructions_repository();
    let lookup_group = |id: &str| -> SettingsResult<Option<Option<String>>> {
        Ok(instructions
            .project_info_in_tx(tx, id)?
            .map(|project| project.group_id))
    };
    services::feedback_settings::get_feedback_settings_in_tx(
        repo,
        tx,
        &lookup_group,
        scope,
        scope_id,
    )
}

/// Validates and saves feedback settings inside `tx`.
pub fn save_feedback_settings_in_tx(
    settings: &Settings,
    tx: &SqliteTransaction<'_>,
    scope: FeedbackSettingsScope,
    scope_id: Option<&str>,
    input: SaveFeedbackSettingsInput,
) -> SettingsResult<FeedbackSettingsState> {
    let repo = settings.settings_repository();
    let instructions = settings.instructions_repository();
    let agents = settings.agents_repository();
    let lookup_group = |id: &str| -> SettingsResult<Option<Option<String>>> {
        Ok(instructions
            .project_info_in_tx(tx, id)?
            .map(|project| project.group_id))
    };
    let lookup_agent =
        |id: &str| -> SettingsResult<bool> { Ok(agents.get_in_tx(tx, id)?.is_some()) };
    services::feedback_settings::save_feedback_settings_in_tx(
        repo,
        tx,
        &lookup_group,
        &lookup_agent,
        scope,
        scope_id,
        input,
    )
}

// Agent catalog inside an active transaction ---------------------------------

/// Reads one non-deleted agent inside `tx`.
pub fn get_agent_in_tx(
    settings: &Settings,
    tx: &SqliteTransaction<'_>,
    id: &str,
) -> SettingsResult<Option<AgentRecord>> {
    services::agents::get_agent_in_tx(settings.agents_repository(), tx, id)
}

/// Lists non-deleted agents inside `tx`.
pub fn list_agents_in_tx(
    settings: &Settings,
    tx: &SqliteTransaction<'_>,
    active_only: bool,
) -> SettingsResult<Vec<AgentRecord>> {
    services::agents::list_agents_in_tx(settings.agents_repository(), tx, active_only)
}

/// Lists every agent row including soft-deleted records inside `tx`.
pub fn list_all_agents_in_tx(
    settings: &Settings,
    tx: &SqliteTransaction<'_>,
) -> SettingsResult<Vec<AgentRecord>> {
    services::agents::list_all_agents_in_tx(settings.agents_repository(), tx)
}

/// Validates and updates an agent inside `tx`.
pub fn update_agent_in_tx(
    settings: &Settings,
    tx: &SqliteTransaction<'_>,
    id: &str,
    patch: &AgentPatch,
) -> SettingsResult<Option<AgentUpdateOutcome>> {
    services::agents::update_agent_in_tx(settings.agents_repository(), tx, id, patch.clone())
}
