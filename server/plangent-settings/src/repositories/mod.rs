//! Storage contracts of the settings domain.
//!
//! `SettingsRepository` owns the `app_settings` table,
//! `RestrictionRulesRepository` owns the `restriction_rules` table and
//! `AgentsRepository` owns the `agents` table; the SQLite implementations live
//! in [`sqlite`]. Project inheritance reads the direct `plangent-projects`
//! facade. Cross-domain coordination of catalog mutations belongs to Level 3
//! workflows.

pub mod sqlite;

use plangent_platform::db::sqlite::SqliteTransaction;

use crate::models::{
    AgentInput, AgentPatch, AgentPreset, AgentRecord, AppSetting, InstructionProjectInfo,
    LibraryItemFilter, LibraryItemRecord, LibraryItemWithContent, LibraryItemWriteValues,
    RestrictionRuleRecord, SettingsResult,
};

/// Storage of the `app_settings` key/value table.
///
/// The `*_in_tx` primitives operate strictly on the supplied transaction
/// connection and never acquire the database mutex again.
pub trait SettingsRepository: Send + Sync {
    /// Reads one row; `None` when the key was never written.
    fn read(&self, key: &str) -> SettingsResult<Option<AppSetting>>;
    /// Inserts or updates one row and refreshes `updated_at`.
    fn write(&self, key: &str, value: &str) -> SettingsResult<()>;
    /// Deletes one row; returns whether a row existed.
    fn delete(&self, key: &str) -> SettingsResult<bool>;
    /// Reads one row from the active transaction.
    fn read_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        key: &str,
    ) -> SettingsResult<Option<AppSetting>>;
    /// Inserts or updates one row inside the active transaction.
    fn write_in_tx(&self, tx: &SqliteTransaction<'_>, key: &str, value: &str)
        -> SettingsResult<()>;
    /// Deletes one row inside the active transaction.
    fn delete_in_tx(&self, tx: &SqliteTransaction<'_>, key: &str) -> SettingsResult<bool>;
}

/// Storage of the instruction library tables: `library_items`,
/// `library_item_targets`, `library_item_exclusions` and `library_overrides`.
///
/// The `*_in_tx` primitives operate strictly on the supplied transaction
/// connection and never acquire the database mutex again.
pub trait InstructionsRepository: Send + Sync {
    /// Lists metadata of items matching `filter`.
    fn list_library_items(
        &self,
        filter: &LibraryItemFilter,
    ) -> SettingsResult<Vec<LibraryItemRecord>>;

    /// Lists metadata of items matching `filter` from the active transaction.
    fn list_library_items_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        filter: &LibraryItemFilter,
    ) -> SettingsResult<Vec<LibraryItemRecord>>;

    /// Lists items matching `filter` with content and agent overrides.
    fn list_library_items_with_content(
        &self,
        filter: &LibraryItemFilter,
    ) -> SettingsResult<Vec<LibraryItemWithContent>>;

    /// Reads one item with content and overrides.
    fn get_library_item(&self, id: &str) -> SettingsResult<Option<LibraryItemWithContent>>;

    /// Reads one item with content and overrides from the active transaction.
    fn get_library_item_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
    ) -> SettingsResult<Option<LibraryItemWithContent>>;

    /// Lists items with content and overrides from the active transaction.
    fn list_library_items_with_content_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        filter: &LibraryItemFilter,
    ) -> SettingsResult<Vec<LibraryItemWithContent>>;

    /// Looks up the project fields needed by instruction validation inside the
    /// active transaction without touching the database mutex.
    fn project_info_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
    ) -> SettingsResult<Option<InstructionProjectInfo>>;

    /// Inserts a new item and its targets inside the active transaction.
    fn insert_library_item_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        values: &LibraryItemWriteValues,
    ) -> SettingsResult<LibraryItemWithContent>;

    /// Updates an existing item and replaces its targets inside the active
    /// transaction.
    fn update_library_item_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        values: &LibraryItemWriteValues,
    ) -> SettingsResult<LibraryItemWithContent>;

    /// Deletes an item and its dependent rows inside the active transaction.
    fn delete_library_item_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        id: &str,
    ) -> SettingsResult<bool>;

    /// Adds or removes a project exclusion of a shared item inside the active
    /// transaction.
    fn set_library_excluded_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        item_id: &str,
        project_id: &str,
        excluded: bool,
    ) -> SettingsResult<()>;

    /// Stores or deletes one agent override inside the active transaction and
    /// returns the updated item.
    fn set_library_override_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        item_id: &str,
        agent_type: &str,
        content: Option<&str>,
    ) -> SettingsResult<LibraryItemWithContent>;

    /// Copies all agent overrides from one item to another inside the active
    /// transaction, returning the copied agent types.
    fn copy_library_overrides_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        from_id: &str,
        to_id: &str,
    ) -> SettingsResult<Vec<String>>;
}

