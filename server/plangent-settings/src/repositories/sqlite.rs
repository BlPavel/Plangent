//! SQLite storage of the settings domain.
//!
//! All SQL and every use of `plangent_platform::db::sqlite` live in this
//! file. The DDL fixture mirrors the `app_settings`, `restriction_rules`,
//! `agents` and post-025 instruction library tables of the Node schema
//! migrations (`001-schema.ts`, `003-migrateWorkspaces.ts`,
//! `016-agent-proxy.ts`, `017-agent-deletion.ts`, `022-restriction-rules.ts`
//! and `025-library-content-sqlite.ts`), so standalone `cargo test` runs on
//! `:memory:` databases see the production shape. In the running server Node
//! owns migrations; [`init_sqlite_schema`] is only a test fixture
//! (`CREATE TABLE IF NOT EXISTS` keeps it a no-op on an already migrated
//! database).

use std::collections::BTreeMap;

use plangent_platform::db::sqlite::{SqliteDatabase, SqliteTransaction};
use plangent_platform::db::{DbError, DbResult};
use rusqlite::{params, params_from_iter, OptionalExtension, Row};

use crate::models::{
    duplicate_agent_name_error, AgentInput, AgentPatch, AgentPreset, AgentRecord, AppSetting,
    InstructionProjectInfo, LayoutProfile, LibraryItemFilter, LibraryItemRecord, LibraryItemType,
    LibraryItemWithContent, LibraryItemWriteValues, LibraryScope, RestrictionAction,
    RestrictionMatchMode, RestrictionRuleKind, RestrictionRuleRecord, RestrictionScope,
    SettingsError, SettingsResult,
};

