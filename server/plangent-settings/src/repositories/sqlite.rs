//! SQLite storage of the settings domain.
//!
//! All SQL and every use of `plangent_platform::db::sqlite` live in this
//! file. The DDL fixture mirrors the `app_settings`, `restriction_rules` and
//! `agents` tables of the Node schema migrations (`001-schema.ts`,
//! `016-agent-proxy.ts`, `017-agent-deletion.ts` and
//! `022-restriction-rules.ts`), so standalone `cargo test` runs on `:memory:`
//! databases see the production shape. In the running server Node owns
//! migrations; [`init_sqlite_schema`] is only a test fixture
//! (`CREATE TABLE IF NOT EXISTS` keeps it a no-op on an already migrated
//! database).

use std::collections::BTreeMap;

use plangent_platform::db::sqlite::SqliteDatabase;
use plangent_platform::db::{DbError, DbResult};
use rusqlite::{params, OptionalExtension, Row};

use crate::models::{
    duplicate_agent_name_error, AgentInput, AgentPatch, AgentPreset, AgentRecord, AppSetting,
    LayoutProfile, RestrictionAction, RestrictionMatchMode, RestrictionRuleKind,
    RestrictionRuleRecord, RestrictionScope, SettingsError, SettingsResult,
};

use super::{AgentsRepository, RestrictionRulesRepository, SettingsRepository};

/// Minimal DDL of the settings tables, mirroring the Node migrations.
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS app_settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL,
  updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS restriction_rules (
  id TEXT PRIMARY KEY,
  scope TEXT NOT NULL CHECK(scope IN ('global','group','project')),
  target_id TEXT,
  excluded TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(excluded)),
  detached_from TEXT,
  kind TEXT NOT NULL CHECK(kind IN ('command','read_file','write_file')),
  pattern TEXT NOT NULL,
  match_mode TEXT NOT NULL CHECK(match_mode IN ('glob','substring','regex')),
  action TEXT NOT NULL DEFAULT 'ask' CHECK(action IN ('ask','deny')),
  enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0,1)),
  title TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS restriction_rules_scope_target ON restriction_rules(scope, target_id);
CREATE TABLE IF NOT EXISTS agents (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  command TEXT NOT NULL,
  update_command TEXT NOT NULL DEFAULT '',
  args TEXT NOT NULL DEFAULT '[]',
  env TEXT NOT NULL DEFAULT '{}',
  skills_dir TEXT NOT NULL DEFAULT '',
  skills_filename TEXT NOT NULL DEFAULT 'plangent-skills.md',
  layout_profile TEXT,
  model TEXT NOT NULL DEFAULT '',
  reasoning_effort TEXT NOT NULL DEFAULT '',
  model_options TEXT NOT NULL DEFAULT '[]',
  reasoning_options TEXT NOT NULL DEFAULT '[]',
  active INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL DEFAULT (datetime('now')),
  acp_command TEXT NOT NULL DEFAULT '',
  acp_args TEXT NOT NULL DEFAULT '[]',
  use_proxy INTEGER NOT NULL DEFAULT 0 CHECK(use_proxy IN (0,1)),
  deleted_at TEXT,
  deletion_cleaned INTEGER NOT NULL DEFAULT 0
);
";

/// Applies the minimal DDL of the settings tables for standalone tests.
/// Idempotent; never migrates existing data.
pub fn init_sqlite_schema(db: &SqliteDatabase) -> SettingsResult<()> {
    db.with_connection(|conn| {
        conn.execute_batch(SCHEMA)?;
        Ok(())
    })?;
    Ok(())
}

/// SQLite implementation of the `app_settings` and `restriction_rules`
/// storage contracts.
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

/// Column list shared by the `restriction_rules` queries.
const RULE_COLUMNS: &str = "id, scope, target_id, excluded, detached_from, kind, pattern, \
                             match_mode, action, enabled, title, description, created_at, updated_at";

fn encode_excluded(excluded: &[String]) -> SettingsResult<String> {
    serde_json::to_string(excluded).map_err(|error| SettingsError::Internal {
        message: error.to_string(),
    })
}