/// Storage of the `restriction_rules` table.
///
/// Timestamps are assigned by storage: empty `created_at`/`updated_at` values
/// are filled with the current time, and `update` refreshes `updated_at` when
/// it is empty.
pub trait RestrictionRulesRepository: Send + Sync {
    /// Reads every stored rule.
    fn list_all(&self) -> SettingsResult<Vec<RestrictionRuleRecord>>;
    /// Reads one rule by identifier.
    fn get(&self, id: &str) -> SettingsResult<Option<RestrictionRuleRecord>>;
    /// Inserts a complete rule.
    fn insert(&self, record: &RestrictionRuleRecord) -> SettingsResult<()>;
    /// Updates a rule; a missing rule is a `NotFound` error.
    fn update(&self, record: &RestrictionRuleRecord) -> SettingsResult<()>;
    /// Deletes a rule and reports whether a row was removed.
    fn delete(&self, id: &str) -> SettingsResult<bool>;
    /// Atomically inserts a detached project copy and updates its parent.
    ///
    /// The SQLite implementation wraps both writes in one transaction; other
    /// repositories get a sequential fallback.
    fn detach_rule(
        &self,
        parent: &RestrictionRuleRecord,
        child: &RestrictionRuleRecord,
    ) -> SettingsResult<()> {
        self.insert(child)?;
        self.update(parent)
    }
}

/// Storage of the `agents` catalog table (DBMS-neutral).
///
/// The `*_in_tx` primitives operate strictly on the supplied transaction
/// connection and never acquire the database mutex again.
pub trait AgentsRepository: Send + Sync {
    /// Non-deleted agents; `active_only` additionally hides inactive ones.
    fn list(&self, active_only: bool) -> SettingsResult<Vec<AgentRecord>>;
    /// Non-deleted agents from the active transaction.
    fn list_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        active_only: bool,
    ) -> SettingsResult<Vec<AgentRecord>>;
    /// Every row, including soft-deleted records (for stale layout cleanup).
    fn list_all_including_deleted(&self) -> SettingsResult<Vec<AgentRecord>>;
    /// Every row including soft-deleted records from the active transaction.
    fn list_all_including_deleted_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
    ) -> SettingsResult<Vec<AgentRecord>>;
    /// Reads one non-deleted agent.
    fn get(&self, id: &str) -> SettingsResult<Option<AgentRecord>>;
    /// Reads one non-deleted agent from the active transaction.
    fn get_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
    ) -> SettingsResult<Option<AgentRecord>>;
    /// Inserts a new agent with a generated identifier.
    fn create(&self, input: &AgentInput) -> SettingsResult<AgentRecord>;
    /// Updates a non-deleted agent; `None` when it does not exist.
    fn update(&self, id: &str, patch: &AgentPatch) -> SettingsResult<Option<AgentRecord>>;
    /// Updates a non-deleted agent inside the active transaction.
    fn update_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
        patch: &AgentPatch,
    ) -> SettingsResult<Option<AgentRecord>>;
    /// Atomically soft-deletes an agent with the `[deleted:<id>]` name suffix
    /// and `active = 0`; returns the deleted record.
    fn soft_delete(&self, id: &str) -> SettingsResult<Option<AgentRecord>>;
    /// Reads the internal name of a deleted agent whose cleanup is pending.
    fn pending_deletion(&self, id: &str) -> SettingsResult<Option<String>>;
    /// Records completion after all deletion cleanup succeeds.
    fn finish_deletion(&self, id: &str) -> SettingsResult<()>;
    /// Seeds built-in agents without overwriting existing or soft-deleted
    /// records.
    fn seed_presets(&self, presets: &[AgentPreset]) -> SettingsResult<()>;
}
