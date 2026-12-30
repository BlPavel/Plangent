//! SQLite storage of `settings_proposals`.
//!
//! Every SQL statement of the Assistant domain lives in this file. The
//! [`init_sqlite_schema`] DDL mirrors Node migration
//! `030-settings-proposals.ts` for standalone `cargo test` runs; production
//! migrations remain owned by Node.

use plangent_platform::db::sqlite::{SqliteDatabase, SqliteTransaction};
use rusqlite::{params, Connection, OptionalExtension};

use crate::models::{
    AssistantError, AssistantResult, SettingsProposalScope, SettingsProposalStatus,
    SettingsProposalView, StoredProposalData, StoredSettingsProposal,
};

use super::SettingsProposalsRepository;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS settings_proposals (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES agent_sessions(id) ON DELETE CASCADE,
  scope TEXT NOT NULL CHECK(scope IN ('global','group','project','source','agent')),
  target_id TEXT,
  status TEXT NOT NULL CHECK(status IN ('pending','applied','rejected','stale')),
  data TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (datetime('now')),
  updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_settings_proposals_session
  ON settings_proposals(session_id, created_at);
";

/// Applies the minimal DDL of the settings proposals table for standalone
/// tests. Idempotent; never migrates existing data.
pub fn init_sqlite_schema(db: &SqliteDatabase) -> AssistantResult<()> {
    db.with_connection(|conn| {
        conn.execute_batch(SCHEMA)?;
        Ok(())
    })?;
    Ok(())
}

/// SQLite implementation of [`SettingsProposalsRepository`].
#[derive(Debug, Clone)]
pub struct SqliteSettingsProposalsRepository {
    db: SqliteDatabase,
}

impl SqliteSettingsProposalsRepository {
    /// Wraps an open database (already migrated, or initialized with
    /// [`init_sqlite_schema`] in tests).
    pub fn new(db: SqliteDatabase) -> Self {
        Self { db }
    }

    fn with_conn<T>(
        &self,
        work: impl FnOnce(&Connection) -> AssistantResult<T>,
    ) -> AssistantResult<T> {
        let mut outcome: Option<AssistantResult<T>> = None;
        let result = self.db.with_connection(|conn| {
            outcome = Some(work(conn));
            Ok(())
        });
        match result {
            Ok(()) => outcome.unwrap_or_else(|| Err(AssistantError::internal("missing outcome"))),
            Err(error) => Err(error.into()),
        }
    }

    fn in_transaction<T>(
        &self,
        work: impl FnOnce(&mut SqliteTransaction<'_>) -> AssistantResult<T>,
    ) -> AssistantResult<T> {
        let mut outcome: Option<AssistantResult<T>> = None;
        let result = self.db.in_transaction(|tx| {
            outcome = Some(work(tx));
            Ok(())
        });
        match result {
            Ok(()) => outcome.unwrap_or_else(|| Err(AssistantError::internal("missing outcome"))),
            Err(error) => Err(error.into()),
        }
    }
}

const SELECT_COLUMNS: &str =
    "SELECT id, session_id, scope, target_id, status, data, created_at, updated_at FROM settings_proposals";

fn get_row(conn: &Connection, id: &str) -> AssistantResult<Option<StoredSettingsProposal>> {
    let sql = format!("{SELECT_COLUMNS} WHERE id = ?1");
    let mut statement = conn.prepare(&sql)?;
    let row = statement
        .query_row(params![id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
            ))
        })
        .optional()?;
    let Some((
        id,
        session_id,
        scope_text,
        target_id,
        status_text,
        data_text,
        created_at,
        updated_at,
    )) = row
    else {
        return Ok(None);
    };
    let scope = SettingsProposalScope::parse(&scope_text)
        .ok_or_else(|| AssistantError::internal(format!("Unknown proposal scope: {scope_text}")))?;
    let status = SettingsProposalStatus::parse(&status_text).ok_or_else(|| {
        AssistantError::internal(format!("Unknown proposal status: {status_text}"))
    })?;
    let data: StoredProposalData = serde_json::from_str(&data_text)?;
    let public = SettingsProposalView {
        id,
        session_id,
        scope,
        target_id,
        target_name: data.target_name,
        explanation: data.explanation,
        operations: data.public_operations,
        diff: data.public_diff,
        status,
        stale_reason: data.stale_reason,
        created_at,
        updated_at,
    };
    Ok(Some(StoredSettingsProposal {
        public,
        before_snapshot: data.before_snapshot,
        internal_operations: data.internal_operations,
    }))
}

