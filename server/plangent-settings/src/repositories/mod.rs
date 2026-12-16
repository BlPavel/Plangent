//! Storage contracts of the settings domain.
//!
//! `SettingsRepository` owns the `app_settings` table; the SQLite
//! implementation lives in [`sqlite`]. `ProjectSettingsLookup` is the only
//! cross-domain dependency of the crate and is implemented at the composition
//! level (`plangent-node`) over `plangent-projects`, so the settings crate
//! never links another domain crate.

pub mod sqlite;

use crate::models::{AppSetting, ProjectSettingsRecord, SettingsResult};

/// Storage of the `app_settings` key/value table.
pub trait SettingsRepository: Send + Sync {
    /// Reads one row; `None` when the key was never written.
    fn read(&self, key: &str) -> SettingsResult<Option<AppSetting>>;
    /// Inserts or updates one row and refreshes `updated_at`.
    fn write(&self, key: &str, value: &str) -> SettingsResult<()>;
}

/// Access to the project/group slice required for settings inheritance.
pub trait ProjectSettingsLookup: Send + Sync {
    /// Reads the stored Git settings and defaults of a project or group;
    /// `None` when the record does not exist.
    fn get_project_settings(&self, id: &str) -> SettingsResult<Option<ProjectSettingsRecord>>;
}