fn insert_rule_row(
    conn: &rusqlite::Connection,
    record: &RestrictionRuleRecord,
    excluded: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO restriction_rules (id, scope, target_id, excluded, detached_from, kind, \
         pattern, match_mode, action, enabled, title, description, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, \
                 COALESCE(NULLIF(?13, ''), datetime('now')), \
                 COALESCE(NULLIF(?14, ''), datetime('now')))",
        params![
            record.id,
            record.scope.as_str(),
            record.target_id,
            excluded,
            record.detached_from,
            record.kind.as_str(),
            record.pattern,
            record.match_mode.as_str(),
            record.action.as_str(),
            i64::from(record.enabled),
            record.title,
            record.description,
            record.created_at,
            record.updated_at,
        ],
    )?;
    Ok(())
}

fn update_rule_row(
    conn: &rusqlite::Connection,
    record: &RestrictionRuleRecord,
    excluded: &str,
) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE restriction_rules SET scope = ?2, target_id = ?3, excluded = ?4, \
         detached_from = ?5, kind = ?6, pattern = ?7, match_mode = ?8, action = ?9, \
         enabled = ?10, title = ?11, description = ?12, \
         updated_at = COALESCE(NULLIF(?13, ''), datetime('now')) WHERE id = ?1",
        params![
            record.id,
            record.scope.as_str(),
            record.target_id,
            excluded,
            record.detached_from,
            record.kind.as_str(),
            record.pattern,
            record.match_mode.as_str(),
            record.action.as_str(),
            i64::from(record.enabled),
            record.title,
            record.description,
            record.updated_at,
        ],
    )
}

struct RawRestrictionRule {
    id: String,
    scope: String,
    target_id: Option<String>,
    excluded: String,
    detached_from: Option<String>,
    kind: String,
    pattern: String,
    match_mode: String,
    action: String,
    enabled: i64,
    title: String,
    description: String,
    created_at: String,
    updated_at: String,
}

