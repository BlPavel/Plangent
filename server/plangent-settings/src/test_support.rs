//! Shared test fixtures: an in-memory settings repository and a project
//! lookup stub implementing the cross-domain trait.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::models::{AppSetting, PartialGitSettings, ProjectSettingsRecord, SettingsResult};
use crate::repositories::{ProjectSettingsLookup, SettingsRepository};

/// In-memory `SettingsRepository` used by the service tests.
#[derive(Debug, Default)]
pub struct MemorySettingsRepository {
    rows: Mutex<BTreeMap<String, AppSetting>>,
}

impl MemorySettingsRepository {
    /// Creates an empty repository.
    pub fn new() -> Self {
        Self::default()
    }
}

impl SettingsRepository for MemorySettingsRepository {
    fn read(&self, key: &str) -> SettingsResult<Option<AppSetting>> {
        let rows = self.rows.lock().expect("settings mutex");
        Ok(rows.get(key).cloned())
    }

    fn write(&self, key: &str, value: &str) -> SettingsResult<()> {
        let mut rows = self.rows.lock().expect("settings mutex");
        rows.insert(
            key.to_string(),
            AppSetting {
                value: value.to_string(),
                updated_at: Some("2026-01-01 00:00:00".to_string()),
            },
        );
        Ok(())
    }
}

/// Creates a fresh in-memory settings repository behind an `Arc`.
pub fn memory_repository() -> Arc<MemorySettingsRepository> {
    Arc::new(MemorySettingsRepository::new())
}

/// `ProjectSettingsLookup` stub backed by an in-memory map.
#[derive(Debug, Default)]
pub struct StubProjects {
    records: Mutex<BTreeMap<String, ProjectSettingsRecord>>,
}

impl StubProjects {
    /// Creates an empty lookup.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or replaces one project/group record.
    pub fn insert(&self, record: ProjectSettingsRecord) {
        let mut records = self.records.lock().expect("projects mutex");
        records.insert(record.id.clone(), record);
    }
}

impl ProjectSettingsLookup for StubProjects {
    fn get_project_settings(&self, id: &str) -> SettingsResult<Option<ProjectSettingsRecord>> {
        let records = self.records.lock().expect("projects mutex");
        Ok(records.get(id).cloned())
    }
}

/// Builds a project/group slice for [`StubProjects`].
pub fn record(
    id: &str,
    is_group: bool,
    group_id: Option<&str>,
    git_settings: PartialGitSettings,
    default_agent_id: Option<&str>,
) -> ProjectSettingsRecord {
    ProjectSettingsRecord {
        id: id.to_string(),
        is_group,
        group_id: group_id.map(str::to_string),
        git_settings,
        default_agent_id: default_agent_id.map(str::to_string),
    }
}
