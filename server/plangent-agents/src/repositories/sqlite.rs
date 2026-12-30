//! SQLite storage of the agents domain.
//!
//! All SQL and every use of `plangent_platform::db::sqlite` live in this
//! file. [`init_sqlite_schema`] is a minimal DDL fixture for standalone
//! `cargo test` runs mirroring the Node-owned production tables
//! (`001-schema.ts` and `024-agent-sessions-schema.ts`); it is idempotent and
//! never migrates data. In the running server Node owns the migrations and
//! [`init_sessions`] only restores interrupted session statuses on the already
//! migrated database without creating any tables.
//!
//! The standalone fixture intentionally omits cross-domain foreign keys from
//! `agent_sessions` (`projects`, `tasks`, `agents`) and `agent_acp_options`
//! (`agents`) because those tables belong to other domains and are absent in
//! this crate's isolated tests. Internal `agent_session_events` and
//! `agent_prompt_queue` cascade references to `agent_sessions` are kept.

use plangent_platform::db::sqlite::SqliteDatabase;
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, OptionalExtension, Row};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::models::{
    AgentSessionRecord, AgentsError, AgentsResult, CreateSessionInput, QueuedPromptRecord,
    SessionEventRecord, SessionPatch,
};

use super::{AgentSessionsRepository, ReviewSessionCleaner};

/// Reason stored on sessions restored after an application restart.
pub const RESTART_REASON: &str = "Приложение перезапущено. Продолжите сессию.";

/// Minimal DDL of the agent session tables, mirroring the Node migrations.
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS agent_sessions (
  id TEXT PRIMARY KEY,
  project_id TEXT,
  task_id TEXT,
  step_ids TEXT NOT NULL DEFAULT '[]',
  role TEXT NOT NULL,
  agent_id TEXT NOT NULL,
  model TEXT NOT NULL DEFAULT '',
  acp_session_id TEXT,
  title TEXT NOT NULL,
  status TEXT NOT NULL,
  reason TEXT NOT NULL DEFAULT '',
  policy TEXT NOT NULL,
  metadata TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL DEFAULT (datetime('now')),
  updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_agent_sessions_task_project ON agent_sessions(task_id, project_id);
CREATE INDEX IF NOT EXISTS idx_agent_sessions_role ON agent_sessions(role, updated_at);
CREATE TABLE IF NOT EXISTS agent_session_events (
  session_id TEXT NOT NULL REFERENCES agent_sessions(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL,
  type TEXT NOT NULL,
  payload TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (datetime('now')),
  PRIMARY KEY(session_id, seq)
);
CREATE TABLE IF NOT EXISTS agent_prompt_queue (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES agent_sessions(id) ON DELETE CASCADE,
  content TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS agent_acp_options (
  agent_id TEXT PRIMARY KEY,
  options TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);
";

/// Applies the minimal DDL of the agent session tables for standalone tests.
/// Idempotent; never migrates existing data.
pub fn init_sqlite_schema(db: &SqliteDatabase) -> AgentsResult<()> {
    db.with_connection(|conn| {
        conn.execute_batch(SCHEMA)?;
        Ok(())
    })?;
    Ok(())
}

/// Restores unfinished session statuses on an already migrated database.
///
/// Never creates tables: production DDL belongs to the Node migrations.
pub fn init_sessions(db: &SqliteDatabase) -> AgentsResult<()> {
    db.with_connection(|conn| {
        conn.execute(
            "UPDATE agent_sessions SET status = CASE \
               WHEN role = 'task-reviewer' THEN 'error' \
               WHEN role IN ('code-fixer', 'conflict-resolver') THEN 'ready' \
               ELSE 'waiting' \
             END, reason = ?1 \
             WHERE status IN ('starting', 'thinking', 'waiting')",
            params![RESTART_REASON],
        )?;
        Ok(())
    })?;
    Ok(())
}

/// SQLite implementation of [`AgentSessionsRepository`].
#[derive(Debug, Clone)]
pub struct SqliteAgentSessionsRepository {
    db: SqliteDatabase,
}

impl SqliteAgentSessionsRepository {
    /// Wraps an open database (already migrated, or initialized with
    /// [`init_sqlite_schema`] in tests).
    pub fn new(db: SqliteDatabase) -> Self {
        Self { db }
    }
}

fn json_error(field: &str, error: serde_json::Error) -> AgentsError {
    AgentsError::internal(format!("Invalid {field} JSON: {error}"))
}

fn serialize_json<T: serde::Serialize>(value: &T) -> AgentsResult<String> {
    serde_json::to_string(value).map_err(|error| AgentsError::internal(error.to_string()))
}

struct RawSession {
    id: String,
    project_id: Option<String>,
    task_id: Option<String>,
    step_ids: String,
    role: String,
    agent_id: String,
    model: String,
    acp_session_id: Option<String>,
    title: String,
    status: String,
    reason: String,
    policy: String,
    metadata: String,
    created_at: String,
    updated_at: String,
    last_message_at: Option<String>,
}

impl RawSession {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            project_id: row.get("project_id")?,
            task_id: row.get("task_id")?,
            step_ids: row.get("step_ids")?,
            role: row.get("role")?,
            agent_id: row.get("agent_id")?,
            model: row.get("model")?,
            acp_session_id: row.get("acp_session_id")?,
            title: row.get("title")?,
            status: row.get("status")?,
            reason: row.get("reason")?,
            policy: row.get("policy")?,
            metadata: row.get("metadata")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
            last_message_at: row.get("last_message_at")?,
        })
    }

    fn decode(self) -> AgentsResult<AgentSessionRecord> {
        let step_ids: Vec<String> =
            serde_json::from_str(&self.step_ids).map_err(|error| json_error("step_ids", error))?;
        let metadata: Value =
            serde_json::from_str(&self.metadata).map_err(|error| json_error("metadata", error))?;
        Ok(AgentSessionRecord {
            id: self.id,
            project_id: self.project_id,
            task_id: self.task_id,
            step_ids,
            role: self.role,
            agent_id: self.agent_id,
            model: self.model,
            acp_session_id: self.acp_session_id,
            title: self.title,
            status: self.status,
            reason: self.reason,
            policy: self.policy,
            metadata,
            created_at: self.created_at,
            updated_at: self.updated_at,
            last_message_at: self.last_message_at,
        })
    }
}

