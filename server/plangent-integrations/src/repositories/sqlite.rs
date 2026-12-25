//! SQLite storage of the integrations domain.
//!
//! All domain SQL and every use of `plangent_platform::db::sqlite` live in
//! this file. The DDL fixture mirrors the Node migration
//! `006-migrateIntegrations.ts` plus the `code_host` column added by
//! `001-schema.ts`, so standalone `cargo test` runs on `:memory:` databases
//! see the production shape. In the running server Node owns migrations;
//! `init_sqlite_schema` is only a test fixture (`CREATE TABLE IF NOT EXISTS`
//! keeps it a no-op on an already migrated database).
//!
//! Atomic operations run through `SqliteDatabase::in_transaction`; nested
//! work would use `SqliteTransaction::in_transaction` on the locked
//! connection. Secret encryption/decryption never happens here.

use plangent_platform::db::sqlite::{SqliteDatabase, SqliteTransaction};
use plangent_platform::db::{DbError, DbResult};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};

use crate::models::{
    AuthConfig, AuthStrategy, ConnectionCheckStatus, CredentialMode, CredentialStatus,
    IntegrationConnection, IntegrationCredential, IntegrationError, IntegrationOrganization,
    IntegrationsResult,
};

use super::{CredentialRecord, IntegrationsRepository, SaveConnectionWrite, SessionRecord};

