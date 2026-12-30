//! Storage contracts of the Assistant domain.

pub mod sqlite;

use plangent_platform::db::sqlite::SqliteTransaction;

use crate::models::{
    AssistantResult, SettingsProposalStatus, SettingsProposalView, StoredSettingsProposal,
};

/// Storage of the `settings_proposals` table.
///
/// All SQL lives in [`sqlite`]. The `*_in_tx` methods work strictly on the
/// supplied transaction without acquiring the database mutex again.
pub trait SettingsProposalsRepository: Send + Sync {
    /// Inserts a pending proposal and returns its public view with timestamps.
    fn insert(&self, proposal: &StoredSettingsProposal) -> AssistantResult<SettingsProposalView>;

    /// Reads one proposal including its internal snapshot and operations.
    fn get(&self, id: &str) -> AssistantResult<Option<StoredSettingsProposal>>;

    /// Lists public proposal views, optionally filtered by session.
    fn list(&self, session_id: Option<&str>) -> AssistantResult<Vec<SettingsProposalView>>;

    /// Marks a pending proposal rejected; returns the updated public view.
    fn reject(&self, id: &str) -> AssistantResult<SettingsProposalView>;

    /// Reads one proposal inside an active transaction.
    fn get_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
    ) -> AssistantResult<Option<StoredSettingsProposal>>;

    /// Updates proposal status (and optional stale reason) inside `tx`.
    fn update_status_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        id: &str,
        status: SettingsProposalStatus,
        stale_reason: Option<&str>,
    ) -> AssistantResult<SettingsProposalView>;
}
