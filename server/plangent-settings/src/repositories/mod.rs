//! Storage contracts of the settings domain.
//!
//! `SettingsRepository` owns the `app_settings` table and
//! `RestrictionRulesRepository` owns the `restriction_rules` table; the SQLite
//! implementations live in [`sqlite`]. `ProjectSettingsLookup` is the only
//! cross-domain dependency of the crate and is implemented at the composition
//! level (`plangent-node`) over `plangent-projects`, so the settings crate
//! never links another domain crate.

pub mod sqlite;

use crate::models::{AppSetting, ProjectSettingsRecord, RestrictionRuleRecord, SettingsResult};

/// Storage of the `app_settings` key/value table.
pub trait SettingsRepository: Send + Sync {
    /// Reads one row; `None` when the key was never written.
    fn read(&self, key: &str) -> SettingsResult<Option<AppSetting>>;
    /// Inserts or updates one row and refreshes `updated_at`.
    fn write(&self, key: &str, value: &str) -> SettingsResult<()>;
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

/// Access to the project/group slice required for settings inheritance.
pub trait ProjectSettingsLookup: Send + Sync {
    /// Reads the stored Git settings and defaults of a project or group;
    /// `None` when the record does not exist.
    fn get_project_settings(&self, id: &str) -> SettingsResult<Option<ProjectSettingsRecord>>;
}