/// Minimal DDL of the four `integration_*` tables, mirroring the Node
/// migration `006-migrateIntegrations.ts` plus the `code_host` column from
/// `001-schema.ts`. Test fixture only: Node owns production migrations.
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS integration_organizations (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  credential_id TEXT REFERENCES integration_credentials(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL DEFAULT (datetime('now')),
  updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS integration_credentials (
  id TEXT PRIMARY KEY,
  organization_id TEXT REFERENCES integration_organizations(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  username TEXT NOT NULL DEFAULT '',
  secret_blob BLOB CHECK(secret_blob IS NULL OR typeof(secret_blob) = 'blob'),
  status TEXT NOT NULL DEFAULT 'needs_update' CHECK(status IN ('ready','needs_update')),
  revision INTEGER NOT NULL DEFAULT 1 CHECK(revision > 0),
  created_at TEXT NOT NULL DEFAULT (datetime('now')),
  updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS integration_connections (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  base_url TEXT NOT NULL,
  organization_id TEXT REFERENCES integration_organizations(id) ON DELETE SET NULL,
  credential_mode TEXT NOT NULL DEFAULT 'inherit' CHECK(credential_mode IN ('inherit','credential','own')),
  credential_id TEXT REFERENCES integration_credentials(id) ON DELETE SET NULL,
  auth_strategy TEXT NOT NULL DEFAULT 'auto' CHECK(auth_strategy IN ('basic','form','auto','token','browser','api-login')),
  auth_config TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(auth_config)),
  last_check_status TEXT NOT NULL DEFAULT 'unchecked' CHECK(last_check_status IN ('unchecked','ok','error','needs_update')),
  last_check_at TEXT,
  last_check_message TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL DEFAULT (datetime('now')),
  updated_at TEXT NOT NULL DEFAULT (datetime('now')),
  code_host TEXT
);
CREATE TABLE IF NOT EXISTS integration_sessions (
  connection_id TEXT PRIMARY KEY REFERENCES integration_connections(id) ON DELETE CASCADE,
  credential_id TEXT REFERENCES integration_credentials(id) ON DELETE CASCADE,
  credential_revision INTEGER NOT NULL DEFAULT 1 CHECK(credential_revision > 0),
  secret_blob BLOB NOT NULL CHECK(typeof(secret_blob) = 'blob'),
  expires_at TEXT,
  created_at TEXT NOT NULL DEFAULT (datetime('now')),
  updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS integration_credentials_organization ON integration_credentials(organization_id);
CREATE INDEX IF NOT EXISTS integration_connections_organization ON integration_connections(organization_id);
CREATE INDEX IF NOT EXISTS integration_connections_credential ON integration_connections(credential_id);
CREATE INDEX IF NOT EXISTS integration_sessions_credential ON integration_sessions(credential_id);
";

/// Connections whose effective credential is the given one: explicit
/// `credential`/`own` references plus `inherit` connections of organizations
/// that default to it. Mirrors `effectiveCredential` in the Node domain.
const DEPENDENT_CONNECTIONS_SQL: &str = "SELECT id FROM integration_connections \
     WHERE (credential_mode IN ('credential','own') AND credential_id=?1) \
        OR (credential_mode='inherit' AND organization_id IN \
            (SELECT id FROM integration_organizations WHERE credential_id=?1))";

/// Applies the minimal DDL of the four `integration_*` tables for standalone
/// tests. Idempotent; never migrates existing data.
pub fn init_sqlite_schema(db: &SqliteDatabase) -> IntegrationsResult<()> {
    db.with_connection(|conn| {
        conn.execute_batch(SCHEMA)?;
        Ok(())
    })?;
    Ok(())
}

/// SQLite implementation of the integrations storage contract.
#[derive(Debug, Clone)]
pub struct SqliteIntegrationsRepository {
    db: SqliteDatabase,
}

impl SqliteIntegrationsRepository {
    /// Wraps an open database (already migrated, or initialized with
    /// [`init_sqlite_schema`] in tests).
    pub fn new(db: SqliteDatabase) -> Self {
        Self { db }
    }
}

impl IntegrationsRepository for SqliteIntegrationsRepository {
    fn list_organizations(&self) -> IntegrationsResult<Vec<IntegrationOrganization>> {
        Ok(self.db.with_connection(|conn| {
            let mut statement =
                conn.prepare("SELECT * FROM integration_organizations ORDER BY name")?;
            let rows = statement.query_map([], organization_row)?;
            collect_rows(rows)
        })?)
    }

    fn get_organization(&self, id: &str) -> IntegrationsResult<Option<IntegrationOrganization>> {
        Ok(self
            .db
            .with_connection(|conn| organization_conn(conn, id))?)
    }

    fn save_organization(
        &self,
        id: &str,
        name: &str,
        credential_id: Option<&str>,
        invalidate_inherited: bool,
    ) -> IntegrationsResult<IntegrationOrganization> {
        Ok(self.db.in_transaction(|tx| {
            let conn = tx.conn();
            upsert_organization_conn(conn, id, name, credential_id)?;
            if invalidate_inherited {
                let mut statement = conn.prepare(
                    "SELECT id FROM integration_connections \
                     WHERE organization_id=?1 AND credential_mode='inherit'",
                )?;
                let rows = statement.query_map(params![id], |row| row.get::<_, String>(0))?;
                for connection_id in collect_rows(rows)? {
                    invalidate_connection_conn(conn, &connection_id)?;
                }
            }
            organization_conn(conn, id)?.ok_or_else(|| DbError::Query {
                message: format!("organization {id} disappeared after save"),
            })
        })?)
    }

    fn delete_organization(&self, id: &str) -> IntegrationsResult<()> {
        Ok(self.db.in_transaction(|tx| {
            let conn = tx.conn();
            // Invalidate every connection of the organization, then every
            // credential it owns (including dependents outside the org),
            // before the delete cascades through the foreign keys.
            let mut statement =
                conn.prepare("SELECT id FROM integration_connections WHERE organization_id=?1")?;
            let rows = statement.query_map(params![id], |row| row.get::<_, String>(0))?;
            for connection_id in collect_rows(rows)? {
                invalidate_connection_conn(conn, &connection_id)?;
            }
            let mut statement =
                conn.prepare("SELECT id FROM integration_credentials WHERE organization_id=?1")?;
            let rows = statement.query_map(params![id], |row| row.get::<_, String>(0))?;
            for credential_id in collect_rows(rows)? {
                invalidate_credential_conn(conn, &credential_id)?;
            }
            conn.execute(
                "DELETE FROM integration_organizations WHERE id=?1",
                params![id],
            )?;
            Ok(())
        })?)
    }

    fn list_public_credentials(&self) -> IntegrationsResult<Vec<IntegrationCredential>> {
        Ok(self.db.with_connection(|conn| {
            let mut statement = conn.prepare(
                "SELECT * FROM integration_credentials \
                 WHERE id NOT IN (SELECT credential_id FROM integration_connections \
                                  WHERE credential_mode='own' AND credential_id IS NOT NULL) \
                 ORDER BY name",
            )?;
            let rows = statement.query_map([], credential_row)?;
            collect_rows(rows)
        })?)
    }

    fn get_credential_record(&self, id: &str) -> IntegrationsResult<Option<CredentialRecord>> {
        Ok(self.db.with_connection(|conn| {
            Ok(conn
                .query_row(
                    "SELECT * FROM integration_credentials WHERE id=?1",
                    params![id],
                    credential_record_row,
                )
                .optional()?)
        })?)
    }

    fn save_credential(
        &self,
        id: &str,
        organization_id: Option<&str>,
        name: &str,
        username: &str,
        username_changed: bool,
    ) -> IntegrationsResult<IntegrationCredential> {
        Ok(self.db.in_transaction(|tx| {
            let conn = tx.conn();
            upsert_credential_conn(conn, id, organization_id, name, username)?;
            if username_changed {
                bump_credential_revision_conn(conn, id)?;
                invalidate_credential_conn(conn, id)?;
            }
            credential_public_conn(conn, id)?.ok_or_else(|| DbError::Query {
                message: format!("credential {id} disappeared after save"),
            })
        })?)
    }

    fn set_credential_secret(
        &self,
        id: &str,
        secret_blob: &[u8],
    ) -> IntegrationsResult<IntegrationCredential> {
        let updated = self.db.in_transaction(|tx| {
            let conn = tx.conn();
            conn.execute(
                "UPDATE integration_credentials \
                 SET secret_blob=?1, status='ready', revision=revision+1, updated_at=datetime('now') \
                 WHERE id=?2",
                params![secret_blob, id],
            )?;
            invalidate_credential_conn(conn, id)?;
            credential_public_conn(conn, id)
        })?;
        updated.ok_or_else(|| IntegrationError::NotFound {
            message: format!("Credential {id} not found"),
        })
    }

    fn mark_credential_needs_update_if_revision_matches(
        &self,
        id: &str,
        revision: i64,
    ) -> IntegrationsResult<bool> {
        Ok(self
            .db
            .in_transaction(|tx| reject_credential_conn(tx.conn(), id, revision))?)
    }

    fn reject_credential_if_current(
        &self,
        connection: &IntegrationConnection,
        credential_id: &str,
        revision: i64,
    ) -> IntegrationsResult<bool> {
        self.write_if_current(connection, credential_id, revision, |conn, _| {
            reject_credential_conn(conn, credential_id, revision)
        })
    }

    fn delete_credential(&self, id: &str) -> IntegrationsResult<()> {
        Ok(self.db.in_transaction(|tx| {
            let conn = tx.conn();
            invalidate_credential_conn(conn, id)?;
            conn.execute(
                "DELETE FROM integration_credentials WHERE id=?1",
                params![id],
            )?;
            Ok(())
        })?)
    }

    fn list_connections(&self) -> IntegrationsResult<Vec<IntegrationConnection>> {
        Ok(self.db.with_connection(|conn| {
            let mut statement =
                conn.prepare("SELECT * FROM integration_connections ORDER BY name")?;
            let rows = statement.query_map([], connection_row)?;
            collect_rows(rows)
        })?)
    }

    fn get_connection(&self, id: &str) -> IntegrationsResult<Option<IntegrationConnection>> {
        Ok(self.db.with_connection(|conn| connection_conn(conn, id))?)
    }

    fn save_connection(
        &self,
        write: SaveConnectionWrite,
    ) -> IntegrationsResult<IntegrationConnection> {
        Ok(self.db.in_transaction(|tx| {
            let conn = tx.conn();
            if let Some(own) = &write.own_credential {
                // Own accounts are created without an organization; updates
                // keep the stored one (the upsert never changes it).
                upsert_credential_conn(conn, &own.id, None, &own.name, &own.username)?;
                if own.username_changed {
                    bump_credential_revision_conn(conn, &own.id)?;
                    invalidate_credential_conn(conn, &own.id)?;
                }
            }
            let auth_config = serde_json::to_string(&write.auth_config)
                .map_err(|error| DbError::Query {
                    message: error.to_string(),
                })?;
            conn.execute(
                "INSERT INTO integration_connections \
                 (id,name,base_url,organization_id,credential_mode,credential_id,auth_strategy,auth_config,code_host) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9) \
                 ON CONFLICT(id) DO UPDATE SET \
                 name=excluded.name, base_url=excluded.base_url, \
                 organization_id=excluded.organization_id, credential_mode=excluded.credential_mode, \
                 credential_id=excluded.credential_id, auth_strategy=excluded.auth_strategy, \
                 auth_config=excluded.auth_config, code_host=excluded.code_host, \
                 updated_at=datetime('now')",
                params![
                    write.id,
                    write.name,
                    write.base_url,
                    write.organization_id,
                    credential_mode_text(write.credential_mode),
                    write.credential_id,
                    auth_strategy_text(write.auth_strategy),
                    auth_config,
                    write.code_host,
                ],
            )?;
            invalidate_connection_conn(conn, &write.id)?;
            if let Some(old_own_id) = &write.remove_own_credential_id {
                conn.execute(
                    "DELETE FROM integration_credentials WHERE id=?1",
                    params![old_own_id],
                )?;
            }
            connection_conn(conn, &write.id)?.ok_or_else(|| DbError::Query {
                message: format!("connection {} disappeared after save", write.id),
            })
        })?)
    }

    fn delete_connection(
        &self,
        id: &str,
        own_credential_id: Option<&str>,
    ) -> IntegrationsResult<()> {
        Ok(self
            .db
            .in_transaction(|tx| delete_connection_conn(tx.conn(), id, own_credential_id))?)
    }

    fn connection_exists_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        connection_id: &str,
    ) -> IntegrationsResult<bool> {
        let found: i64 = tx
            .conn()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM integration_connections WHERE id=?1)",
                params![connection_id],
                |row| row.get(0),
            )
            .map_err(DbError::from)?;
        Ok(found != 0)
    }

    fn get_connection_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
    ) -> IntegrationsResult<Option<IntegrationConnection>> {
        connection_conn(tx.conn(), id).map_err(IntegrationError::from)
    }

    fn delete_connection_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        id: &str,
        own_credential_id: Option<&str>,
    ) -> IntegrationsResult<()> {
        delete_connection_conn(tx.conn(), id, own_credential_id)?;
        Ok(())
    }

    fn record_connection_check(
        &self,
        id: &str,
        status: ConnectionCheckStatus,
        message: &str,
    ) -> IntegrationsResult<()> {
        Ok(self
            .db
            .with_connection(|conn| record_check_conn(conn, id, status, message))?)
    }

    fn record_connection_check_if_current(
        &self,
        connection: &IntegrationConnection,
        credential_id: &str,
        revision: i64,
        status: ConnectionCheckStatus,
        message: &str,
    ) -> IntegrationsResult<bool> {
        self.write_if_current(connection, credential_id, revision, |conn, _| {
            record_check_conn(conn, &connection.id, status, message)?;
            Ok(true)
        })
    }

    fn load_session(&self, connection_id: &str) -> IntegrationsResult<Option<SessionRecord>> {
        Ok(self
            .db
            .with_connection(|conn| session_conn(conn, connection_id))?)
    }

    fn auth_is_current(
        &self,
        connection: &IntegrationConnection,
        credential_id: &str,
        revision: i64,
    ) -> IntegrationsResult<bool> {
        Ok(self.db.in_transaction(|tx| {
            Ok(
                current_credential_conn(tx.conn(), connection, credential_id, revision)?
                    .is_some_and(|credential| {
                        credential.has_secret && credential.status == CredentialStatus::Ready
                    }),
            )
        })?)
    }

    fn save_session_if_current(
        &self,
        connection: &IntegrationConnection,
        credential_id: &str,
        revision: i64,
        secret_blob: &[u8],
    ) -> IntegrationsResult<bool> {
        self.write_if_current(connection, credential_id, revision, |conn, credential| {
            if !credential.has_secret || credential.status != CredentialStatus::Ready {
                return Ok(false);
            }
            save_session_conn(conn, &connection.id, credential_id, revision, secret_blob)?;
            Ok(true)
        })
    }

    #[cfg(test)]
    fn save_session(
        &self,
        connection_id: &str,
        credential_id: &str,
        credential_revision: i64,
        secret_blob: &[u8],
    ) -> IntegrationsResult<()> {
        Ok(self.db.with_connection(|conn| {
            save_session_conn(
                conn,
                connection_id,
                credential_id,
                credential_revision,
                secret_blob,
            )
        })?)
    }

    #[cfg(test)]
    fn delete_session(&self, connection_id: &str) -> IntegrationsResult<()> {
        Ok(self.db.with_connection(|conn| {
            conn.execute(
                "DELETE FROM integration_sessions WHERE connection_id=?1",
                params![connection_id],
            )?;
            Ok(())
        })?)
    }

    fn clear_session_if_matches(&self, session: &SessionRecord) -> IntegrationsResult<bool> {
        Ok(self.db.with_connection(|conn| {
            let changed = conn.execute(
                "DELETE FROM integration_sessions \
                 WHERE connection_id=?1 AND credential_id=?2 AND credential_revision=?3 AND secret_blob=?4",
                params![session.connection_id, session.credential_id, session.credential_revision, session.secret_blob],
            )?;
            Ok(changed != 0)
        })?)
    }
}

