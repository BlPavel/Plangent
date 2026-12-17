//! Shared test fixtures: an in-memory settings repository and a project
//! lookup stub implementing the cross-domain trait.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::models::{
    AppSetting, PartialGitSettings, ProjectSettingsRecord, RestrictionRuleRecord, SettingsError,
    SettingsResult,
};
use crate::repositories::{ProjectSettingsLookup, RestrictionRulesRepository, SettingsRepository};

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

/// In-memory `RestrictionRulesRepository` used by the service tests.
#[derive(Debug, Default)]
pub struct MemoryRestrictionRulesRepository {
    rules: Mutex<BTreeMap<String, RestrictionRuleRecord>>,
}

impl MemoryRestrictionRulesRepository {
    /// Creates an empty repository.
    pub fn new() -> Self {
        Self::default()
    }

    fn stamp(mut record: RestrictionRuleRecord) -> RestrictionRuleRecord {
        if record.created_at.is_empty() {
            record.created_at = "2026-01-01 00:00:00".to_string();
        }
        if record.updated_at.is_empty() {
            record.updated_at = "2026-01-01 00:00:00".to_string();
        }
        record
    }
}

impl RestrictionRulesRepository for MemoryRestrictionRulesRepository {
    fn list_all(&self) -> SettingsResult<Vec<RestrictionRuleRecord>> {
        let rules = self.rules.lock().expect("restriction rules mutex");
        let mut values: Vec<_> = rules.values().cloned().collect();
        values.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(values)
    }

    fn get(&self, id: &str) -> SettingsResult<Option<RestrictionRuleRecord>> {
        let rules = self.rules.lock().expect("restriction rules mutex");
        Ok(rules.get(id).cloned())
    }

    fn insert(&self, record: &RestrictionRuleRecord) -> SettingsResult<()> {
        let mut rules = self.rules.lock().expect("restriction rules mutex");
        rules.insert(record.id.clone(), Self::stamp(record.clone()));
        Ok(())
    }

    fn update(&self, record: &RestrictionRuleRecord) -> SettingsResult<()> {
        let mut rules = self.rules.lock().expect("restriction rules mutex");
        if !rules.contains_key(&record.id) {
            return Err(SettingsError::NotFound {
                message: "Restriction rule not found".to_string(),
            });
        }
        rules.insert(record.id.clone(), Self::stamp(record.clone()));
        Ok(())
    }

    fn delete(&self, id: &str) -> SettingsResult<bool> {
        let mut rules = self.rules.lock().expect("restriction rules mutex");
        Ok(rules.remove(id).is_some())
    }

    fn detach_rule(
        &self,
        parent: &RestrictionRuleRecord,
        child: &RestrictionRuleRecord,
    ) -> SettingsResult<()> {
        let mut rules = self.rules.lock().expect("restriction rules mutex");
        if !rules.contains_key(&parent.id) {
            return Err(SettingsError::NotFound {
                message: "Restriction rule not found".to_string(),
            });
        }
        rules.insert(child.id.clone(), Self::stamp(child.clone()));
        rules.insert(parent.id.clone(), Self::stamp(parent.clone()));
        Ok(())
    }
}

/// Creates a fresh in-memory restriction rules repository behind an `Arc`.
pub fn memory_restrictions_repository() -> Arc<MemoryRestrictionRulesRepository> {
    Arc::new(MemoryRestrictionRulesRepository::new())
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