use super::{
    AgentsRepository, InstructionsRepository, RestrictionRulesRepository, SettingsRepository,
};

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
CREATE TABLE IF NOT EXISTS library_items (
  id TEXT PRIMARY KEY,
  type TEXT NOT NULL,
  slug TEXT NOT NULL,
  title TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  scope TEXT NOT NULL DEFAULT 'global',
  project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
  frontmatter TEXT NOT NULL DEFAULT '{}',
  agent_filter TEXT NOT NULL DEFAULT '[]',
  enabled INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL DEFAULT (datetime('now')),
  updated_at TEXT NOT NULL DEFAULT (datetime('now')),
  detached_from TEXT,
  content TEXT NOT NULL DEFAULT '',
  UNIQUE(type, slug, scope, project_id)
);
CREATE TABLE IF NOT EXISTS library_item_targets (
  item_id TEXT NOT NULL REFERENCES library_items(id) ON DELETE CASCADE,
  target_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  own_only INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (item_id, target_id)
);
CREATE TABLE IF NOT EXISTS library_item_exclusions (
  item_id TEXT NOT NULL REFERENCES library_items(id) ON DELETE CASCADE,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  PRIMARY KEY (item_id, project_id)
);
CREATE TABLE IF NOT EXISTS library_overrides (
  item_id TEXT NOT NULL REFERENCES library_items(id) ON DELETE CASCADE,
  agent_type TEXT NOT NULL,
  file_path TEXT NOT NULL,
  content TEXT NOT NULL DEFAULT '',
  PRIMARY KEY (item_id, agent_type)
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

fn read_setting_conn(conn: &rusqlite::Connection, key: &str) -> SettingsResult<Option<AppSetting>> {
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
}

fn write_setting_conn(conn: &rusqlite::Connection, key: &str, value: &str) -> SettingsResult<()> {
    conn.execute(
        "INSERT INTO app_settings (key, value, updated_at) VALUES (?1, ?2, datetime('now')) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![key, value],
    )?;
    Ok(())
}

fn delete_setting_conn(conn: &rusqlite::Connection, key: &str) -> SettingsResult<bool> {
    let changed = conn.execute("DELETE FROM app_settings WHERE key = ?1", params![key])?;
    Ok(changed > 0)
}

impl SettingsRepository for SqliteSettingsRepository {
    fn read(&self, key: &str) -> SettingsResult<Option<AppSetting>> {
        self.db
            .with_connection(|conn| Ok(read_setting_conn(conn, key)))?
    }

    fn write(&self, key: &str, value: &str) -> SettingsResult<()> {
        self.db
            .with_connection(|conn| Ok(write_setting_conn(conn, key, value)))??;
        Ok(())
    }

    fn delete(&self, key: &str) -> SettingsResult<bool> {
        self.db
            .with_connection(|conn| Ok(delete_setting_conn(conn, key)))?
    }

    fn read_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        key: &str,
    ) -> SettingsResult<Option<AppSetting>> {
        read_setting_conn(tx.conn(), key)
    }

    fn write_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        key: &str,
        value: &str,
    ) -> SettingsResult<()> {
        write_setting_conn(tx.conn(), key, value)
    }

    fn delete_in_tx(&self, tx: &SqliteTransaction<'_>, key: &str) -> SettingsResult<bool> {
        delete_setting_conn(tx.conn(), key)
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

fn list_agent_records_conn(
    conn: &rusqlite::Connection,
    active_only: bool,
) -> SettingsResult<Vec<AgentRecord>> {
    let filter = if active_only { " AND active = 1" } else { "" };
    let sql = format!(
        "SELECT {AGENT_COLUMNS} FROM agents WHERE deleted_at IS NULL{filter} \
         ORDER BY created_at ASC, rowid ASC"
    );
    let rows = collect_raw_agents(conn, &sql).map_err(SettingsError::from)?;
    rows.into_iter().map(RawAgent::into_record).collect()
}

fn list_all_agent_records_conn(conn: &rusqlite::Connection) -> SettingsResult<Vec<AgentRecord>> {
    let sql = format!("SELECT {AGENT_COLUMNS} FROM agents ORDER BY created_at ASC, rowid ASC");
    let rows = collect_raw_agents(conn, &sql).map_err(SettingsError::from)?;
    rows.into_iter().map(RawAgent::into_record).collect()
}

fn get_agent_record_conn(
    conn: &rusqlite::Connection,
    id: &str,
) -> SettingsResult<Option<AgentRecord>> {
    let raw = conn
        .query_row(
            &format!("SELECT {AGENT_COLUMNS} FROM agents WHERE id = ?1 AND deleted_at IS NULL"),
            params![id],
            RawAgent::from_row,
        )
        .optional()
        .map_err(SettingsError::from)?;
    raw.map(RawAgent::into_record).transpose()
}

fn update_agent_record_conn(
    conn: &rusqlite::Connection,
    id: &str,
    patch: &AgentPatch,
) -> SettingsResult<Option<AgentRecord>> {
    let Some(current) = get_agent_record_conn(conn, id)? else {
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
    let args_json = serde_json::to_string(&acp_args).map_err(|error| SettingsError::Internal {
        message: error.to_string(),
    })?;
    let env_json = serde_json::to_string(&env).map_err(|error| SettingsError::Internal {
        message: error.to_string(),
    })?;
    let layout_json = serialize_layout(&layout_profile)?;
    let changed = conn
        .execute(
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
        )
        .map_err(|error| map_agent_db_error(DbError::from(error)))?;
    if changed == 0 {
        return Ok(None);
    }
    get_agent_record_conn(conn, id)
}

impl AgentsRepository for SqliteSettingsRepository {
    fn list(&self, active_only: bool) -> SettingsResult<Vec<AgentRecord>> {
        self.db
            .with_connection(|conn| Ok(list_agent_records_conn(conn, active_only)))?
    }

    fn list_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        active_only: bool,
    ) -> SettingsResult<Vec<AgentRecord>> {
        list_agent_records_conn(tx.conn(), active_only)
    }

    fn list_all_including_deleted(&self) -> SettingsResult<Vec<AgentRecord>> {
        self.db
            .with_connection(|conn| Ok(list_all_agent_records_conn(conn)))?
    }

    fn list_all_including_deleted_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
    ) -> SettingsResult<Vec<AgentRecord>> {
        list_all_agent_records_conn(tx.conn())
    }

    fn get(&self, id: &str) -> SettingsResult<Option<AgentRecord>> {
        self.db
            .with_connection(|conn| Ok(get_agent_record_conn(conn, id)))?
    }

    fn get_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
    ) -> SettingsResult<Option<AgentRecord>> {
        get_agent_record_conn(tx.conn(), id)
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
        self.db
            .with_connection(|conn| Ok(update_agent_record_conn(conn, id, patch)))?
    }

    fn update_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
        patch: &AgentPatch,
    ) -> SettingsResult<Option<AgentRecord>> {
        update_agent_record_conn(tx.conn(), id, patch)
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

const LIBRARY_ITEM_COLUMNS: &str = "id, type, slug, title, description, scope, project_id, \
                                    frontmatter, agent_filter, enabled, created_at, updated_at, \
                                    detached_from, content";
const LIBRARY_ITEM_METADATA_COLUMNS: &str = "id, type, slug, title, description, scope, \
                                    project_id, frontmatter, agent_filter, enabled, created_at, \
                                    updated_at, detached_from, '' AS content";

struct RawLibraryItem {
    id: String,
    kind: String,
    slug: String,
    title: String,
    description: String,
    scope: String,
    project_id: Option<String>,
    frontmatter: String,
    agent_filter: String,
    enabled: i64,
    created_at: String,
    updated_at: String,
    detached_from: Option<String>,
    content: String,
}

impl RawLibraryItem {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            kind: row.get("type")?,
            slug: row.get("slug")?,
            title: row.get("title")?,
            description: row.get("description")?,
            scope: row.get("scope")?,
            project_id: row.get("project_id")?,
            frontmatter: row.get("frontmatter")?,
            agent_filter: row.get("agent_filter")?,
            enabled: row.get("enabled")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
            detached_from: row.get("detached_from")?,
            content: row.get("content")?,
        })
    }

    fn into_record(self, conn: &rusqlite::Connection) -> SettingsResult<LibraryItemRecord> {
        let item_type =
            LibraryItemType::parse(&self.kind).ok_or_else(|| SettingsError::Internal {
                message: format!("Invalid type value in library_items: {}", self.kind),
            })?;
        let scope = LibraryScope::parse(&self.scope).ok_or_else(|| SettingsError::Internal {
            message: format!("Invalid scope value in library_items: {}", self.scope),
        })?;
        let frontmatter: serde_json::Value = if self.frontmatter.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(&self.frontmatter).map_err(|error| SettingsError::Internal {
                message: format!("Invalid frontmatter value in library_items: {error}"),
            })?
        };
        let agent_filter: Vec<String> = if self.agent_filter.trim().is_empty() {
            Vec::new()
        } else {
            serde_json::from_str(&self.agent_filter).map_err(|error| SettingsError::Internal {
                message: format!("Invalid agent_filter value in library_items: {error}"),
            })?
        };
        let mut target_statement = conn.prepare(
            "SELECT target_id, own_only FROM library_item_targets WHERE item_id = ?1 ORDER BY rowid",
        )?;
        let target_rows = target_statement.query_map([&self.id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut targets = Vec::new();
        let mut own_only = Vec::new();
        for row in target_rows {
            let (target, own) = row?;
            if own != 0 {
                own_only.push(target.clone());
            }
            targets.push(target);
        }
        let mut exclusion_statement = conn.prepare(
            "SELECT project_id FROM library_item_exclusions WHERE item_id = ?1 ORDER BY rowid",
        )?;
        let exclusion_rows =
            exclusion_statement.query_map([&self.id], |row| row.get::<_, String>(0))?;
        let mut excluded = Vec::new();
        for row in exclusion_rows {
            excluded.push(row?);
        }
        Ok(LibraryItemRecord {
            id: self.id,
            item_type,
            slug: self.slug,
            title: self.title,
            description: self.description,
            scope,
            project_id: self.project_id,
            targets,
            own_only,
            excluded,
            detached_from: self.detached_from,
            frontmatter,
            agent_filter,
            enabled: self.enabled != 0,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

fn query_raw_library_items(
    conn: &rusqlite::Connection,
    filter: &LibraryItemFilter,
) -> SettingsResult<Vec<RawLibraryItem>> {
    query_raw_library_items_columns(conn, filter, LIBRARY_ITEM_COLUMNS)
}

fn query_raw_library_items_metadata(
    conn: &rusqlite::Connection,
    filter: &LibraryItemFilter,
) -> SettingsResult<Vec<RawLibraryItem>> {
    query_raw_library_items_columns(conn, filter, LIBRARY_ITEM_METADATA_COLUMNS)
}

fn library_item_records_from_raws(
    conn: &rusqlite::Connection,
    raws: Vec<RawLibraryItem>,
) -> SettingsResult<Vec<LibraryItemRecord>> {
    let mut items = Vec::with_capacity(raws.len());
    for raw in raws {
        items.push(raw.into_record(conn)?);
    }
    Ok(items)
}

fn query_raw_library_items_columns(
    conn: &rusqlite::Connection,
    filter: &LibraryItemFilter,
    columns: &str,
) -> SettingsResult<Vec<RawLibraryItem>> {
    let mut conditions: Vec<&str> = Vec::new();
    let mut params_values: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(item_type) = filter.item_type {
        conditions.push("type = ?");
        params_values.push(rusqlite::types::Value::Text(item_type.as_str().to_string()));
    }
    if let Some(scope) = filter.scope {
        conditions.push("scope = ?");
        params_values.push(rusqlite::types::Value::Text(scope.as_str().to_string()));
    }
    if let Some(project_id) = &filter.project_id {
        if project_id.is_empty() {
            conditions.push("scope = 'global'");
        } else {
            conditions.push(
                "scope = 'project' AND id IN \
                 (SELECT item_id FROM library_item_targets WHERE target_id = ?)",
            );
            params_values.push(rusqlite::types::Value::Text(project_id.clone()));
        }
    }
    if filter.enabled_only {
        conditions.push("enabled = 1");
    }
    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };
    let sql = format!(
        "SELECT {columns} FROM library_items {where_clause} \
         ORDER BY created_at ASC, id ASC"
    );
    let mut statement = conn.prepare(&sql)?;
    let mapped = statement.query_map(
        params_from_iter(params_values.iter()),
        RawLibraryItem::from_row,
    )?;
    let mut rows = Vec::new();
    for row in mapped {
        rows.push(row?);
    }
    Ok(rows)
}

fn load_overrides(
    conn: &rusqlite::Connection,
    item_id: &str,
) -> SettingsResult<BTreeMap<String, String>> {
    let mut statement = conn.prepare(
        "SELECT agent_type, content FROM library_overrides WHERE item_id = ?1 ORDER BY agent_type",
    )?;
    let rows = statement.query_map([item_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut overrides = BTreeMap::new();
    for row in rows {
        let (agent_type, content) = row?;
        overrides.insert(agent_type, content);
    }
    Ok(overrides)
}

fn load_library_item_with_content_conn(
    conn: &rusqlite::Connection,
    id: &str,
) -> SettingsResult<Option<LibraryItemWithContent>> {
    let raw = conn
        .query_row(
            &format!("SELECT {LIBRARY_ITEM_COLUMNS} FROM library_items WHERE id = ?1"),
            params![id],
            RawLibraryItem::from_row,
        )
        .optional()?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let content = raw.content.clone();
    let record = raw.into_record(conn)?;
    let overrides = load_overrides(conn, &record.id)?;
    Ok(Some(LibraryItemWithContent {
        item: record,
        content,
        overrides,
    }))
}

fn list_library_items_with_content_conn(
    conn: &rusqlite::Connection,
    filter: &LibraryItemFilter,
) -> SettingsResult<Vec<LibraryItemWithContent>> {
    let raws = query_raw_library_items(conn, filter)?;
    let mut items = Vec::with_capacity(raws.len());
    for raw in raws {
        let content = raw.content.clone();
        let record = raw.into_record(conn)?;
        let overrides = load_overrides(conn, &record.id)?;
        items.push(LibraryItemWithContent {
            item: record,
            content,
            overrides,
        });
    }
    Ok(items)
}

fn replace_library_targets(
    conn: &rusqlite::Connection,
    item_id: &str,
    scope: LibraryScope,
    targets: &[String],
    own_only: &[String],
) -> SettingsResult<()> {
    conn.execute(
        "DELETE FROM library_item_targets WHERE item_id = ?1",
        params![item_id],
    )?;
    if scope != LibraryScope::Project {
        return Ok(());
    }
    for target in targets {
        let own = own_only.iter().any(|id| id == target);
        conn.execute(
            "INSERT OR IGNORE INTO library_item_targets (item_id, target_id, own_only) \
             VALUES (?1, ?2, ?3)",
            params![item_id, target, i64::from(own)],
        )?;
    }
    Ok(())
}

impl InstructionsRepository for SqliteSettingsRepository {
    fn list_library_items(
        &self,
        filter: &LibraryItemFilter,
    ) -> SettingsResult<Vec<LibraryItemRecord>> {
        self.db.with_connection(|conn| {
            Ok((|| {
                let raws = query_raw_library_items_metadata(conn, filter)?;
                library_item_records_from_raws(conn, raws)
            })())
        })?
    }

    fn list_library_items_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        filter: &LibraryItemFilter,
    ) -> SettingsResult<Vec<LibraryItemRecord>> {
        library_item_records_from_raws(
            tx.conn(),
            query_raw_library_items_metadata(tx.conn(), filter)?,
        )
    }

    fn list_library_items_with_content(
        &self,
        filter: &LibraryItemFilter,
    ) -> SettingsResult<Vec<LibraryItemWithContent>> {
        self.db
            .with_connection(|conn| Ok(list_library_items_with_content_conn(conn, filter)))?
    }

    fn get_library_item(&self, id: &str) -> SettingsResult<Option<LibraryItemWithContent>> {
        self.db
            .with_connection(|conn| Ok(load_library_item_with_content_conn(conn, id)))?
    }

    fn get_library_item_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
    ) -> SettingsResult<Option<LibraryItemWithContent>> {
        load_library_item_with_content_conn(tx.conn(), id)
    }

    fn list_library_items_with_content_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        filter: &LibraryItemFilter,
    ) -> SettingsResult<Vec<LibraryItemWithContent>> {
        list_library_items_with_content_conn(tx.conn(), filter)
    }

    fn project_info_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
    ) -> SettingsResult<Option<InstructionProjectInfo>> {
        let raw = tx
            .conn()
            .query_row(
                "SELECT id, name, kind, group_id, git_settings FROM projects WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((id, name, kind, group_id, git_settings_raw)) = raw else {
            return Ok(None);
        };
        let kind = kind
            .parse::<plangent_projects::models::ProjectKind>()
            .map_err(|message| SettingsError::Internal { message })?;
        let git_settings: serde_json::Value = if git_settings_raw.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(&git_settings_raw).map_err(|error| SettingsError::Internal {
                message: format!("Invalid git_settings value in projects: {error}"),
            })?
        };
        Ok(Some(InstructionProjectInfo {
            id,
            name,
            kind,
            group_id,
            git_settings,
        }))
    }

    fn insert_library_item_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        values: &LibraryItemWriteValues,
    ) -> SettingsResult<LibraryItemWithContent> {
        let conn = tx.conn();
        let frontmatter = serde_json::to_string(&values.frontmatter).map_err(|error| {
            SettingsError::Internal {
                message: error.to_string(),
            }
        })?;
        let agent_filter = serde_json::to_string(&values.agent_filter).map_err(|error| {
            SettingsError::Internal {
                message: error.to_string(),
            }
        })?;
        conn.execute(
            "INSERT INTO library_items (id, type, slug, title, description, scope, project_id, \
             frontmatter, agent_filter, enabled, detached_from, content) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, ?9, ?10, ?11)",
            params![
                &values.id,
                values.item_type.as_str(),
                &values.slug,
                &values.title,
                &values.description,
                values.scope.as_str(),
                &frontmatter,
                &agent_filter,
                i64::from(values.enabled),
                &values.detached_from,
                &values.content,
            ],
        )?;
        replace_library_targets(
            conn,
            &values.id,
            values.scope,
            &values.targets,
            &values.own_only,
        )?;
        load_library_item_with_content_conn(conn, &values.id)?.ok_or_else(|| {
            SettingsError::Internal {
                message: "Created library item disappeared after insert".to_string(),
            }
        })
    }

    fn update_library_item_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        values: &LibraryItemWriteValues,
    ) -> SettingsResult<LibraryItemWithContent> {
        let conn = tx.conn();
        let frontmatter = serde_json::to_string(&values.frontmatter).map_err(|error| {
            SettingsError::Internal {
                message: error.to_string(),
            }
        })?;
        let agent_filter = serde_json::to_string(&values.agent_filter).map_err(|error| {
            SettingsError::Internal {
                message: error.to_string(),
            }
        })?;
        let changed = conn.execute(
            "UPDATE library_items SET type = ?2, slug = ?3, title = ?4, description = ?5, \
             scope = ?6, frontmatter = ?7, agent_filter = ?8, enabled = ?9, detached_from = ?10, \
             content = ?11, updated_at = datetime('now') WHERE id = ?1",
            params![
                &values.id,
                values.item_type.as_str(),
                &values.slug,
                &values.title,
                &values.description,
                values.scope.as_str(),
                &frontmatter,
                &agent_filter,
                i64::from(values.enabled),
                &values.detached_from,
                &values.content,
            ],
        )?;
        if changed == 0 {
            return Err(SettingsError::NotFound {
                message: "Not found".to_string(),
            });
        }
        replace_library_targets(
            conn,
            &values.id,
            values.scope,
            &values.targets,
            &values.own_only,
        )?;
        load_library_item_with_content_conn(conn, &values.id)?.ok_or_else(|| {
            SettingsError::Internal {
                message: "Updated library item disappeared after update".to_string(),
            }
        })
    }

    fn delete_library_item_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        id: &str,
    ) -> SettingsResult<bool> {
        let conn = tx.conn();
        conn.execute(
            "DELETE FROM library_item_targets WHERE item_id = ?1",
            params![id],
        )?;
        conn.execute(
            "DELETE FROM library_item_exclusions WHERE item_id = ?1",
            params![id],
        )?;
        conn.execute(
            "DELETE FROM library_overrides WHERE item_id = ?1",
            params![id],
        )?;
        let changed = conn.execute("DELETE FROM library_items WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    fn set_library_excluded_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        item_id: &str,
        project_id: &str,
        excluded: bool,
    ) -> SettingsResult<()> {
        let conn = tx.conn();
        if excluded {
            conn.execute(
                "INSERT OR IGNORE INTO library_item_exclusions (item_id, project_id) \
                 VALUES (?1, ?2)",
                params![item_id, project_id],
            )?;
            conn.execute(
                "DELETE FROM library_item_targets WHERE item_id = ?1 AND target_id = ?2",
                params![item_id, project_id],
            )?;
        } else {
            conn.execute(
                "DELETE FROM library_item_exclusions WHERE item_id = ?1 AND project_id = ?2",
                params![item_id, project_id],
            )?;
        }
        Ok(())
    }

    fn set_library_override_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        item_id: &str,
        agent_type: &str,
        content: Option<&str>,
    ) -> SettingsResult<LibraryItemWithContent> {
        let conn = tx.conn();
        if let Some(content) = content {
            conn.execute(
                "INSERT INTO library_overrides (item_id, agent_type, file_path, content) \
                 VALUES (?1, ?2, '', ?3) \
                 ON CONFLICT(item_id, agent_type) DO UPDATE SET content = excluded.content",
                params![item_id, agent_type, content],
            )?;
        } else {
            conn.execute(
                "DELETE FROM library_overrides WHERE item_id = ?1 AND agent_type = ?2",
                params![item_id, agent_type],
            )?;
        }
        load_library_item_with_content_conn(conn, item_id)?.ok_or_else(|| SettingsError::NotFound {
            message: "Not found".to_string(),
        })
    }

    fn copy_library_overrides_in_tx(
        &self,
        tx: &mut SqliteTransaction<'_>,
        from_id: &str,
        to_id: &str,
    ) -> SettingsResult<Vec<String>> {
        let conn = tx.conn();
        let rows = {
            let mut statement = conn.prepare(
                "SELECT agent_type, content FROM library_overrides \
                 WHERE item_id = ?1 ORDER BY agent_type",
            )?;
            let mapped = statement.query_map(params![from_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut rows = Vec::new();
            for row in mapped {
                rows.push(row?);
            }
            rows
        };
        let mut copied = Vec::with_capacity(rows.len());
        for (agent_type, content) in rows {
            conn.execute(
                "INSERT INTO library_overrides (item_id, agent_type, file_path, content) \
                 VALUES (?1, ?2, '', ?3) \
                 ON CONFLICT(item_id, agent_type) DO UPDATE SET content = excluded.content",
                params![to_id, &agent_type, &content],
            )?;
            copied.push(agent_type);
        }
        Ok(copied)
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
        assert!(!RestrictionRulesRepository::delete(&repo, "missing").expect("delete missing"));
        assert!(RestrictionRulesRepository::delete(&repo, "rule").expect("delete"));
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