impl SqliteIntegrationsRepository {
    fn write_if_current(
        &self,
        expected: &IntegrationConnection,
        credential_id: &str,
        revision: i64,
        write: impl FnOnce(&Connection, IntegrationCredential) -> DbResult<bool>,
    ) -> IntegrationsResult<bool> {
        Ok(self.db.with_connection(|conn| {
            // Reserve the write before reading the settings, including with another SQLite handle open.
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let Some(credential) = current_credential_conn(&tx, expected, credential_id, revision)?
            else {
                return Ok(false);
            };
            let changed = write(&tx, credential)?;
            tx.commit()?;
            Ok(changed)
        })?)
    }
}

fn current_credential_conn(
    conn: &Connection,
    expected: &IntegrationConnection,
    credential_id: &str,
    revision: i64,
) -> DbResult<Option<IntegrationCredential>> {
    let Some(current) = connection_conn(conn, &expected.id)? else {
        return Ok(None);
    };
    if current.base_url != expected.base_url
        || current.auth_strategy != expected.auth_strategy
        || current.auth_config != expected.auth_config
        || current.credential_mode != expected.credential_mode
        || current.organization_id != expected.organization_id
    {
        return Ok(None);
    }
    let effective_id = match current.credential_mode {
        CredentialMode::Inherit => match current.organization_id {
            Some(id) => organization_conn(conn, &id)?.and_then(|org| org.credential_id),
            None => None,
        },
        CredentialMode::Credential | CredentialMode::Own => current.credential_id,
    };
    if effective_id.as_deref() != Some(credential_id) {
        return Ok(None);
    }
    Ok(credential_public_conn(conn, credential_id)?
        .filter(|credential| credential.revision == revision))
}

fn reject_credential_conn(conn: &Connection, id: &str, revision: i64) -> DbResult<bool> {
    let changed = conn.execute(
        "UPDATE integration_credentials SET status='needs_update' \
         WHERE id=?1 AND revision=?2",
        params![id, revision],
    )?;
    if changed == 0 {
        return Ok(false);
    }
    invalidate_credential_conn(conn, id)?;
    for connection_id in dependent_connection_ids(conn, id)? {
        conn.execute(
            "UPDATE integration_connections SET last_check_status='needs_update' \
             WHERE id=?1",
            params![connection_id],
        )?;
    }
    Ok(true)
}

fn record_check_conn(
    conn: &Connection,
    id: &str,
    status: ConnectionCheckStatus,
    message: &str,
) -> DbResult<()> {
    conn.execute(
        "UPDATE integration_connections \
         SET last_check_status=?1, last_check_at=datetime('now'), last_check_message=?2 \
         WHERE id=?3",
        params![check_status_text(status), message, id],
    )?;
    Ok(())
}

fn save_session_conn(
    conn: &Connection,
    connection_id: &str,
    credential_id: &str,
    credential_revision: i64,
    secret_blob: &[u8],
) -> DbResult<()> {
    conn.execute(
        "INSERT INTO integration_sessions \
         (connection_id,credential_id,credential_revision,secret_blob) \
         VALUES (?1,?2,?3,?4) \
         ON CONFLICT(connection_id) DO UPDATE SET \
         credential_id=excluded.credential_id, \
         credential_revision=excluded.credential_revision, \
         secret_blob=excluded.secret_blob, expires_at=NULL, updated_at=datetime('now')",
        params![
            connection_id,
            credential_id,
            credential_revision,
            secret_blob
        ],
    )?;
    Ok(())
}

fn collect_rows<T>(rows: impl Iterator<Item = rusqlite::Result<T>>) -> DbResult<Vec<T>> {
    let mut items = Vec::new();
    for row in rows {
        items.push(row?);
    }
    Ok(items)
}