const SESSIONS_WITH_ACTIVITY: &str = "SELECT s.*, CASE WHEN s.role = 'chat' THEN ( \
    SELECT strftime('%Y-%m-%dT%H:%M:%fZ', e.created_at) FROM agent_session_events e \
    WHERE e.session_id = s.id AND e.type IN ('user', 'assistant') ORDER BY e.seq DESC LIMIT 1 \
) END AS last_message_at FROM agent_sessions s";

fn decode_sessions(raw: Vec<RawSession>) -> AgentsResult<Vec<AgentSessionRecord>> {
    raw.into_iter().map(RawSession::decode).collect()
}

impl SqliteAgentSessionsRepository {
    fn query_session(&self, id: &str) -> AgentsResult<AgentSessionRecord> {
        let sql = format!("{SESSIONS_WITH_ACTIVITY} WHERE s.id = ?1");
        let raw = self.db.with_connection(|conn| {
            Ok(conn
                .query_row(&sql, params![id], RawSession::from_row)
                .optional()?)
        })?;
        match raw {
            Some(raw) => raw.decode(),
            None => Err(AgentsError::not_found("Сессия не найдена")),
        }
    }
}

impl AgentSessionsRepository for SqliteAgentSessionsRepository {
    fn init_sessions(&self) -> AgentsResult<()> {
        init_sessions(&self.db)
    }