impl RawRestrictionRule {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            scope: row.get("scope")?,
            target_id: row.get("target_id")?,
            excluded: row.get("excluded")?,
            detached_from: row.get("detached_from")?,
            kind: row.get("kind")?,
            pattern: row.get("pattern")?,
            match_mode: row.get("match_mode")?,
            action: row.get("action")?,
            enabled: row.get("enabled")?,
            title: row.get("title")?,
            description: row.get("description")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        })
    }

    fn into_record(self) -> SettingsResult<RestrictionRuleRecord> {
        let scope = RestrictionScope::parse(&self.scope)
            .ok_or_else(|| invalid_stored("scope", &self.scope))?;
        let kind = RestrictionRuleKind::parse(&self.kind)
            .ok_or_else(|| invalid_stored("kind", &self.kind))?;
        let match_mode = RestrictionMatchMode::parse(&self.match_mode)
            .ok_or_else(|| invalid_stored("match_mode", &self.match_mode))?;
        let action = RestrictionAction::parse(&self.action)
            .ok_or_else(|| invalid_stored("action", &self.action))?;
        let excluded: Vec<String> =
            serde_json::from_str(&self.excluded).map_err(|error| SettingsError::Internal {
                message: format!("Invalid excluded value in restriction_rules: {error}"),
            })?;
        if self.enabled != 0 && self.enabled != 1 {
            return Err(SettingsError::Internal {
                message: format!(
                    "Invalid enabled value in restriction_rules: {}",
                    self.enabled
                ),
            });
        }
        Ok(RestrictionRuleRecord {
            id: self.id,
            scope,
            target_id: self.target_id,
            excluded,
            detached_from: self.detached_from,
            kind,
            pattern: self.pattern,
            match_mode,
            action,
            enabled: self.enabled == 1,
            title: self.title,
            description: self.description,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

fn invalid_stored(field: &str, value: &str) -> SettingsError {
    SettingsError::Internal {
        message: format!("Invalid {field} value in restriction_rules: {value}"),
    }
}

impl RestrictionRulesRepository for SqliteSettingsRepository {
    fn list_all(&self) -> SettingsResult<Vec<RestrictionRuleRecord>> {
        let rows = self.db.with_connection(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {RULE_COLUMNS} FROM restriction_rules ORDER BY created_at, id"
            ))?;
            let mapped = statement.query_map([], RawRestrictionRule::from_row)?;
            let mut rows = Vec::new();
            for row in mapped {
                rows.push(row?);
            }
            Ok(rows)
        })?;
        rows.into_iter()
            .map(RawRestrictionRule::into_record)
            .collect()
    }

    fn get(&self, id: &str) -> SettingsResult<Option<RestrictionRuleRecord>> {
        let raw = self.db.with_connection(|conn| {
            let row = conn
                .query_row(
                    &format!("SELECT {RULE_COLUMNS} FROM restriction_rules WHERE id = ?1"),
                    params![id],
                    RawRestrictionRule::from_row,
                )
                .optional()?;
            Ok(row)
        })?;
        raw.map(RawRestrictionRule::into_record).transpose()
    }

    fn insert(&self, record: &RestrictionRuleRecord) -> SettingsResult<()> {
        let excluded = encode_excluded(&record.excluded)?;
        self.db.with_connection(|conn| {
            insert_rule_row(conn, record, &excluded)?;
            Ok(())
        })?;
        Ok(())
    }

    fn update(&self, record: &RestrictionRuleRecord) -> SettingsResult<()> {
        let excluded = encode_excluded(&record.excluded)?;
        let changed = self
            .db
            .with_connection(|conn| Ok(update_rule_row(conn, record, &excluded)?))?;
        if changed == 0 {
            return Err(SettingsError::NotFound {
                message: "Restriction rule not found".to_string(),
            });
        }
        Ok(())
    }

    fn delete(&self, id: &str) -> SettingsResult<bool> {
        let changed = self.db.with_connection(|conn| {
            Ok(conn.execute("DELETE FROM restriction_rules WHERE id = ?1", params![id])?)
        })?;
        Ok(changed > 0)
    }

    fn detach_rule(
        &self,
        parent: &RestrictionRuleRecord,
        child: &RestrictionRuleRecord,
    ) -> SettingsResult<()> {
        let parent_excluded = encode_excluded(&parent.excluded)?;
        let child_excluded = encode_excluded(&child.excluded)?;
        self.db
            .in_transaction(|tx| {
                let conn = tx.conn();
                insert_rule_row(conn, child, &child_excluded)?;
                let changed = update_rule_row(conn, parent, &parent_excluded)?;
                if changed == 0 {
                    return Err(DbError::Query {
                        message: "Restriction rule not found".to_string(),
                    });
                }
                Ok(())
            })
            .map_err(SettingsError::from)?;
        Ok(())
    }
}

const AGENT_COLUMNS: &str = "id, name, acp_command, acp_args, env, use_proxy, command, \
                             update_command, layout_profile, model, reasoning_effort, active, created_at";

fn map_agent_db_error(error: DbError) -> SettingsError {
    match &error {
        DbError::Query { message } if message.contains("UNIQUE constraint failed") => {
            duplicate_agent_name_error()
        }
        _ => SettingsError::from(error),
    }
}

fn serialize_layout(profile: &Option<LayoutProfile>) -> SettingsResult<Option<String>> {
    profile
        .as_ref()
        .map(|profile| {
            serde_json::to_string(profile).map_err(|error| SettingsError::Internal {
                message: error.to_string(),
            })
        })
        .transpose()
}

struct RawAgent {
    id: String,
    name: String,
    acp_command: String,
    acp_args: String,
    env: String,
    use_proxy: i64,
    command: String,
    update_command: String,
    layout_profile: Option<String>,
    model: String,
    reasoning_effort: String,
    active: i64,
    created_at: String,
}