fn organization_row(row: &Row<'_>) -> rusqlite::Result<IntegrationOrganization> {
    Ok(IntegrationOrganization {
        id: row.get("id")?,
        name: row.get("name")?,
        credential_id: row.get("credential_id")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn credential_row(row: &Row<'_>) -> rusqlite::Result<IntegrationCredential> {
    let secret_blob: Option<Vec<u8>> = row.get("secret_blob")?;
    let status: String = row.get("status")?;
    Ok(IntegrationCredential {
        id: row.get("id")?,
        organization_id: row.get("organization_id")?,
        name: row.get("name")?,
        username: row.get("username")?,
        has_secret: secret_blob.is_some(),
        status: parse_credential_status(&status)?,
        revision: row.get("revision")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn credential_record_row(row: &Row<'_>) -> rusqlite::Result<CredentialRecord> {
    let secret_blob: Option<Vec<u8>> = row.get("secret_blob")?;
    Ok(CredentialRecord {
        credential: credential_row(row)?,
        secret_blob,
    })
}

fn connection_row(row: &Row<'_>) -> rusqlite::Result<IntegrationConnection> {
    let config_text: String = row.get("auth_config")?;
    let auth_config: AuthConfig = serde_json::from_str(&config_text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let credential_mode: String = row.get("credential_mode")?;
    let auth_strategy: String = row.get("auth_strategy")?;
    let last_check_status: String = row.get("last_check_status")?;
    Ok(IntegrationConnection {
        id: row.get("id")?,
        name: row.get("name")?,
        base_url: row.get("base_url")?,
        organization_id: row.get("organization_id")?,
        code_host: row.get("code_host")?,
        credential_mode: parse_credential_mode(&credential_mode)?,
        credential_id: row.get("credential_id")?,
        auth_strategy: parse_auth_strategy(&auth_strategy)?,
        auth_config,
        last_check_status: parse_check_status(&last_check_status)?,
        last_check_at: row.get("last_check_at")?,
        last_check_message: row.get("last_check_message")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn session_row(row: &Row<'_>) -> rusqlite::Result<SessionRecord> {
    Ok(SessionRecord {
        connection_id: row.get("connection_id")?,
        credential_id: row.get("credential_id")?,
        credential_revision: row.get("credential_revision")?,
        secret_blob: row.get("secret_blob")?,
        expires_at: row.get("expires_at")?,
    })
}

fn organization_conn(conn: &Connection, id: &str) -> DbResult<Option<IntegrationOrganization>> {
    Ok(conn
        .query_row(
            "SELECT * FROM integration_organizations WHERE id=?1",
            params![id],
            organization_row,
        )
        .optional()?)
}

fn credential_public_conn(conn: &Connection, id: &str) -> DbResult<Option<IntegrationCredential>> {
    Ok(conn
        .query_row(
            "SELECT * FROM integration_credentials WHERE id=?1",
            params![id],
            credential_row,
        )
        .optional()?)
}

fn connection_conn(conn: &Connection, id: &str) -> DbResult<Option<IntegrationConnection>> {
    Ok(conn
        .query_row(
            "SELECT * FROM integration_connections WHERE id=?1",
            params![id],
            connection_row,
        )
        .optional()?)
}

fn delete_connection_conn(
    conn: &Connection,
    id: &str,
    own_credential_id: Option<&str>,
) -> DbResult<()> {
    // Sessions of the connection cascade through the foreign key.
    conn.execute(
        "DELETE FROM integration_connections WHERE id=?1",
        params![id],
    )?;
    if let Some(own_credential_id) = own_credential_id {
        conn.execute(
            "DELETE FROM integration_credentials WHERE id=?1",
            params![own_credential_id],
        )?;
    }
    Ok(())
}

fn session_conn(conn: &Connection, connection_id: &str) -> DbResult<Option<SessionRecord>> {
    Ok(conn
        .query_row(
            "SELECT * FROM integration_sessions WHERE connection_id=?1",
            params![connection_id],
            session_row,
        )
        .optional()?)
}

/// Clears the cached session and the last-check fields of one connection.
fn invalidate_connection_conn(conn: &Connection, connection_id: &str) -> DbResult<()> {
    conn.execute(
        "DELETE FROM integration_sessions WHERE connection_id=?1",
        params![connection_id],
    )?;
    conn.execute(
        "UPDATE integration_connections \
         SET last_check_status='unchecked', last_check_at=NULL, last_check_message='' \
         WHERE id=?1",
        params![connection_id],
    )?;
    Ok(())
}

fn dependent_connection_ids(conn: &Connection, credential_id: &str) -> DbResult<Vec<String>> {
    let mut statement = conn.prepare(DEPENDENT_CONNECTIONS_SQL)?;
    let rows = statement.query_map(params![credential_id], |row| row.get::<_, String>(0))?;
    collect_rows(rows)
}

/// Deletes every session of the credential and invalidates all connections
/// that effectively use it (`inherit`, `credential` and `own` modes).
fn invalidate_credential_conn(conn: &Connection, credential_id: &str) -> DbResult<()> {
    conn.execute(
        "DELETE FROM integration_sessions WHERE credential_id=?1",
        params![credential_id],
    )?;
    for connection_id in dependent_connection_ids(conn, credential_id)? {
        invalidate_connection_conn(conn, &connection_id)?;
    }
    Ok(())
}

fn upsert_organization_conn(
    conn: &Connection,
    id: &str,
    name: &str,
    credential_id: Option<&str>,
) -> DbResult<()> {
    conn.execute(
        "INSERT INTO integration_organizations (id,name,credential_id) VALUES (?1,?2,?3) \
         ON CONFLICT(id) DO UPDATE SET \
         name=excluded.name, credential_id=excluded.credential_id, updated_at=datetime('now')",
        params![id, name, credential_id],
    )?;
    Ok(())
}

fn upsert_credential_conn(
    conn: &Connection,
    id: &str,
    organization_id: Option<&str>,
    name: &str,
    username: &str,
) -> DbResult<()> {
    conn.execute(
        "INSERT INTO integration_credentials (id,organization_id,name,username) \
         VALUES (?1,?2,?3,?4) \
         ON CONFLICT(id) DO UPDATE SET \
         name=excluded.name, username=excluded.username, updated_at=datetime('now')",
        params![id, organization_id, name, username],
    )?;
    Ok(())
}

fn bump_credential_revision_conn(conn: &Connection, id: &str) -> DbResult<()> {
    conn.execute(
        "UPDATE integration_credentials SET revision=revision+1, status='needs_update' \
         WHERE id=?1",
        params![id],
    )?;
    Ok(())
}

fn unknown_value<T>(kind: &str, value: &str) -> rusqlite::Result<T> {
    Err(rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        format!("unknown {kind}: {value}").into(),
    ))
}

fn parse_credential_mode(text: &str) -> rusqlite::Result<CredentialMode> {
    match text {
        "inherit" => Ok(CredentialMode::Inherit),
        "credential" => Ok(CredentialMode::Credential),
        "own" => Ok(CredentialMode::Own),
        other => unknown_value("credential mode", other),
    }
}

fn parse_auth_strategy(text: &str) -> rusqlite::Result<AuthStrategy> {
    match text {
        "basic" => Ok(AuthStrategy::Basic),
        "form" => Ok(AuthStrategy::Form),
        "auto" => Ok(AuthStrategy::Auto),
        "token" => Ok(AuthStrategy::Token),
        "browser" => Ok(AuthStrategy::Browser),
        "api-login" => Ok(AuthStrategy::ApiLogin),
        other => unknown_value("auth strategy", other),
    }
}

fn parse_credential_status(text: &str) -> rusqlite::Result<CredentialStatus> {
    match text {
        "ready" => Ok(CredentialStatus::Ready),
        "needs_update" => Ok(CredentialStatus::NeedsUpdate),
        other => unknown_value("credential status", other),
    }
}

fn parse_check_status(text: &str) -> rusqlite::Result<ConnectionCheckStatus> {
    match text {
        "unchecked" => Ok(ConnectionCheckStatus::Unchecked),
        "ok" => Ok(ConnectionCheckStatus::Ok),
        "error" => Ok(ConnectionCheckStatus::Error),
        "needs_update" => Ok(ConnectionCheckStatus::NeedsUpdate),
        other => unknown_value("connection check status", other),
    }
}

fn credential_mode_text(mode: CredentialMode) -> &'static str {
    match mode {
        CredentialMode::Inherit => "inherit",
        CredentialMode::Credential => "credential",
        CredentialMode::Own => "own",
    }
}

fn auth_strategy_text(strategy: AuthStrategy) -> &'static str {
    match strategy {
        AuthStrategy::Basic => "basic",
        AuthStrategy::Form => "form",
        AuthStrategy::Auto => "auto",
        AuthStrategy::Token => "token",
        AuthStrategy::Browser => "browser",
        AuthStrategy::ApiLogin => "api-login",
    }
}

fn check_status_text(status: ConnectionCheckStatus) -> &'static str {
    match status {
        ConnectionCheckStatus::Unchecked => "unchecked",
        ConnectionCheckStatus::Ok => "ok",
        ConnectionCheckStatus::Error => "error",
        ConnectionCheckStatus::NeedsUpdate => "needs_update",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repositories::OwnCredentialWrite;

    fn setup() -> (SqliteDatabase, SqliteIntegrationsRepository) {
        let db = SqliteDatabase::open_in_memory().unwrap();
        init_sqlite_schema(&db).unwrap();
        let repo = SqliteIntegrationsRepository::new(db.clone());
        (db, repo)
    }

    fn auth_config() -> AuthConfig {
        AuthConfig {
            check_path: "/user".into(),
            user_path: None,
            expect_json: None,
            timeout_ms: None,
            login_path: None,
            username_field: None,
            password_field: None,
            fields: None,
            headers: None,
            strategies: None,
            invalid_password: None,
            invalid_session: None,
            token_header: None,
            token_prefix: None,
            check_details: None,
        }
    }

    fn connection_write(id: &str, name: &str) -> SaveConnectionWrite {
        SaveConnectionWrite {
            id: id.into(),
            name: name.into(),
            base_url: "http://service".into(),
            organization_id: None,
            code_host: None,
            credential_mode: CredentialMode::Inherit,
            credential_id: None,
            auth_strategy: AuthStrategy::Basic,
            auth_config: auth_config(),
            own_credential: None,
            remove_own_credential_id: None,
        }
    }

    fn own_connection_write(
        id: &str,
        name: &str,
        own_id: &str,
        username: &str,
    ) -> SaveConnectionWrite {
        let mut write = connection_write(id, name);
        write.credential_mode = CredentialMode::Own;
        write.credential_id = Some(own_id.into());
        write.own_credential = Some(OwnCredentialWrite {
            id: own_id.into(),
            name: format!("{name} account"),
            username: username.into(),
            username_changed: false,
        });
        write
    }

    /// Two organizations; `org` defaults to `shared`. Connections cover every
    /// dependency mode plus unrelated connections of another organization.
    fn seed_matrix(repo: &SqliteIntegrationsRepository) {
        repo.save_organization("org", "Org", None, false).unwrap();
        repo.save_credential("shared", Some("org"), "Shared", "alice", false)
            .unwrap();
        repo.save_organization("org", "Org", Some("shared"), false)
            .unwrap();
        repo.save_credential("own-cred", None, "Own account", "bob", false)
            .unwrap();
        repo.save_organization("org2", "Org2", None, false).unwrap();
        repo.save_credential("other-cred", Some("org2"), "Other", "carol", false)
            .unwrap();
        repo.save_organization("org2", "Org2", Some("other-cred"), false)
            .unwrap();

        let mut inherit = connection_write("conn-inherit", "Inherit");
        inherit.organization_id = Some("org".into());
        repo.save_connection(inherit).unwrap();

        let mut explicit = connection_write("conn-credential", "Explicit");
        explicit.organization_id = Some("org".into());
        explicit.credential_mode = CredentialMode::Credential;
        explicit.credential_id = Some("shared".into());
        repo.save_connection(explicit).unwrap();

        repo.save_connection(own_connection_write("conn-own", "Own", "own-cred", "bob"))
            .unwrap();

        let mut other = connection_write("conn-other", "Other");
        other.organization_id = Some("org2".into());
        repo.save_connection(other).unwrap();
    }

    fn mark_checked(repo: &SqliteIntegrationsRepository, connection_id: &str) {
        repo.record_connection_check(connection_id, ConnectionCheckStatus::Ok, "works")
            .unwrap();
    }

    fn seed_session(
        repo: &SqliteIntegrationsRepository,
        connection_id: &str,
        credential_id: &str,
        revision: i64,
    ) {
        repo.save_session(connection_id, credential_id, revision, b"encrypted-session")
            .unwrap();
    }

    fn check_and_session_all(repo: &SqliteIntegrationsRepository, revision: i64) {
        for (connection_id, credential_id) in [
            ("conn-inherit", "shared"),
            ("conn-credential", "shared"),
            ("conn-own", "own-cred"),
            ("conn-other", "other-cred"),
        ] {
            mark_checked(repo, connection_id);
            seed_session(repo, connection_id, credential_id, revision);
        }
    }

    fn last_check(db: &SqliteDatabase, connection_id: &str) -> (String, Option<String>, String) {
        db.with_connection(|conn| {
            Ok(conn.query_row(
                "SELECT last_check_status, last_check_at, last_check_message \
                 FROM integration_connections WHERE id=?1",
                params![connection_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?)
        })
        .unwrap()
    }

    fn unchecked() -> (String, Option<String>, String) {
        ("unchecked".into(), None, String::new())
    }

    fn assert_reset(db: &SqliteDatabase, repo: &SqliteIntegrationsRepository, connection_id: &str) {
        assert_eq!(
            last_check(db, connection_id),
            unchecked(),
            "{connection_id}"
        );
        assert!(
            repo.load_session(connection_id).unwrap().is_none(),
            "{connection_id} session must be cleared"
        );
    }

    fn assert_needs_update_reset(
        db: &SqliteDatabase,
        repo: &SqliteIntegrationsRepository,
        connection_id: &str,
    ) {
        assert_eq!(
            last_check(db, connection_id),
            ("needs_update".into(), None, String::new()),
            "{connection_id}"
        );
        assert!(
            repo.load_session(connection_id).unwrap().is_none(),
            "{connection_id} session must be cleared"
        );
    }

    fn assert_untouched(
        db: &SqliteDatabase,
        repo: &SqliteIntegrationsRepository,
        connection_id: &str,
    ) {
        let (status, at, message) = last_check(db, connection_id);
        assert_eq!(status, "ok", "{connection_id}");
        assert!(at.is_some(), "{connection_id}");
        assert_eq!(message, "works", "{connection_id}");
        assert!(
            repo.load_session(connection_id).unwrap().is_some(),
            "{connection_id} session must survive"
        );
    }

    fn assert_fk_ok(db: &SqliteDatabase) {
        let violations = db
            .with_connection(|conn| {
                let mut statement = conn.prepare("PRAGMA foreign_key_check")?;
                let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
                let mut tables = Vec::new();
                for row in rows {
                    tables.push(row?);
                }
                Ok(tables)
            })
            .unwrap();
        assert!(
            violations.is_empty(),
            "foreign key violations: {violations:?}"
        );
    }

    fn string_column(db: &SqliteDatabase, sql: &str) -> Vec<String> {
        db.with_connection(|conn| {
            let mut statement = conn.prepare(sql)?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
            let mut values = Vec::new();
            for row in rows {
                values.push(row?);
            }
            Ok(values)
        })
        .unwrap()
    }

    #[test]
    fn schema_fixture_creates_tables_indexes_and_code_host_and_is_idempotent() {
        let (db, _repo) = setup();
        init_sqlite_schema(&db).unwrap();
        let tables = string_column(
            &db,
            "SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'integration_%' ORDER BY name",
        );
        assert_eq!(
            tables,
            [
                "integration_connections",
                "integration_credentials",
                "integration_organizations",
                "integration_sessions",
            ]
        );
        let indexes = string_column(
            &db,
            "SELECT name FROM sqlite_master WHERE type='index' AND name LIKE 'integration_%' ORDER BY name",
        );
        assert_eq!(
            indexes,
            [
                "integration_connections_credential",
                "integration_connections_organization",
                "integration_credentials_organization",
                "integration_sessions_credential",
            ]
        );
        let columns = db
            .with_connection(|conn| {
                let mut statement = conn.prepare("PRAGMA table_info(integration_connections)")?;
                let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
                let mut names = Vec::new();
                for row in rows {
                    names.push(row?);
                }
                Ok(names)
            })
            .unwrap();
        assert!(columns.contains(&"code_host".to_string()), "{columns:?}");
        assert_fk_ok(&db);
    }

    #[test]
    fn organization_crud_round_trip() {
        let (db, repo) = setup();
        assert!(repo.list_organizations().unwrap().is_empty());
        assert!(repo.get_organization("missing").unwrap().is_none());

        let created = repo
            .save_organization("org-b", "Beta", None, false)
            .unwrap();
        assert_eq!(created.id, "org-b");
        assert_eq!(created.name, "Beta");
        assert!(created.credential_id.is_none());
        assert!(!created.created_at.is_empty());
        assert!(!created.updated_at.is_empty());

        repo.save_credential("cred", Some("org-b"), "Account", "alice", false)
            .unwrap();
        let updated = repo
            .save_organization("org-b", "Beta renamed", Some("cred"), false)
            .unwrap();
        assert_eq!(updated.name, "Beta renamed");
        assert_eq!(updated.credential_id.as_deref(), Some("cred"));
        assert_eq!(updated.created_at, created.created_at);

        repo.save_organization("org-a", "Alpha", None, false)
            .unwrap();
        let names: Vec<String> = repo
            .list_organizations()
            .unwrap()
            .iter()
            .map(|organization| organization.name.clone())
            .collect();
        assert_eq!(names, ["Alpha", "Beta renamed"]);
        assert_eq!(repo.get_organization("org-b").unwrap().unwrap(), updated);
        assert_fk_ok(&db);
    }

    #[test]
    fn save_organization_invalidate_inherited_resets_only_inherit_connections() {
        let (db, repo) = setup();
        seed_matrix(&repo);
        check_and_session_all(&repo, 1);

        repo.save_credential("shared2", Some("org"), "Shared 2", "alice2", false)
            .unwrap();
        repo.save_organization("org", "Org", Some("shared2"), true)
            .unwrap();
        assert_reset(&db, &repo, "conn-inherit");
        assert_untouched(&db, &repo, "conn-credential");
        assert_untouched(&db, &repo, "conn-own");
        assert_untouched(&db, &repo, "conn-other");

        // Without the flag the same switch keeps sessions and check results.
        mark_checked(&repo, "conn-inherit");
        seed_session(&repo, "conn-inherit", "shared2", 1);
        repo.save_organization("org", "Org", Some("shared"), false)
            .unwrap();
        assert_untouched(&db, &repo, "conn-inherit");
        assert_fk_ok(&db);
    }

    #[test]
    fn delete_organization_invalidates_dependents_and_keeps_connections() {
        let (db, repo) = setup();
        seed_matrix(&repo);
        check_and_session_all(&repo, 1);

        repo.delete_organization("org").unwrap();
        assert!(repo.get_organization("org").unwrap().is_none());
        assert!(repo.get_credential_record("shared").unwrap().is_none());

        let inherit = repo.get_connection("conn-inherit").unwrap().unwrap();
        assert!(inherit.organization_id.is_none());
        assert_reset(&db, &repo, "conn-inherit");

        let explicit = repo.get_connection("conn-credential").unwrap().unwrap();
        assert!(explicit.organization_id.is_none());
        assert!(explicit.credential_id.is_none());
        assert_reset(&db, &repo, "conn-credential");

        // Unrelated organizations, credentials and connections survive.
        assert_untouched(&db, &repo, "conn-own");
        assert_untouched(&db, &repo, "conn-other");
        assert!(repo.get_credential_record("own-cred").unwrap().is_some());
        assert!(repo.get_credential_record("other-cred").unwrap().is_some());
        assert!(repo.get_organization("org2").unwrap().is_some());
        assert_fk_ok(&db);
    }

    #[test]
    fn delete_missing_organization_is_noop() {
        let (db, repo) = setup();
        repo.delete_organization("missing").unwrap();
        assert_fk_ok(&db);
    }

    #[test]
    fn save_organization_with_unknown_credential_fails_atomically() {
        let (db, repo) = setup();
        let error = repo
            .save_organization("org", "Org", Some("ghost"), false)
            .unwrap_err();
        assert!(matches!(error, IntegrationError::Internal { .. }));
        assert!(repo.get_organization("org").unwrap().is_none());
        assert_fk_ok(&db);
    }

    #[test]
    fn credential_crud_round_trip() {
        let (db, repo) = setup();
        assert!(repo.list_public_credentials().unwrap().is_empty());
        assert!(repo.get_credential_record("missing").unwrap().is_none());

        let created = repo
            .save_credential("cred-b", None, "Beta", "alice", false)
            .unwrap();
        assert_eq!(created.revision, 1);
        assert_eq!(created.status, CredentialStatus::NeedsUpdate);
        assert!(!created.has_secret);
        assert!(created.organization_id.is_none());

        let updated = repo
            .save_credential("cred-b", None, "Beta renamed", "alice2", false)
            .unwrap();
        assert_eq!(updated.revision, 1);
        assert_eq!(updated.username, "alice2");
        assert_eq!(updated.created_at, created.created_at);

        // The organization is fixed at insert time; updates keep the old one.
        repo.save_organization("org", "Org", None, false).unwrap();
        let kept = repo
            .save_credential("cred-b", Some("org"), "Beta renamed", "alice2", false)
            .unwrap();
        assert!(kept.organization_id.is_none());

        repo.save_credential("cred-a", None, "Alpha", "bob", false)
            .unwrap();
        let names: Vec<String> = repo
            .list_public_credentials()
            .unwrap()
            .iter()
            .map(|credential| credential.name.clone())
            .collect();
        assert_eq!(names, ["Alpha", "Beta renamed"]);
        let record = repo.get_credential_record("cred-b").unwrap().unwrap();
        assert_eq!(record.credential, kept);
        assert!(record.secret_blob.is_none());
        assert_fk_ok(&db);
    }

    #[test]
    fn list_public_credentials_hides_own_accounts() {
        let (db, repo) = setup();
        repo.save_credential("shared", None, "Shared", "alice", false)
            .unwrap();
        repo.save_credential("own-cred", None, "Own", "bob", false)
            .unwrap();
        repo.save_credential("free", None, "Free", "carol", false)
            .unwrap();
        repo.save_connection(own_connection_write("conn-own", "Own", "own-cred", "bob"))
            .unwrap();
        let mut explicit = connection_write("conn-explicit", "Explicit");
        explicit.credential_mode = CredentialMode::Credential;
        explicit.credential_id = Some("shared".into());
        repo.save_connection(explicit).unwrap();

        let ids: Vec<String> = repo
            .list_public_credentials()
            .unwrap()
            .iter()
            .map(|credential| credential.id.clone())
            .collect();
        assert_eq!(ids, ["free", "shared"]);
        // The own account stays reachable internally.
        assert!(repo.get_credential_record("own-cred").unwrap().is_some());
        assert_fk_ok(&db);
    }

    #[test]
    fn save_credential_username_change_invalidates_dependents() {
        let (db, repo) = setup();
        seed_matrix(&repo);
        check_and_session_all(&repo, 1);

        let updated = repo
            .save_credential("shared", Some("org"), "Shared", "alice-new", true)
            .unwrap();
        assert_eq!(updated.revision, 2);
        assert_eq!(updated.status, CredentialStatus::NeedsUpdate);
        assert_eq!(updated.username, "alice-new");
        assert_reset(&db, &repo, "conn-inherit");
        assert_reset(&db, &repo, "conn-credential");
        assert_untouched(&db, &repo, "conn-own");
        assert_untouched(&db, &repo, "conn-other");
        assert_fk_ok(&db);
    }

    #[test]
    fn save_credential_without_username_change_keeps_state() {
        let (db, repo) = setup();
        seed_matrix(&repo);
        check_and_session_all(&repo, 1);

        let updated = repo
            .save_credential("shared", Some("org"), "Renamed", "alice", false)
            .unwrap();
        assert_eq!(updated.revision, 1);
        assert_eq!(updated.name, "Renamed");
        assert_untouched(&db, &repo, "conn-inherit");
        assert_untouched(&db, &repo, "conn-credential");
        assert_fk_ok(&db);
    }

    #[test]
    fn save_credential_with_unknown_organization_fails_atomically() {
        let (db, repo) = setup();
        let error = repo
            .save_credential("cred", Some("ghost"), "Account", "alice", false)
            .unwrap_err();
        assert!(matches!(error, IntegrationError::Internal { .. }));
        assert!(repo.get_credential_record("cred").unwrap().is_none());
        assert_fk_ok(&db);
    }

    #[test]
    fn set_credential_secret_stores_blob_and_invalidates_dependents() {
        let (db, repo) = setup();
        seed_matrix(&repo);
        check_and_session_all(&repo, 1);

        let updated = repo
            .set_credential_secret("shared", b"encrypted-password")
            .unwrap();
        assert_eq!(updated.status, CredentialStatus::Ready);
        assert_eq!(updated.revision, 2);
        assert!(updated.has_secret);
        let record = repo.get_credential_record("shared").unwrap().unwrap();
        assert_eq!(
            record.secret_blob.as_deref(),
            Some(b"encrypted-password".as_slice())
        );
        assert_reset(&db, &repo, "conn-inherit");
        assert_reset(&db, &repo, "conn-credential");
        assert_untouched(&db, &repo, "conn-own");
        assert_untouched(&db, &repo, "conn-other");
        assert_fk_ok(&db);
    }

    #[test]
    fn set_credential_secret_accepts_empty_blob_and_missing_id_fails() {
        let (db, repo) = setup();
        repo.save_credential("cred", None, "Account", "alice", false)
            .unwrap();
        let updated = repo.set_credential_secret("cred", b"").unwrap();
        assert!(updated.has_secret);
        assert_eq!(
            repo.get_credential_record("cred")
                .unwrap()
                .unwrap()
                .secret_blob,
            Some(Vec::new())
        );
        let error = repo.set_credential_secret("ghost", b"x").unwrap_err();
        assert!(matches!(error, IntegrationError::NotFound { .. }));
        assert_fk_ok(&db);
    }

    #[test]
    fn set_credential_secret_on_own_account_resets_own_connection() {
        let (db, repo) = setup();
        repo.save_credential("own-cred", None, "Own", "bob", false)
            .unwrap();
        repo.save_connection(own_connection_write("conn-own", "Own", "own-cred", "bob"))
            .unwrap();
        mark_checked(&repo, "conn-own");
        seed_session(&repo, "conn-own", "own-cred", 1);

        repo.set_credential_secret("own-cred", b"secret").unwrap();
        assert_reset(&db, &repo, "conn-own");
        assert_fk_ok(&db);
    }

    #[test]
    fn mark_needs_update_with_matching_revision_invalidates() {
        let (db, repo) = setup();
        seed_matrix(&repo);
        repo.set_credential_secret("shared", b"secret").unwrap();
        check_and_session_all(&repo, 2);

        assert!(repo
            .mark_credential_needs_update_if_revision_matches("shared", 2)
            .unwrap());
        let record = repo.get_credential_record("shared").unwrap().unwrap();
        assert_eq!(record.credential.status, CredentialStatus::NeedsUpdate);
        assert_eq!(record.credential.revision, 2);
        assert_needs_update_reset(&db, &repo, "conn-inherit");
        assert_needs_update_reset(&db, &repo, "conn-credential");
        assert_untouched(&db, &repo, "conn-own");
        assert_untouched(&db, &repo, "conn-other");
        assert_fk_ok(&db);
    }

    #[test]
    fn mark_needs_update_with_stale_revision_changes_nothing() {
        let (db, repo) = setup();
        seed_matrix(&repo);
        repo.set_credential_secret("shared", b"secret").unwrap();
        check_and_session_all(&repo, 2);

        assert!(!repo
            .mark_credential_needs_update_if_revision_matches("shared", 1)
            .unwrap());
        assert!(!repo
            .mark_credential_needs_update_if_revision_matches("ghost", 1)
            .unwrap());
        let record = repo.get_credential_record("shared").unwrap().unwrap();
        assert_eq!(record.credential.status, CredentialStatus::Ready);
        assert_eq!(record.credential.revision, 2);
        assert_untouched(&db, &repo, "conn-inherit");
        assert_untouched(&db, &repo, "conn-credential");
        assert_fk_ok(&db);
    }

    #[test]
    fn delete_credential_invalidates_and_clears_references() {
        let (db, repo) = setup();
        seed_matrix(&repo);
        check_and_session_all(&repo, 1);

        repo.delete_credential("shared").unwrap();
        assert!(repo.get_credential_record("shared").unwrap().is_none());
        assert!(repo
            .get_organization("org")
            .unwrap()
            .unwrap()
            .credential_id
            .is_none());
        assert!(repo
            .get_connection("conn-credential")
            .unwrap()
            .unwrap()
            .credential_id
            .is_none());
        assert_reset(&db, &repo, "conn-inherit");
        assert_reset(&db, &repo, "conn-credential");
        assert_untouched(&db, &repo, "conn-own");
        assert_untouched(&db, &repo, "conn-other");
        assert_fk_ok(&db);
    }

    #[test]
    fn connection_crud_round_trip() {
        let (db, repo) = setup();
        assert!(repo.list_connections().unwrap().is_empty());
        assert!(repo.get_connection("missing").unwrap().is_none());

        let created = repo
            .save_connection(connection_write("conn-b", "Beta"))
            .unwrap();
        assert_eq!(created.credential_mode, CredentialMode::Inherit);
        assert_eq!(created.auth_strategy, AuthStrategy::Basic);
        assert_eq!(created.auth_config, auth_config());
        assert_eq!(created.last_check_status, ConnectionCheckStatus::Unchecked);
        assert!(created.last_check_at.is_none());
        assert_eq!(created.last_check_message, "");
        assert!(created.code_host.is_none());

        let mut write = connection_write("conn-b", "Beta renamed");
        write.base_url = "https://other.example".into();
        write.code_host = Some("gitlab".into());
        write.auth_strategy = AuthStrategy::Token;
        write.auth_config = AuthConfig {
            check_path: "/api/user".into(),
            token_header: Some("Authorization".into()),
            token_prefix: Some("Bearer ".into()),
            ..auth_config()
        };
        let updated = repo.save_connection(write).unwrap();
        assert_eq!(updated.name, "Beta renamed");
        assert_eq!(updated.base_url, "https://other.example");
        assert_eq!(updated.code_host.as_deref(), Some("gitlab"));
        assert_eq!(updated.auth_strategy, AuthStrategy::Token);
        assert_eq!(updated.auth_config.check_path, "/api/user");
        assert_eq!(
            updated.auth_config.token_header.as_deref(),
            Some("Authorization")
        );
        assert_eq!(updated.created_at, created.created_at);

        repo.save_connection(connection_write("conn-a", "Alpha"))
            .unwrap();
        let names: Vec<String> = repo
            .list_connections()
            .unwrap()
            .iter()
            .map(|connection| connection.name.clone())
            .collect();
        assert_eq!(names, ["Alpha", "Beta renamed"]);
        assert_eq!(repo.get_connection("conn-b").unwrap().unwrap(), updated);
        assert_fk_ok(&db);
    }

    #[test]
    fn save_connection_resets_check_and_session() {
        let (db, repo) = setup();
        repo.save_credential("cred", None, "Account", "alice", false)
            .unwrap();
        let mut write = connection_write("conn", "Service");
        write.credential_mode = CredentialMode::Credential;
        write.credential_id = Some("cred".into());
        repo.save_connection(write).unwrap();
        mark_checked(&repo, "conn");
        seed_session(&repo, "conn", "cred", 1);

        let mut again = connection_write("conn", "Service");
        again.credential_mode = CredentialMode::Credential;
        again.credential_id = Some("cred".into());
        repo.save_connection(again).unwrap();
        assert_reset(&db, &repo, "conn");
        assert_fk_ok(&db);
    }

    #[test]
    fn save_connection_own_mode_lifecycle() {
        let (db, repo) = setup();
        let created = repo
            .save_connection(own_connection_write(
                "conn-own", "Service", "own-cred", "bob",
            ))
            .unwrap();
        assert_eq!(created.credential_id.as_deref(), Some("own-cred"));
        let record = repo.get_credential_record("own-cred").unwrap().unwrap();
        assert_eq!(record.credential.name, "Service account");
        assert_eq!(record.credential.username, "bob");
        assert!(record.credential.organization_id.is_none());
        assert_eq!(record.credential.revision, 1);
        assert!(repo.list_public_credentials().unwrap().is_empty());

        // A later save with the same username keeps the secret and revision.
        repo.set_credential_secret("own-cred", b"token").unwrap();
        repo.save_connection(own_connection_write(
            "conn-own", "Service", "own-cred", "bob",
        ))
        .unwrap();
        let kept = repo.get_credential_record("own-cred").unwrap().unwrap();
        assert!(kept.credential.has_secret);
        assert_eq!(kept.credential.revision, 2);

        // A username change bumps the revision and invalidates the account.
        let mut changed = own_connection_write("conn-own", "Service", "own-cred", "bob2");
        changed.own_credential.as_mut().unwrap().username_changed = true;
        repo.save_connection(changed).unwrap();
        let bumped = repo.get_credential_record("own-cred").unwrap().unwrap();
        assert_eq!(bumped.credential.revision, 3);
        assert_eq!(bumped.credential.status, CredentialStatus::NeedsUpdate);
        assert_eq!(bumped.credential.username, "bob2");
        assert_reset(&db, &repo, "conn-own");
        assert_fk_ok(&db);
    }

    #[test]
    fn save_connection_removes_previous_own_account() {
        let (db, repo) = setup();
        repo.save_connection(own_connection_write(
            "conn-own", "Service", "own-cred", "bob",
        ))
        .unwrap();
        repo.save_credential("shared", None, "Shared", "alice", false)
            .unwrap();

        let mut switch = connection_write("conn-own", "Service");
        switch.credential_mode = CredentialMode::Credential;
        switch.credential_id = Some("shared".into());
        switch.remove_own_credential_id = Some("own-cred".into());
        let updated = repo.save_connection(switch).unwrap();
        assert_eq!(updated.credential_mode, CredentialMode::Credential);
        assert_eq!(updated.credential_id.as_deref(), Some("shared"));
        assert!(repo.get_credential_record("own-cred").unwrap().is_none());
        assert_fk_ok(&db);
    }

    #[test]
    fn save_connection_rolls_back_on_foreign_key_error() {
        let (db, repo) = setup();
        let mut write = own_connection_write("conn-x", "Broken", "own-x", "bob");
        write.credential_mode = CredentialMode::Credential;
        write.credential_id = Some("ghost".into());
        let error = repo.save_connection(write).unwrap_err();
        assert!(matches!(error, IntegrationError::Internal { .. }));
        assert!(repo.get_connection("conn-x").unwrap().is_none());
        assert!(repo.get_credential_record("own-x").unwrap().is_none());
        assert_fk_ok(&db);
    }

    #[test]
    fn delete_connection_removes_session_and_own_account() {
        let (db, repo) = setup();
        repo.save_connection(own_connection_write("conn-own", "Own", "own-cred", "bob"))
            .unwrap();
        seed_session(&repo, "conn-own", "own-cred", 1);
        repo.save_credential("shared", None, "Shared", "alice", false)
            .unwrap();

        repo.delete_connection("conn-own", Some("own-cred"))
            .unwrap();
        assert!(repo.get_connection("conn-own").unwrap().is_none());
        assert!(repo.load_session("conn-own").unwrap().is_none());
        assert!(repo.get_credential_record("own-cred").unwrap().is_none());
        assert!(repo.get_credential_record("shared").unwrap().is_some());
        // Deleting a missing connection is a no-op.
        repo.delete_connection("conn-own", None).unwrap();
        assert_fk_ok(&db);
    }

    #[test]
    fn delete_connection_keeps_shared_credential() {
        let (db, repo) = setup();
        repo.save_credential("shared", None, "Shared", "alice", false)
            .unwrap();
        let mut write = connection_write("conn", "Service");
        write.credential_mode = CredentialMode::Credential;
        write.credential_id = Some("shared".into());
        repo.save_connection(write).unwrap();
        seed_session(&repo, "conn", "shared", 1);

        repo.delete_connection("conn", None).unwrap();
        assert!(repo.get_connection("conn").unwrap().is_none());
        assert!(repo.load_session("conn").unwrap().is_none());
        assert!(repo.get_credential_record("shared").unwrap().is_some());
        assert_fk_ok(&db);
    }

    #[test]
    fn record_connection_check_stores_status_message_and_timestamp() {
        let (db, repo) = setup();
        repo.save_connection(connection_write("conn", "Service"))
            .unwrap();
        for status in [
            ConnectionCheckStatus::Ok,
            ConnectionCheckStatus::Error,
            ConnectionCheckStatus::NeedsUpdate,
            ConnectionCheckStatus::Unchecked,
        ] {
            repo.record_connection_check("conn", status, "message")
                .unwrap();
            let updated = repo.get_connection("conn").unwrap().unwrap();
            assert_eq!(updated.last_check_status, status);
            assert_eq!(updated.last_check_message, "message");
            let at = updated.last_check_at.unwrap();
            assert!(!at.is_empty());
        }
        // A missing connection is a no-op, like the Node repository.
        repo.record_connection_check("ghost", ConnectionCheckStatus::Ok, "x")
            .unwrap();
        assert_fk_ok(&db);
    }

    #[test]
    fn session_save_load_and_replace_round_trip() {
        let (db, repo) = setup();
        repo.save_credential("cred-1", None, "One", "alice", false)
            .unwrap();
        repo.save_credential("cred-2", None, "Two", "bob", false)
            .unwrap();
        let mut write = connection_write("conn", "Service");
        write.credential_mode = CredentialMode::Credential;
        write.credential_id = Some("cred-1".into());
        repo.save_connection(write).unwrap();
        assert!(repo.load_session("conn").unwrap().is_none());

        repo.save_session("conn", "cred-1", 1, b"blob-1").unwrap();
        let record = repo.load_session("conn").unwrap().unwrap();
        assert_eq!(record.connection_id, "conn");
        assert_eq!(record.credential_id, "cred-1");
        assert_eq!(record.credential_revision, 1);
        assert_eq!(record.secret_blob, b"blob-1");
        assert!(record.expires_at.is_none());

        repo.save_session("conn", "cred-2", 3, b"blob-2").unwrap();
        let replaced = repo.load_session("conn").unwrap().unwrap();
        assert_eq!(replaced.credential_id, "cred-2");
        assert_eq!(replaced.credential_revision, 3);
        assert_eq!(replaced.secret_blob, b"blob-2");
        assert!(replaced.expires_at.is_none());
        assert_fk_ok(&db);
    }

    #[test]
    fn delete_session_removes_the_cached_row() {
        let (db, repo) = setup();
        repo.save_credential("cred", None, "Account", "alice", false)
            .unwrap();
        let mut write = connection_write("conn", "Service");
        write.credential_mode = CredentialMode::Credential;
        write.credential_id = Some("cred".into());
        repo.save_connection(write).unwrap();
        repo.save_session("conn", "cred", 1, b"blob").unwrap();

        repo.delete_session("conn").unwrap();
        assert!(repo.load_session("conn").unwrap().is_none());
        repo.delete_session("conn").unwrap();
        assert_fk_ok(&db);
    }

    #[test]
    fn clear_session_matches_the_read_record() {
        let (db, repo) = setup();
        repo.save_credential("cred", None, "Account", "alice", false)
            .unwrap();
        let mut write = connection_write("conn", "Service");
        write.credential_mode = CredentialMode::Credential;
        write.credential_id = Some("cred".into());
        repo.save_connection(write).unwrap();
        repo.save_session("conn", "cred", 2, b"expired").unwrap();
        let expired = repo.load_session("conn").unwrap().unwrap();
        repo.save_session("conn", "cred", 2, b"fresh").unwrap();
        let fresh = repo.load_session("conn").unwrap().unwrap();

        assert!(!repo.clear_session_if_matches(&expired).unwrap());
        assert_eq!(
            repo.load_session("conn").unwrap().unwrap().secret_blob,
            b"fresh"
        );
        assert!(repo.clear_session_if_matches(&fresh).unwrap());
        assert!(repo.load_session("conn").unwrap().is_none());
        assert_fk_ok(&db);
    }

    #[test]
    fn session_writes_enforce_foreign_keys_and_revision_check() {
        let (db, repo) = setup();
        repo.save_connection(connection_write("conn", "Service"))
            .unwrap();
        assert!(matches!(
            repo.save_session("ghost", "cred", 1, b"x").unwrap_err(),
            IntegrationError::Internal { .. }
        ));
        assert!(matches!(
            repo.save_session("conn", "ghost", 1, b"x").unwrap_err(),
            IntegrationError::Internal { .. }
        ));
        repo.save_credential("cred", None, "Account", "alice", false)
            .unwrap();
        assert!(matches!(
            repo.save_session("conn", "cred", 0, b"x").unwrap_err(),
            IntegrationError::Internal { .. }
        ));
        assert!(repo.load_session("conn").unwrap().is_none());
        assert_fk_ok(&db);
    }

    #[test]
    fn operations_after_close_report_internal() {
        let (db, repo) = setup();
        db.close();
        assert!(matches!(
            repo.list_organizations().unwrap_err(),
            IntegrationError::Internal { .. }
        ));
        assert!(matches!(
            repo.save_credential("cred", None, "Account", "alice", false)
                .unwrap_err(),
            IntegrationError::Internal { .. }
        ));
        assert!(matches!(
            repo.load_session("conn").unwrap_err(),
            IntegrationError::Internal { .. }
        ));
    }

    #[test]
    fn repository_is_send_sync_and_object_safe() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<SqliteIntegrationsRepository>();
        let (db, repo) = setup();
        let repo: std::sync::Arc<dyn IntegrationsRepository> = std::sync::Arc::new(repo);
        db.in_transaction(|tx| {
            assert!(!repo.connection_exists_in_tx(tx, "conn").unwrap());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn foreign_key_check_stays_empty_after_mixed_workload() {
        let (db, repo) = setup();
        seed_matrix(&repo);
        check_and_session_all(&repo, 1);
        repo.set_credential_secret("shared", b"secret").unwrap();
        repo.save_credential("shared", Some("org"), "Shared", "alice2", true)
            .unwrap();
        repo.mark_credential_needs_update_if_revision_matches("shared", 3)
            .unwrap();
        repo.delete_connection("conn-own", Some("own-cred"))
            .unwrap();
        repo.delete_credential("shared").unwrap();
        repo.delete_organization("org").unwrap();
        repo.delete_organization("org2").unwrap();
        assert_fk_ok(&db);
    }
}
