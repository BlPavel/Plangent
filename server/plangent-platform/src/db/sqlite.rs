//! SQLite driver of the platform database layer.
//!
//! `SqliteDatabase` wraps a single `rusqlite::Connection` (bundled SQLite) in
//! `Arc<Mutex<Option<Connection>>>`, so clones share one serialized connection
//! and `close()` synchronously releases the OS file handle — required on
//! Windows before the database directory can be removed. File databases run
//! with `journal_mode = WAL`, `foreign_keys = ON` and `busy_timeout = 5000`,
//! matching the Node-side `better-sqlite3` settings while both runtimes share
//! `plangent.db` during the migration period.
//!
//! Atomic work runs through `in_transaction`, which acquires the mutex once
//! and drives SQLite `SAVEPOINT`s: the top level uses `sp_0`, nested calls on
//! `SqliteTransaction` use `sp_<depth>`. Never call
//! `SqliteDatabase::in_transaction` (or `with_connection`) from inside a
//! transaction closure: the mutex is not reentrant and the call would
//! deadlock. Use `SqliteTransaction::in_transaction` and
//! `SqliteTransaction::conn` instead.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rusqlite::Connection;

use super::{DbError, DbResult};

/// `busy_timeout` shared with the Node-side `better-sqlite3` connection.
const BUSY_TIMEOUT_MS: i32 = 5000;

/// Thread-safe wrapper around one SQLite connection.
///
/// Clones share the same connection and the same closed state.
#[derive(Clone, Debug)]
pub struct SqliteDatabase {
    connection: Arc<Mutex<Option<Connection>>>,
}

impl SqliteDatabase {
    /// Opens a file database with `WAL`, `foreign_keys = ON` and
    /// `busy_timeout = 5000`.
    pub fn open(path: impl AsRef<Path>) -> DbResult<Self> {
        let path = path.as_ref();
        let target = path.display().to_string();
        let conn = Connection::open(path).map_err(|error| open_error(&target, error))?;
        configure(&conn, &target, true)?;
        Ok(Self::from_connection(conn))
    }

    /// Opens an isolated in-memory database for standalone tests.
    ///
    /// WAL does not apply to memory databases; `foreign_keys = ON` and
    /// `busy_timeout = 5000` are still applied.
    pub fn open_in_memory() -> DbResult<Self> {
        let target = ":memory:".to_string();
        let conn = Connection::open_in_memory().map_err(|error| open_error(&target, error))?;
        configure(&conn, &target, false)?;
        Ok(Self::from_connection(conn))
    }

    /// Runs synchronous work on the connection under the internal lock.
    ///
    /// Must not be called from inside an `in_transaction` closure.
    pub fn with_connection<T>(&self, work: impl FnOnce(&Connection) -> DbResult<T>) -> DbResult<T> {
        let guard = self.lock()?;
        let conn = guard.as_ref().ok_or(DbError::Closed)?;
        work(conn)
    }

    /// Runs atomic work in a top-level transaction (`SAVEPOINT sp_0`).
    ///
    /// The mutex is acquired exactly once. On `Ok` the savepoint is released
    /// (commit). If the work or commit fails, the savepoint is rolled back
    /// and the original error is propagated.
    /// Nested atomic work must use [`SqliteTransaction::in_transaction`].
    pub fn in_transaction<T>(
        &self,
        work: impl FnOnce(&mut SqliteTransaction<'_>) -> DbResult<T>,
    ) -> DbResult<T> {
        let mut guard = self.lock()?;
        let conn = guard.as_mut().ok_or(DbError::Closed)?;
        let mut tx = SqliteTransaction::begin(conn, 0)?;
        let result = work(&mut tx);
        tx.finish(result)
    }

    /// Synchronously closes the connection and releases the OS file handle.
    ///
    /// Idempotent; every later operation returns [`DbError::Closed`].
    pub fn close(&self) {
        // Recover even from a poisoned lock: releasing the OS handle must
        // always succeed, because on Windows an open handle blocks removal
        // of the database directory.
        let mut guard = self
            .connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *guard = None;
        // The connection is gone, so a panic-era poisoned lock must not mask
        // `DbError::Closed` for later operations.
        self.connection.clear_poison();
    }

    fn from_connection(conn: Connection) -> Self {
        Self {
            connection: Arc::new(Mutex::new(Some(conn))),
        }
    }

    fn lock(&self) -> DbResult<MutexGuard<'_, Option<Connection>>> {
        self.connection.lock().map_err(|_| DbError::Query {
            message: "sqlite connection mutex poisoned".to_string(),
        })
    }
}