impl RawAgent {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            name: row.get("name")?,
            acp_command: row.get("acp_command")?,
            acp_args: row.get("acp_args")?,
            env: row.get("env")?,
            use_proxy: row.get("use_proxy")?,
            command: row.get("command")?,
            update_command: row.get("update_command")?,
            layout_profile: row.get("layout_profile")?,
            model: row.get("model")?,
            reasoning_effort: row.get("reasoning_effort")?,
            active: row.get("active")?,
            created_at: row.get("created_at")?,
        })
    }

    fn into_record(self) -> SettingsResult<AgentRecord> {
        let acp_args = if self.acp_args.trim().is_empty() {
            Vec::new()
        } else {
            serde_json::from_str(&self.acp_args).map_err(|error| SettingsError::Internal {
                message: format!("Invalid acp_args value in agents: {error}"),
            })?
        };
        let env = if self.env.trim().is_empty() {
            BTreeMap::new()
        } else {
            serde_json::from_str(&self.env).map_err(|error| SettingsError::Internal {
                message: format!("Invalid env value in agents: {error}"),
            })?
        };
        let layout_profile = match self.layout_profile {
            Some(value) if !value.trim().is_empty() => {
                serde_json::from_str::<Option<LayoutProfile>>(&value).map_err(|error| {
                    SettingsError::Internal {
                        message: format!("Invalid layout_profile value in agents: {error}"),
                    }
                })?
            }
            _ => None,
        };
        Ok(AgentRecord {
            id: self.id,
            name: self.name,
            acp_command: self.acp_command,
            acp_args,
            env,
            use_proxy: self.use_proxy != 0,
            command: self.command,
            update_command: self.update_command,
            layout_profile,
            model: self.model,
            reasoning_effort: self.reasoning_effort,
            active: self.active != 0,
            created_at: self.created_at,
        })
    }
}

fn collect_raw_agents(conn: &rusqlite::Connection, sql: &str) -> DbResult<Vec<RawAgent>> {
    let mut statement = conn.prepare(sql)?;
    let mapped = statement.query_map([], RawAgent::from_row)?;
    let mut rows = Vec::new();
    for row in mapped {
        rows.push(row?);
    }
    Ok(rows)
}

impl AgentsRepository for SqliteSettingsRepository {
    fn list(&self, active_only: bool) -> SettingsResult<Vec<AgentRecord>> {
        let filter = if active_only { " AND active = 1" } else { "" };
        let sql = format!(
            "SELECT {AGENT_COLUMNS} FROM agents WHERE deleted_at IS NULL{filter} \
             ORDER BY created_at ASC, rowid ASC"
        );
        let rows = self
            .db
            .with_connection(|conn| collect_raw_agents(conn, &sql))
            .map_err(SettingsError::from)?;
        rows.into_iter().map(RawAgent::into_record).collect()
    }

    fn list_all_including_deleted(&self) -> SettingsResult<Vec<AgentRecord>> {
        let sql = format!("SELECT {AGENT_COLUMNS} FROM agents ORDER BY created_at ASC, rowid ASC");
        let rows = self
            .db
            .with_connection(|conn| collect_raw_agents(conn, &sql))
            .map_err(SettingsError::from)?;
        rows.into_iter().map(RawAgent::into_record).collect()
    }

    fn get(&self, id: &str) -> SettingsResult<Option<AgentRecord>> {
        let raw = self
            .db
            .with_connection(|conn| {
                Ok(conn
                    .query_row(
                        &format!(
                            "SELECT {AGENT_COLUMNS} FROM agents WHERE id = ?1 AND deleted_at IS NULL"
                        ),
                        params![id],
                        RawAgent::from_row,
                    )
                    .optional()?)
            })
            .map_err(SettingsError::from)?;
        raw.map(RawAgent::into_record).transpose()
    }