    fn create_session(&self, input: &CreateSessionInput) -> AgentsResult<AgentSessionRecord> {
        let id = Uuid::new_v4().to_string();
        let title = input
            .title
            .clone()
            .unwrap_or_else(|| "Новый чат".to_string());
        let mut metadata = match &input.metadata {
            Value::Null => Map::new(),
            Value::Object(map) => map.clone(),
            _ => {
                return Err(AgentsError::validation(
                    "Session metadata must be a JSON object",
                ));
            }
        };
        if input.title.is_some() {
            metadata.insert(
                "titleSource".to_string(),
                Value::String("custom".to_string()),
            );
        }
        let metadata_json = serialize_json(&Value::Object(metadata))?;
        let step_ids_json = serialize_json(&input.step_ids)?;
        self.db.with_connection(|conn| {
            conn.execute(
                "INSERT INTO agent_sessions \
                 (id, project_id, task_id, step_ids, role, agent_id, model, title, status, \
                  policy, metadata) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'starting', ?9, ?10)",
                params![
                    id,
                    input.project_id,
                    input.task_id.as_deref(),
                    step_ids_json,
                    input.role,
                    input.agent_id,
                    input.model,
                    title,
                    input.policy,
                    metadata_json,
                ],
            )?;
            Ok(())
        })?;
        self.query_session(&id)
    }

    fn get_session(&self, id: &str) -> AgentsResult<AgentSessionRecord> {
        self.query_session(id)
    }

    fn list_sessions(&self, project_id: Option<&str>) -> AgentsResult<Vec<AgentSessionRecord>> {
        let raw = self.db.with_connection(|conn| {
            let mut rows = Vec::new();
            if let Some(project_id) = project_id {
                let sql = format!(
                    "{SESSIONS_WITH_ACTIVITY} WHERE s.project_id = ?1 \
                     ORDER BY s.created_at DESC, s.rowid DESC"
                );
                let mut statement = conn.prepare(&sql)?;
                let mapped = statement.query_map(params![project_id], RawSession::from_row)?;
                for row in mapped {
                    rows.push(row?);
                }
            } else {
                let sql =
                    format!("{SESSIONS_WITH_ACTIVITY} ORDER BY s.created_at DESC, s.rowid DESC");
                let mut statement = conn.prepare(&sql)?;
                let mapped = statement.query_map([], RawSession::from_row)?;
                for row in mapped {
                    rows.push(row?);
                }
            }
            Ok(rows)
        })?;
        decode_sessions(raw)
    }