impl SettingsProposalsRepository for SqliteSettingsProposalsRepository {
    fn insert(&self, proposal: &StoredSettingsProposal) -> AssistantResult<SettingsProposalView> {
        let data = StoredProposalData {
            target_name: proposal.public.target_name.clone(),
            explanation: proposal.public.explanation.clone(),
            internal_operations: proposal.internal_operations.clone(),
            public_operations: proposal.public.operations.clone(),
            public_diff: proposal.public.diff.clone(),
            before_snapshot: proposal.before_snapshot.clone(),
            stale_reason: proposal.public.stale_reason.clone(),
        };
        let encoded = serde_json::to_string(&data)?;
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO settings_proposals (id, session_id, scope, target_id, status, data) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    proposal.public.id,
                    proposal.public.session_id,
                    proposal.public.scope.as_str(),
                    proposal.public.target_id.as_deref(),
                    proposal.public.status.as_str(),
                    encoded,
                ],
            )?;
            get_row(conn, &proposal.public.id)?
                .map(|stored| stored.public)
                .ok_or_else(|| AssistantError::internal("inserted proposal disappeared"))
        })
    }

    fn get(&self, id: &str) -> AssistantResult<Option<StoredSettingsProposal>> {
        self.with_conn(|conn| get_row(conn, id))
    }

    fn list(&self, session_id: Option<&str>) -> AssistantResult<Vec<SettingsProposalView>> {
        self.with_conn(|conn| {
            let sql = if session_id.is_some() {
                format!("{SELECT_COLUMNS} WHERE session_id = ?1 ORDER BY created_at ASC, rowid ASC")
            } else {
                format!("{SELECT_COLUMNS} ORDER BY created_at ASC, rowid ASC")
            };
            let mut statement = conn.prepare(&sql)?;
            let mut proposals = Vec::new();
            if let Some(session_id) = session_id {
                let rows = statement.query_map(params![session_id], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                    ))
                })?;
                for row in rows {
                    proposals.push(row_to_view(row?)?);
                }
            } else {
                let rows = statement.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                    ))
                })?;
                for row in rows {
                    proposals.push(row_to_view(row?)?);
                }
            }
            Ok(proposals)
        })
    }

    fn reject(&self, id: &str) -> AssistantResult<SettingsProposalView> {
        self.in_transaction(|tx| {
            let conn = tx.conn();
            let Some(stored) = get_row(conn, id)? else {
                return Err(AssistantError::not_found("Settings proposal not found"));
            };
            if stored.public.status != SettingsProposalStatus::Pending {
                return Err(AssistantError::conflict(format!(
                    "Proposal is already {}",
                    stored.public.status.as_str()
                )));
            }
            conn.execute(
                "UPDATE settings_proposals SET status = 'rejected', updated_at = datetime('now') \
                 WHERE id = ?1",
                params![id],
            )?;
            get_row(conn, id)?
                .map(|stored| stored.public)
                .ok_or_else(|| AssistantError::internal("rejected proposal disappeared"))
        })
    }

    fn get_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
    ) -> AssistantResult<Option<StoredSettingsProposal>> {
        get_row(tx.conn(), id)
    }

    fn update_status_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        id: &str,
        status: SettingsProposalStatus,
        stale_reason: Option<&str>,
    ) -> AssistantResult<SettingsProposalView> {
        let conn = tx.conn();
        let Some(stored) = get_row(conn, id)? else {
            return Err(AssistantError::not_found("Settings proposal not found"));
        };
        let data = StoredProposalData {
            target_name: stored.public.target_name.clone(),
            explanation: stored.public.explanation.clone(),
            internal_operations: stored.internal_operations.clone(),
            public_operations: stored.public.operations.clone(),
            public_diff: stored.public.diff.clone(),
            before_snapshot: stored.before_snapshot.clone(),
            stale_reason: stale_reason.map(str::to_string),
        };
        let encoded = serde_json::to_string(&data)?;
        conn.execute(
            "UPDATE settings_proposals SET status = ?1, data = ?2, updated_at = datetime('now') \
             WHERE id = ?3",
            params![status.as_str(), encoded, id],
        )?;
        get_row(conn, id)?
            .map(|stored| stored.public)
            .ok_or_else(|| AssistantError::internal("updated proposal disappeared"))
    }
}

type RawRow = (
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
);

fn row_to_view(row: RawRow) -> AssistantResult<SettingsProposalView> {
    let (id, session_id, scope_text, target_id, status_text, data_text, created_at, updated_at) =
        row;
    let scope = SettingsProposalScope::parse(&scope_text)
        .ok_or_else(|| AssistantError::internal(format!("Unknown proposal scope: {scope_text}")))?;
    let status = SettingsProposalStatus::parse(&status_text).ok_or_else(|| {
        AssistantError::internal(format!("Unknown proposal status: {status_text}"))
    })?;
    let data: StoredProposalData = serde_json::from_str(&data_text)?;
    Ok(SettingsProposalView {
        id,
        session_id,
        scope,
        target_id,
        target_name: data.target_name,
        explanation: data.explanation,
        operations: data.public_operations,
        diff: data.public_diff,
        status,
        stale_reason: data.stale_reason,
        created_at,
        updated_at,
    })
}