    fn create(&self, input: &AgentInput) -> SettingsResult<AgentRecord> {
        let id = uuid::Uuid::new_v4().to_string();
        let active = input.active.unwrap_or(true);
        let acp_args =
            serde_json::to_string(&input.acp_args).map_err(|error| SettingsError::Internal {
                message: error.to_string(),
            })?;
        let env = serde_json::to_string(&input.env).map_err(|error| SettingsError::Internal {
            message: error.to_string(),
        })?;
        let layout = serialize_layout(&input.layout_profile)?;
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO agents (id, name, acp_command, acp_args, env, command, \
                     update_command, layout_profile, model, reasoning_effort, active, use_proxy) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    params![
                        id,
                        input.name,
                        input.acp_command,
                        acp_args,
                        env,
                        input.command,
                        input.update_command,
                        layout.as_deref(),
                        input.model,
                        input.reasoning_effort,
                        i64::from(active),
                        i64::from(input.use_proxy),
                    ],
                )?;
                Ok(())
            })
            .map_err(map_agent_db_error)?;
        AgentsRepository::get(self, &id)?.ok_or_else(|| SettingsError::Internal {
            message: "Created agent disappeared after insert".to_string(),
        })
    }

    fn update(&self, id: &str, patch: &AgentPatch) -> SettingsResult<Option<AgentRecord>> {
        let Some(current) = AgentsRepository::get(self, id)? else {
            return Ok(None);
        };
        let name = patch.name.clone().unwrap_or(current.name);
        let acp_command = patch.acp_command.clone().unwrap_or(current.acp_command);
        let acp_args = patch.acp_args.clone().unwrap_or(current.acp_args);
        let env = patch.env.clone().unwrap_or(current.env);
        let use_proxy = patch.use_proxy.unwrap_or(current.use_proxy);
        let command = patch.command.clone().unwrap_or(current.command);
        let update_command = patch
            .update_command
            .clone()
            .unwrap_or(current.update_command);
        let layout_profile = match &patch.layout_profile {
            Some(value) => value.clone(),
            None => current.layout_profile,
        };
        let model = patch.model.clone().unwrap_or(current.model);
        let reasoning_effort = patch
            .reasoning_effort
            .clone()
            .unwrap_or(current.reasoning_effort);
        let active = patch.active.unwrap_or(current.active);
        let args_json =
            serde_json::to_string(&acp_args).map_err(|error| SettingsError::Internal {
                message: error.to_string(),
            })?;
        let env_json = serde_json::to_string(&env).map_err(|error| SettingsError::Internal {
            message: error.to_string(),
        })?;
        let layout_json = serialize_layout(&layout_profile)?;
        let changed = self
            .db
            .with_connection(|conn| {
                Ok(conn.execute(
                    "UPDATE agents SET name = ?2, acp_command = ?3, acp_args = ?4, env = ?5, \
                     command = ?6, update_command = ?7, layout_profile = ?8, model = ?9, \
                     reasoning_effort = ?10, active = ?11, use_proxy = ?12 \
                     WHERE id = ?1 AND deleted_at IS NULL",
                    params![
                        id,
                        name,
                        acp_command,
                        args_json,
                        env_json,
                        command,
                        update_command,
                        layout_json.as_deref(),
                        model,
                        reasoning_effort,
                        i64::from(active),
                        i64::from(use_proxy),
                    ],
                )?)
            })
            .map_err(map_agent_db_error)?;
        if changed == 0 {
            return Ok(None);
        }
        AgentsRepository::get(self, id)
    }

    fn soft_delete(&self, id: &str) -> SettingsResult<Option<AgentRecord>> {
        let Some(existing) = AgentsRepository::get(self, id)? else {
            return Ok(None);
        };
        let deleted_name = format!("{} [deleted:{}]", existing.name, id);
        let changed = self
            .db
            .with_connection(|conn| {
                Ok(conn.execute(
                    "UPDATE agents SET deleted_at = datetime('now'), active = 0, name = ?2 \
                     WHERE id = ?1 AND deleted_at IS NULL",
                    params![id, deleted_name],
                )?)
            })
            .map_err(SettingsError::from)?;
        if changed == 0 {
            return Ok(None);
        }
        let mut deleted = existing;
        deleted.name = deleted_name;
        deleted.active = false;
        Ok(Some(deleted))
    }

    fn pending_deletion(&self, id: &str) -> SettingsResult<Option<String>> {
        self.db
            .with_connection(|conn| {
                Ok(conn.query_row(
                    "SELECT name FROM agents WHERE id = ?1 AND deleted_at IS NOT NULL AND deletion_cleaned = 0",
                    [id],
                    |row| row.get(0),
                ).optional()?)
            })
            .map_err(SettingsError::from)
    }

    fn finish_deletion(&self, id: &str) -> SettingsResult<()> {
        self.db
            .with_connection(|conn| {
                conn.execute("UPDATE agents SET deletion_cleaned = 1 WHERE id = ?1 AND deleted_at IS NOT NULL", [id])?;
                Ok(())
            })
            .map_err(SettingsError::from)
    }

    fn seed_presets(&self, presets: &[AgentPreset]) -> SettingsResult<()> {
        let mut rows = Vec::new();
        for preset in presets {
            let Some(id) = preset.seeded_agent_id() else {
                continue;
            };
            let layout = serialize_layout(&preset.layout_profile)?;
            rows.push((
                id.to_string(),
                preset.name.clone(),
                preset.command.clone(),
                preset.update_command.clone(),
                layout,
            ));
        }
        self.db
            .with_connection(|conn| {
                for (id, name, command, update_command, layout) in rows {
                    conn.execute(
                        "INSERT OR IGNORE INTO agents \
                         (id, name, acp_command, acp_args, env, command, update_command, \
                          layout_profile, model, reasoning_effort, active, use_proxy) \
                         VALUES (?1, ?2, '', '[]', '{}', ?3, ?4, ?5, '', '', 1, 0)",
                        params![id, name, command, update_command, layout.as_deref()],
                    )?;
                }
                Ok(())
            })
            .map_err(SettingsError::from)?;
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

    fn rule(id: &str, scope: RestrictionScope) -> RestrictionRuleRecord {
        RestrictionRuleRecord {
            id: id.to_string(),
            scope,
            target_id: match scope {
                RestrictionScope::Global => None,
                RestrictionScope::Group => Some("group".to_string()),
                RestrictionScope::Project => Some("project".to_string()),
            },
            excluded: vec![],
            detached_from: None,
            kind: RestrictionRuleKind::Command,
            pattern: "rm -rf".to_string(),
            match_mode: RestrictionMatchMode::Substring,
            action: RestrictionAction::Ask,
            enabled: true,
            title: "Remove files".to_string(),
            description: "Desc".to_string(),
            created_at: String::new(),
            updated_at: String::new(),
        }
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
        repo.insert(&rule("global", RestrictionScope::Global))
            .expect("insert rule after repeated schema init");
        assert_eq!(repo.list_all().unwrap().len(), 1);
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
        let error = repo.list_all().expect_err("closed");
        assert!(matches!(error, SettingsError::Internal { .. }));
    }

    #[test]
    fn restriction_rules_round_trip_and_preserve_json_excluded() {
        let repo = repository();
        let mut record = rule("rule", RestrictionScope::Group);
        record.excluded = vec!["project".to_string(), "other".to_string()];
        record.detached_from = Some("parent".to_string());
        record.enabled = false;
        repo.insert(&record).expect("insert");
        let stored = RestrictionRulesRepository::get(&repo, "rule")
            .expect("get")
            .expect("stored rule");
        assert_eq!(stored.id, record.id);
        assert_eq!(stored.scope, record.scope);
        assert_eq!(stored.target_id, record.target_id);
        assert_eq!(stored.excluded, record.excluded);
        assert_eq!(stored.detached_from, record.detached_from);
        assert_eq!(stored.kind, record.kind);
        assert_eq!(stored.pattern, record.pattern);
        assert_eq!(stored.match_mode, record.match_mode);
        assert_eq!(stored.action, record.action);
        assert!(!stored.enabled);
        assert_eq!(stored.title, record.title);
        assert_eq!(stored.description, record.description);
        assert!(!stored.created_at.is_empty());
        assert!(!stored.updated_at.is_empty());
        assert_eq!(repo.list_all().unwrap(), vec![stored]);
    }

    #[test]
    fn restriction_rules_update_and_delete_report_missing_rows() {
        let repo = repository();
        repo.insert(&rule("rule", RestrictionScope::Global))
            .expect("insert");
        let mut stored = RestrictionRulesRepository::get(&repo, "rule")
            .unwrap()
            .unwrap();
        stored.title = "Updated".to_string();
        stored.action = RestrictionAction::Deny;
        stored.enabled = false;
        stored.excluded = vec!["project".to_string()];
        stored.updated_at.clear();
        RestrictionRulesRepository::update(&repo, &stored).expect("update");
        let updated = RestrictionRulesRepository::get(&repo, "rule")
            .unwrap()
            .unwrap();
        assert_eq!(updated.title, "Updated");
        assert_eq!(updated.action, RestrictionAction::Deny);
        assert!(!updated.enabled);
        assert_eq!(updated.excluded, vec!["project".to_string()]);
        assert!(!updated.created_at.is_empty());
        assert!(!updated.updated_at.is_empty());

        let mut missing = rule("missing", RestrictionScope::Global);
        missing.created_at = "2026-01-01 00:00:00".to_string();
        missing.updated_at = "2026-01-01 00:00:00".to_string();
        let error =
            RestrictionRulesRepository::update(&repo, &missing).expect_err("missing update");
        assert!(matches!(error, SettingsError::NotFound { .. }));
        assert!(!repo.delete("missing").expect("delete missing"));
        assert!(repo.delete("rule").expect("delete"));
        assert_eq!(
            RestrictionRulesRepository::get(&repo, "rule").unwrap(),
            None
        );
    }

    #[test]
    fn restriction_rules_insert_preserves_explicit_timestamps() {
        let repo = repository();
        let mut record = rule("rule", RestrictionScope::Global);
        record.created_at = "2026-01-01 00:00:00".to_string();
        record.updated_at = "2026-01-02 00:00:00".to_string();
        repo.insert(&record).expect("insert");
        let stored = RestrictionRulesRepository::get(&repo, "rule")
            .unwrap()
            .unwrap();
        assert_eq!(stored.created_at, "2026-01-01 00:00:00");
        assert_eq!(stored.updated_at, "2026-01-02 00:00:00");
    }

    #[test]
    fn detach_rule_is_atomic_and_rolls_back_when_parent_update_fails() {
        let repo = repository();
        let parent = rule("parent", RestrictionScope::Global);
        repo.insert(&parent).expect("insert parent");
        let mut missing_parent = parent.clone();
        missing_parent.id = "missing".to_string();
        let mut child = rule("child", RestrictionScope::Project);
        child.detached_from = Some("missing".to_string());
        let error = repo
            .detach_rule(&missing_parent, &child)
            .expect_err("missing parent must fail");
        assert!(matches!(error, SettingsError::Internal { .. }));
        assert_eq!(
            RestrictionRulesRepository::get(&repo, "child").unwrap(),
            None,
            "the child insert is rolled back with the failed parent update"
        );
        assert_eq!(
            RestrictionRulesRepository::get(&repo, "parent")
                .unwrap()
                .unwrap()
                .excluded,
            Vec::<String>::new()
        );

        let mut updated_parent = parent.clone();
        updated_parent.excluded = vec!["project".to_string()];
        updated_parent.updated_at.clear();
        child.detached_from = Some("parent".to_string());
        repo.detach_rule(&updated_parent, &child)
            .expect("successful detach");
        let stored_parent = RestrictionRulesRepository::get(&repo, "parent")
            .unwrap()
            .unwrap();
        assert_eq!(stored_parent.excluded, vec!["project".to_string()]);
        let stored_child = RestrictionRulesRepository::get(&repo, "child")
            .unwrap()
            .unwrap();
        assert_eq!(stored_child.detached_from.as_deref(), Some("parent"));
        assert_eq!(stored_child.scope, RestrictionScope::Project);
        assert!(!stored_child.created_at.is_empty());
    }
}