    fn list_sessions_by_role(&self, role: &str) -> AgentsResult<Vec<AgentSessionRecord>> {
        let sql = format!(
            "{SESSIONS_WITH_ACTIVITY} WHERE s.role = ?1 \
             ORDER BY s.created_at DESC, s.rowid DESC"
        );
        let raw = self.db.with_connection(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let mapped = statement.query_map(params![role], RawSession::from_row)?;
            let mut rows = Vec::new();
            for row in mapped {
                rows.push(row?);
            }
            Ok(rows)
        })?;
        decode_sessions(raw)
    }

    fn list_task_sessions(
        &self,
        project_id: &str,
        task_id: &str,
    ) -> AgentsResult<Vec<AgentSessionRecord>> {
        let sql = format!(
            "{SESSIONS_WITH_ACTIVITY} WHERE s.task_id = ?1 AND s.project_id = ?2 \
             ORDER BY s.created_at DESC, s.rowid DESC"
        );
        let raw = self.db.with_connection(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let mapped = statement.query_map(params![task_id, project_id], RawSession::from_row)?;
            let mut rows = Vec::new();
            for row in mapped {
                rows.push(row?);
            }
            Ok(rows)
        })?;
        decode_sessions(raw)
    }

    fn update_session(&self, id: &str, patch: &SessionPatch) -> AgentsResult<AgentSessionRecord> {
        let mut assignments = Vec::new();
        let mut values: Vec<SqlValue> = Vec::new();
        if let Some(title) = &patch.title {
            assignments.push("title = ?");
            values.push(SqlValue::Text(title.clone()));
        }
        if let Some(status) = &patch.status {
            assignments.push("status = ?");
            values.push(SqlValue::Text(status.clone()));
        }
        if let Some(reason) = &patch.reason {
            assignments.push("reason = ?");
            values.push(SqlValue::Text(reason.clone()));
        }
        if let Some(agent_id) = &patch.agent_id {
            assignments.push("agent_id = ?");
            values.push(SqlValue::Text(agent_id.clone()));
        }
        if let Some(model) = &patch.model {
            assignments.push("model = ?");
            values.push(SqlValue::Text(model.clone()));
        }
        if let Some(acp_session_id) = &patch.acp_session_id {
            if acp_session_id.is_empty() {
                assignments.push("acp_session_id = NULL");
            } else {
                assignments.push("acp_session_id = ?");
                values.push(SqlValue::Text(acp_session_id.clone()));
            }
        }
        if let Some(policy) = &patch.policy {
            assignments.push("policy = ?");
            values.push(SqlValue::Text(policy.clone()));
        }
        if let Some(metadata) = &patch.metadata {
            assignments.push("metadata = ?");
            values.push(SqlValue::Text(serialize_json(metadata)?));
        }
        if assignments.is_empty() {
            return self.query_session(id);
        }
        let sql = format!(
            "UPDATE agent_sessions SET {}, updated_at = datetime('now') WHERE id = ?",
            assignments.join(", ")
        );
        values.push(SqlValue::Text(id.to_string()));
        self.db.with_connection(|conn| {
            conn.execute(&sql, params_from_iter(values))?;
            Ok(())
        })?;
        self.query_session(id)
    }

    fn delete_session(&self, id: &str, cleaner: &dyn ReviewSessionCleaner) -> AgentsResult<()> {
        cleaner.clear_session_reference(id)?;
        self.db.with_connection(|conn| {
            conn.execute("DELETE FROM agent_sessions WHERE id = ?1", params![id])?;
            Ok(())
        })?;
        Ok(())
    }

    fn add_event(
        &self,
        session_id: &str,
        event_type: &str,
        payload: Value,
    ) -> AgentsResult<SessionEventRecord> {
        let payload_json = serialize_json(&payload)?;
        let (seq, created_at) = self.db.in_transaction(|tx| {
            let seq: i64 = tx.conn().query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM agent_session_events \
                 WHERE session_id = ?1",
                params![session_id],
                |row| row.get(0),
            )?;
            let created_at: String =
                tx.conn()
                    .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now')", [], |row| {
                        row.get(0)
                    })?;
            tx.conn().execute(
                "INSERT INTO agent_session_events \
                 (session_id, seq, type, payload, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![session_id, seq, event_type, &payload_json, &created_at],
            )?;
            Ok((seq, created_at))
        })?;
        Ok(SessionEventRecord {
            session_id: session_id.to_string(),
            seq,
            event_type: event_type.to_string(),
            payload,
            created_at,
        })
    }

    fn history(&self, session_id: &str) -> AgentsResult<Vec<SessionEventRecord>> {
        self.query_session(session_id)?;
        let rows = self.db.with_connection(|conn| {
            let mut statement = conn.prepare(
                "SELECT session_id, seq, type, payload, created_at \
                 FROM agent_session_events WHERE session_id = ?1 ORDER BY seq",
            )?;
            let mapped = statement.query_map(params![session_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?;
            let mut rows = Vec::new();
            for row in mapped {
                rows.push(row?);
            }
            Ok(rows)
        })?;
        rows.into_iter()
            .map(|(session_id, seq, event_type, payload, created_at)| {
                let payload: Value =
                    serde_json::from_str(&payload).map_err(|error| json_error("payload", error))?;
                Ok(SessionEventRecord {
                    session_id,
                    seq,
                    event_type,
                    payload,
                    created_at,
                })
            })
            .collect()
    }

    fn tool_call_payload(
        &self,
        session_id: &str,
        tool_call_id: &str,
    ) -> AgentsResult<Option<Value>> {
        let payload = self.db.with_connection(|conn| {
            Ok(conn
                .query_row(
                    "SELECT payload FROM agent_session_events \
                 WHERE session_id = ?1 AND type = 'tool_call' \
                 AND json_extract(payload, '$.toolCallId') = ?2 \
                 ORDER BY seq DESC LIMIT 1",
                    params![session_id, tool_call_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?)
        })?;
        match payload {
            Some(payload) => {
                let value: Value =
                    serde_json::from_str(&payload).map_err(|error| json_error("payload", error))?;
                Ok(Some(value))
            }
            None => Ok(None),
        }
    }

    fn queued_prompts(&self, session_id: &str) -> AgentsResult<Vec<QueuedPromptRecord>> {
        self.db
            .with_connection(|conn| {
                let mut statement = conn.prepare(
                    "SELECT id, session_id, content FROM agent_prompt_queue \
                 WHERE session_id = ?1 ORDER BY rowid",
                )?;
                let mapped = statement.query_map(params![session_id], |row| {
                    Ok(QueuedPromptRecord {
                        id: row.get(0)?,
                        session_id: row.get(1)?,
                        content: row.get(2)?,
                    })
                })?;
                let mut rows = Vec::new();
                for row in mapped {
                    rows.push(row?);
                }
                Ok(rows)
            })
            .map_err(AgentsError::from)
    }

    fn enqueue_prompt(&self, session_id: &str, content: &str) -> AgentsResult<QueuedPromptRecord> {
        let prompt = QueuedPromptRecord {
            id: Uuid::new_v4().to_string(),
            session_id: session_id.to_string(),
            content: content.to_string(),
        };
        self.db.with_connection(|conn| {
            conn.execute(
                "INSERT INTO agent_prompt_queue (id, session_id, content) VALUES (?1, ?2, ?3)",
                params![prompt.id, prompt.session_id, prompt.content],
            )?;
            Ok(())
        })?;
        Ok(prompt)
    }

    fn edit_queued_prompt(
        &self,
        session_id: &str,
        prompt_id: &str,
        content: Option<&str>,
    ) -> AgentsResult<()> {
        self.db.with_connection(|conn| {
            if let Some(content) = content {
                conn.execute(
                    "UPDATE agent_prompt_queue SET content = ?1 WHERE id = ?2 AND session_id = ?3",
                    params![content, prompt_id, session_id],
                )?;
            } else {
                conn.execute(
                    "DELETE FROM agent_prompt_queue WHERE id = ?1 AND session_id = ?2",
                    params![prompt_id, session_id],
                )?;
            }
            Ok(())
        })?;
        Ok(())
    }

    fn read_agent_options(&self, agent_id: &str) -> AgentsResult<Option<String>> {
        Ok(self.db.with_connection(|conn| {
            Ok(conn
                .query_row(
                    "SELECT options FROM agent_acp_options WHERE agent_id = ?1",
                    params![agent_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?)
        })?)
    }

    fn write_agent_options(
        &self,
        agent_id: &str,
        options: &str,
        updated_at: i64,
    ) -> AgentsResult<()> {
        self.db.with_connection(|conn| {
            conn.execute(
                "INSERT INTO agent_acp_options (agent_id, options, updated_at) \
                 VALUES (?1, ?2, ?3) \
                 ON CONFLICT(agent_id) DO UPDATE SET \
                   options = excluded.options, updated_at = excluded.updated_at",
                params![agent_id, options, updated_at],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    fn clear_agent_options(&self, agent_id: &str) -> AgentsResult<()> {
        self.db.with_connection(|conn| {
            conn.execute(
                "DELETE FROM agent_acp_options WHERE agent_id = ?1",
                params![agent_id],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    fn set_deleted_agent_name(&self, agent_id: &str, display_name: &str) -> AgentsResult<()> {
        self.db.with_connection(|conn| {
            conn.execute(
                "UPDATE agent_sessions \
                 SET metadata = json_set(metadata, '$.deletedAgentName', ?1) \
                 WHERE agent_id = ?2",
                params![display_name, agent_id],
            )?;
            Ok(())
        })?;
        Ok(())
    }
}
