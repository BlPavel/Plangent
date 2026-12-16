//! SQLite storage of the settings domain.
//!
//! All SQL and every use of `plangent_platform::db::sqlite` live in this
//! file. The DDL fixture mirrors the `app_settings` table of the Node schema
//! migration `001-schema.ts`, so standalone `cargo test` runs on `:memory:`
//! databases see the production shape. In the running server Node owns
//! migrations; [`init_sqlite_schema`] is only a test fixture
//! (`CREATE TABLE IF NOT EXISTS` keeps it a no-op on an already migrated
//! database).

use plangent_platform::db::sqlite::SqliteDatabase;
use rusqlite::{params, OptionalExtension};

use crate::models::{AppSetting, SettingsResult};

use super::SettingsRepository;

/// Minimal DDL of the `app_settings` table, mirroring `001-schema.ts`.
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS app_settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL,
  updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
";

/// Applies the minimal DDL of `app_settings` for standalone tests. Idempotent;
/// never migrates existing data.
pub fn init_sqlite_schema(db: &SqliteDatabase) -> SettingsResult<()> {
    db.with_connection(|conn| {
        conn.execute_batch(SCHEMA)?;
        Ok(())
    })?;
    Ok(())
}

/// SQLite implementation of the `app_settings` storage contract.
#[derive(Debug, Clone)]
pub struct SqliteSettingsRepository {
    db: SqliteDatabase,
}

impl SqliteSettingsRepository {
    /// Wraps an open database (already migrated, or initialized with
    /// [`init_sqlite_schema`] in tests).
    pub fn new(db: SqliteDatabase) -> Self {
        Self { db }
    }
}

impl SettingsRepository for SqliteSettingsRepository {
    fn read(&self, key: &str) -> SettingsResult<Option<AppSetting>> {
        Ok(self.db.with_connection(|conn| {
            let row = conn
                .query_row(
                    "SELECT value, updated_at FROM app_settings WHERE key = ?1",
                    params![key],
                    |row| {
                        Ok(AppSetting {
                            value: row.get(0)?,
                            updated_at: Some(row.get(1)?),
                        })
                    },
                )
                .optional()?;
            Ok(row)
        })?)
    }

    fn write(&self, key: &str, value: &str) -> SettingsResult<()> {
        self.db.with_connection(|conn| {
            conn.execute(
                "INSERT INTO app_settings (key, value, updated_at) VALUES (?1, ?2, datetime('now')) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                params![key, value],
            )?;
            Ok(())
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SettingsError;

    fn repository() -> SqliteSettingsRepository {
        let db = SqliteDatabase::open_in_memory().expect("open database");
        init_sqlite_schema(&db).expect("schema");
        SqliteSettingsRepository::new(db)
    }

    #[test]
    fn missing_rows_read_as_none() {
        let repo = repository();
        assert_eq!(repo.read("improvement-notes").expect("read"), None);
    }

    #[test]
    fn writes_and_reads_a_setting_row() {
        let repo = repository();
        repo.write("improvement-notes", "Заметка").expect("write");
        let row = repo
            .read("improvement-notes")
            .expect("read")
            .expect("stored row");
        assert_eq!(row.value, "Заметка");
        let updated_at = row.updated_at.expect("updated_at is filled by SQLite");
        assert!(!updated_at.is_empty());
    }

    #[test]
    fn writes_upsert_the_value_and_timestamp() {
        let repo = repository();
        repo.write("command_slots", "2").expect("insert");
        let first = repo.read("command_slots").unwrap().unwrap().updated_at;
        repo.write("command_slots", "4").expect("upsert");
        let second = repo.read("command_slots").unwrap().unwrap();
        assert_eq!(second.value, "4");
        assert!(second.updated_at.is_some());
        assert_eq!(
            first, second.updated_at,
            "same-second writes share a timestamp"
        );
        assert_eq!(
            repo.read("command_slots").unwrap().unwrap().value,
            "4",
            "one row per key"
        );
    }

    #[test]
    fn empty_values_are_stored_instead_of_deleted() {
        let repo = repository();
        repo.write("agent_cli_install", "auto").expect("write");
        repo.write("agent_cli_install", "").expect("clear");
        let row = repo.read("agent_cli_install").unwrap().unwrap();
        assert_eq!(row.value, "");
    }

    #[test]
    fn schema_initialization_is_idempotent() {
        let db = SqliteDatabase::open_in_memory().expect("open database");
        init_sqlite_schema(&db).expect("schema");
        init_sqlite_schema(&db).expect("schema again");
        let repo = SqliteSettingsRepository::new(db);
        repo.write("improvement-notes", "note").expect("write");
        assert_eq!(
            repo.read("improvement-notes").unwrap().unwrap().value,
            "note"
        );
    }

    #[test]
    fn closed_database_maps_to_internal_error() {
        let db = SqliteDatabase::open_in_memory().expect("open database");
        init_sqlite_schema(&db).expect("schema");
        let repo = SqliteSettingsRepository::new(db.clone());
        db.close();
        let error = repo.read("improvement-notes").expect_err("closed");
        assert!(matches!(error, SettingsError::Internal { .. }));
        assert!(error.to_string().contains("closed"));
        let error = repo.write("improvement-notes", "note").expect_err("closed");
        assert!(matches!(error, SettingsError::Internal { .. }));
    }
}