/// Context of an active transaction on an already locked connection.
///
/// Holds the connection reference and the savepoint depth; nested calls create
/// `SAVEPOINT sp_<depth + 1>` without touching the database mutex again.
pub struct SqliteTransaction<'a> {
    conn: &'a Connection,
    depth: usize,
}

impl<'a> SqliteTransaction<'a> {
    /// The connection of the active transaction, for direct SQL work.
    pub fn conn(&self) -> &Connection {
        self.conn
    }

    /// Runs nested atomic work in `SAVEPOINT sp_<depth + 1>`.
    ///
    /// Rolling back the nested savepoint keeps the outer transaction usable;
    /// rolling back the outer one discards nested commits as well.
    pub fn in_transaction<T>(
        &mut self,
        work: impl FnOnce(&mut SqliteTransaction<'_>) -> DbResult<T>,
    ) -> DbResult<T> {
        let mut nested = SqliteTransaction::begin(self.conn, self.depth + 1)?;
        let result = work(&mut nested);
        nested.finish(result)
    }

    fn begin(conn: &'a Connection, depth: usize) -> DbResult<Self> {
        if depth == 0 {
            // Acquire the write lock up front so SQLite honours `busy_timeout`
            // instead of returning an immediate SQLITE_BUSY on deferred lock upgrade.
            conn.execute_batch("BEGIN IMMEDIATE;")?;
        } else {
            conn.execute_batch(&format!("SAVEPOINT sp_{depth};"))?;
        }
        Ok(Self { conn, depth })
    }

    fn finish<T>(self, result: DbResult<T>) -> DbResult<T> {
        if self.depth == 0 {
            let result = result.and_then(|value| {
                self.conn.execute_batch("COMMIT;")?;
                Ok(value)
            });
            if result.is_err() {
                // Best effort: keep the original failure even if the rollback
                // itself fails on a broken connection.
                let _ = self.conn.execute_batch("ROLLBACK;");
            }
            return result;
        }
        let savepoint = format!("sp_{}", self.depth);
        let result = result.and_then(|value| {
            self.conn
                .execute_batch(&format!("RELEASE SAVEPOINT {savepoint};"))?;
            Ok(value)
        });
        if result.is_err() {
            // Best effort: keep the original failure even if the rollback
            // itself fails on a broken connection.
            let _ = self.conn.execute_batch(&format!(
                "ROLLBACK TO SAVEPOINT {savepoint}; RELEASE SAVEPOINT {savepoint};"
            ));
        }
        result
    }
}

impl From<rusqlite::Error> for DbError {
    fn from(error: rusqlite::Error) -> Self {
        DbError::Query {
            message: error.to_string(),
        }
    }
}

fn open_error(target: &str, error: rusqlite::Error) -> DbError {
    DbError::Open {
        target: target.to_string(),
        message: error.to_string(),
    }
}

fn configure(conn: &Connection, target: &str, wal: bool) -> DbResult<()> {
    // Apply busy_timeout first so concurrent `open()` calls wait instead of
    // failing immediately while setting WAL mode.
    conn.pragma_update(None, "busy_timeout", BUSY_TIMEOUT_MS)
        .map_err(|error| open_error(target, error))?;
    if wal {
        let mode: String = conn
            .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))
            .map_err(|error| open_error(target, error))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(DbError::Open {
                target: target.to_string(),
                message: format!("journal_mode is {mode}, expected wal"),
            });
        }
    }
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|error| open_error(target, error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use tempfile::TempDir;

    fn create_items(db: &SqliteDatabase) {
        db.with_connection(|conn| {
            conn.execute_batch(
                "CREATE TABLE items (id INTEGER PRIMARY KEY, value TEXT NOT NULL);",
            )?;
            Ok(())
        })
        .unwrap();
    }

    fn insert_conn(conn: &Connection, value: &str) -> DbResult<()> {
        conn.execute("INSERT INTO items (value) VALUES (?1)", [value])?;
        Ok(())
    }

    fn values_conn(conn: &Connection) -> DbResult<Vec<String>> {
        let mut statement = conn.prepare("SELECT value FROM items ORDER BY id")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut values = Vec::new();
        for row in rows {
            values.push(row?);
        }
        Ok(values)
    }

    fn count_conn(conn: &Connection) -> DbResult<i64> {
        Ok(conn.query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))?)
    }

    fn values(db: &SqliteDatabase) -> Vec<String> {
        db.with_connection(values_conn).unwrap()
    }

    fn count(db: &SqliteDatabase) -> i64 {
        db.with_connection(count_conn).unwrap()
    }

    fn sidecar_path(path: &Path, suffix: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(format!("{}-{suffix}", path.display()))
    }

    fn query_error(message: &str) -> DbError {
        DbError::Query {
            message: message.to_string(),
        }
    }

    #[test]
    fn database_handle_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<SqliteDatabase>();
    }

    #[test]
    fn file_database_applies_wal_foreign_keys_and_busy_timeout() {
        let dir = TempDir::new().unwrap();
        let db = SqliteDatabase::open(dir.path().join("plangent.db")).unwrap();
        db.with_connection(|conn| {
            let journal_mode: String =
                conn.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
            assert_eq!(journal_mode, "wal");
            let foreign_keys: i64 =
                conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
            assert_eq!(foreign_keys, 1);
            let busy_timeout: i64 =
                conn.pragma_query_value(None, "busy_timeout", |row| row.get(0))?;
            assert_eq!(busy_timeout, 5000);
            Ok(())
        })
        .unwrap();
        db.close();
    }

    #[test]
    fn in_memory_database_applies_foreign_keys_and_busy_timeout() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        db.with_connection(|conn| {
            let journal_mode: String =
                conn.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
            assert_eq!(journal_mode, "memory");
            let foreign_keys: i64 =
                conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
            assert_eq!(foreign_keys, 1);
            let busy_timeout: i64 =
                conn.pragma_query_value(None, "busy_timeout", |row| row.get(0))?;
            assert_eq!(busy_timeout, 5000);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn in_memory_databases_are_isolated() {
        let first = SqliteDatabase::open_in_memory().unwrap();
        let second = SqliteDatabase::open_in_memory().unwrap();
        create_items(&first);
        create_items(&second);
        first
            .in_transaction(|tx| insert_conn(tx.conn(), "only-first"))
            .unwrap();
        assert_eq!(count(&first), 1);
        assert_eq!(count(&second), 0);
    }

    #[test]
    fn foreign_keys_pragma_is_enforced_on_writes() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        db.with_connection(|conn| {
            conn.execute_batch(
                "CREATE TABLE parent (id INTEGER PRIMARY KEY);
                 CREATE TABLE child (pid INTEGER NOT NULL REFERENCES parent(id));",
            )?;
            Ok(())
        })
        .unwrap();
        let error = db
            .with_connection(|conn| {
                conn.execute("INSERT INTO child (pid) VALUES (999)", [])?;
                Ok(())
            })
            .unwrap_err();
        match error {
            DbError::Query { message } => {
                assert!(
                    message.to_lowercase().contains("foreign key"),
                    "message: {message}"
                );
            }
            other => panic!("expected DbError::Query, got {other:?}"),
        }
    }

    #[test]
    fn open_reports_target_and_message_for_missing_directory() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("missing-dir").join("plangent.db");
        let error = SqliteDatabase::open(&path).unwrap_err();
        match error {
            DbError::Open { target, message } => {
                assert_eq!(target, path.display().to_string());
                assert!(!message.is_empty());
            }
            other => panic!("expected DbError::Open, got {other:?}"),
        }
    }

    #[test]
    fn open_reports_error_for_corrupted_database_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("corrupted.db");
        std::fs::write(&path, vec![b'A'; 256]).unwrap();
        let error = SqliteDatabase::open(&path).unwrap_err();
        match error {
            DbError::Open { target, message } => {
                assert_eq!(target, path.display().to_string());
                assert!(!message.is_empty());
            }
            other => panic!("expected DbError::Open, got {other:?}"),
        }
    }

    #[test]
    fn with_connection_runs_synchronous_work_and_returns_value() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        create_items(&db);
        db.with_connection(|conn| insert_conn(conn, "plain"))
            .unwrap();
        let total = db.with_connection(count_conn).unwrap();
        assert_eq!(total, 1);
        assert_eq!(values(&db), vec!["plain".to_string()]);
    }

    #[test]
    fn with_connection_maps_driver_errors_to_query() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        let error = db
            .with_connection(|conn| {
                let _statement = conn.prepare("SELECT * FROM absent_table")?;
                Ok(())
            })
            .unwrap_err();
        match error {
            DbError::Query { message } => {
                assert!(message.contains("absent_table"), "message: {message}");
            }
            other => panic!("expected DbError::Query, got {other:?}"),
        }
    }

    #[test]
    fn empty_query_row_result_maps_to_query_error() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        create_items(&db);
        let error = db
            .with_connection(|conn| {
                let value: String =
                    conn.query_row("SELECT value FROM items", [], |row| row.get(0))?;
                Ok(value)
            })
            .unwrap_err();
        assert!(matches!(error, DbError::Query { .. }));
    }

    #[test]
    fn driver_error_converts_into_query_error() {
        let error = DbError::from(rusqlite::Error::QueryReturnedNoRows);
        assert!(matches!(error, DbError::Query { .. }));
    }

    #[test]
    fn transaction_commit_persists_work_and_returns_value() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        create_items(&db);
        let inserted = db
            .in_transaction(|tx| {
                insert_conn(tx.conn(), "committed")?;
                Ok(1usize)
            })
            .unwrap();
        assert_eq!(inserted, 1);
        assert_eq!(values(&db), vec!["committed".to_string()]);
    }

    #[test]
    fn failed_commit_rolls_back_and_the_next_transaction_is_visible() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("plangent.db");
        let db = SqliteDatabase::open(&path).unwrap();
        create_items(&db);
        db.with_connection(|conn| {
            conn.execute_batch(
                "CREATE TABLE child (
                    item_id INTEGER NOT NULL REFERENCES items(id) DEFERRABLE INITIALLY DEFERRED
                );",
            )?;
            Ok(())
        })
        .unwrap();
        let reader = SqliteDatabase::open(&path).unwrap();

        let error = db
            .in_transaction(|tx| {
                insert_conn(tx.conn(), "discarded")?;
                tx.conn()
                    .execute("INSERT INTO child (item_id) VALUES (999)", [])?;
                Ok(())
            })
            .unwrap_err();
        assert!(matches!(error, DbError::Query { message } if message.contains("FOREIGN KEY")));

        db.in_transaction(|tx| insert_conn(tx.conn(), "committed"))
            .unwrap();
        assert_eq!(values(&reader), ["committed"]);
    }

    #[test]
    fn transaction_rollback_discards_work_and_propagates_error() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        create_items(&db);
        let error = db
            .in_transaction(|tx| -> DbResult<()> {
                insert_conn(tx.conn(), "discarded")?;
                Err(query_error("business failure"))
            })
            .unwrap_err();
        assert!(matches!(&error, DbError::Query { message } if message == "business failure"));
        assert_eq!(count(&db), 0);
        // The connection stays usable after a rollback.
        db.in_transaction(|tx| insert_conn(tx.conn(), "after"))
            .unwrap();
        assert_eq!(values(&db), vec!["after".to_string()]);
    }

    #[test]
    fn nested_transaction_commit_keeps_work_of_both_levels() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        create_items(&db);
        db.in_transaction(|tx| {
            insert_conn(tx.conn(), "outer")?;
            let inner_value = tx.in_transaction(|inner| {
                insert_conn(inner.conn(), "inner")?;
                Ok(2u8)
            })?;
            assert_eq!(inner_value, 2);
            Ok(())
        })
        .unwrap();
        assert_eq!(values(&db), vec!["outer".to_string(), "inner".to_string()]);
    }

    #[test]
    fn nested_rollback_preserves_outer_work_and_outer_stays_usable() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        create_items(&db);
        db.in_transaction(|tx| {
            insert_conn(tx.conn(), "outer-1")?;
            let inner = tx.in_transaction(|inner| -> DbResult<()> {
                insert_conn(inner.conn(), "inner-failed")?;
                Err(query_error("inner failure"))
            });
            assert!(inner.is_err());
            insert_conn(tx.conn(), "outer-2")?;
            // A second nested call reuses the same savepoint depth.
            tx.in_transaction(|inner| insert_conn(inner.conn(), "inner-ok"))?;
            Ok(())
        })
        .unwrap();
        assert_eq!(
            values(&db),
            vec![
                "outer-1".to_string(),
                "outer-2".to_string(),
                "inner-ok".to_string()
            ]
        );
    }

    #[test]
    fn outer_rollback_discards_previously_committed_inner_transaction() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        create_items(&db);
        let error = db
            .in_transaction(|tx| -> DbResult<()> {
                tx.in_transaction(|inner| insert_conn(inner.conn(), "inner-committed"))?;
                insert_conn(tx.conn(), "outer")?;
                Err(query_error("outer failure"))
            })
            .unwrap_err();
        assert!(matches!(error, DbError::Query { .. }));
        assert_eq!(count(&db), 0);
    }

    #[test]
    fn three_level_nesting_rolls_back_only_the_failed_branch() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        create_items(&db);
        db.in_transaction(|tx| {
            insert_conn(tx.conn(), "a")?;
            tx.in_transaction(|mid| {
                insert_conn(mid.conn(), "b")?;
                let deep = mid.in_transaction(|deep| -> DbResult<()> {
                    insert_conn(deep.conn(), "c")?;
                    Err(query_error("deep failure"))
                });
                assert!(deep.is_err());
                insert_conn(mid.conn(), "d")?;
                Ok(())
            })?;
            Ok(())
        })
        .unwrap();
        assert_eq!(
            values(&db),
            vec!["a".to_string(), "b".to_string(), "d".to_string()]
        );
    }

    #[test]
    fn transaction_conn_sees_uncommitted_writes_of_its_savepoint() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        create_items(&db);
        db.in_transaction(|tx| {
            insert_conn(tx.conn(), "pending")?;
            assert_eq!(values_conn(tx.conn())?, vec!["pending".to_string()]);
            Ok(())
        })
        .unwrap();
        assert_eq!(values(&db), vec!["pending".to_string()]);
    }

    #[test]
    fn concurrent_writers_share_one_connection_without_busy_errors() {
        let dir = TempDir::new().unwrap();
        let db = SqliteDatabase::open(dir.path().join("plangent.db")).unwrap();
        create_items(&db);
        let mut handles = Vec::new();
        for thread_index in 0..4 {
            let db = db.clone();
            handles.push(thread::spawn(move || {
                for row in 0..25 {
                    let value = format!("t{thread_index}-r{row}");
                    db.in_transaction(|tx| insert_conn(tx.conn(), &value))
                        .unwrap();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(count(&db), 100);
        db.close();
    }

    #[test]
    fn concurrent_writers_on_separate_handles_avoid_sqlite_busy() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("plangent.db");
        let db = SqliteDatabase::open(&path).unwrap();
        create_items(&db);
        let mut handles = Vec::new();
        for thread_index in 0..4 {
            let path = path.clone();
            handles.push(thread::spawn(move || {
                let writer = SqliteDatabase::open(&path).unwrap();
                for row in 0..30 {
                    let value = format!("w{thread_index}-r{row}");
                    writer
                        .in_transaction(|tx| insert_conn(tx.conn(), &value))
                        .unwrap();
                }
                writer.close();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(count(&db), 120);
        db.close();
    }

    #[test]
    fn operations_after_close_fail_with_closed_error() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        db.close();
        assert!(matches!(
            db.with_connection(|_| Ok(())),
            Err(DbError::Closed)
        ));
        assert!(matches!(
            db.in_transaction(|_| Ok(())),
            Err(DbError::Closed)
        ));
        // Closing twice is a no-op.
        db.close();
    }

    #[test]
    fn close_is_shared_between_clones() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        let clone = db.clone();
        clone.close();
        assert!(matches!(
            db.with_connection(|_| Ok(())),
            Err(DbError::Closed)
        ));
    }

    #[test]
    fn close_releases_file_handle_for_immediate_removal() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("plangent.db");
        let db = SqliteDatabase::open(&path).unwrap();
        db.in_transaction(|tx| {
            tx.conn().execute_batch(
                "CREATE TABLE items (id INTEGER PRIMARY KEY, value TEXT NOT NULL);",
            )?;
            insert_conn(tx.conn(), "row")?;
            Ok(())
        })
        .unwrap();
        assert!(path.exists());
        db.close();
        // A clean close of the last connection checkpoints and removes the
        // WAL sidecars; an open OS handle would also block removal on Windows.
        assert!(!sidecar_path(&path, "wal").exists());
        assert!(!sidecar_path(&path, "shm").exists());
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir_all(dir.path()).unwrap();
    }

    #[test]
    fn poisoned_lock_reports_query_error_and_close_still_works() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            db.in_transaction(|_tx| -> DbResult<()> { panic!("boom inside transaction") })
        }));
        assert!(result.is_err());
        let error = db.with_connection(|_| Ok(())).unwrap_err();
        assert!(matches!(error, DbError::Query { .. }));
        // close() must release the connection even after a poisoned lock.
        db.close();
        assert!(matches!(
            db.with_connection(|_| Ok(())),
            Err(DbError::Closed)
        ));
    }
}
