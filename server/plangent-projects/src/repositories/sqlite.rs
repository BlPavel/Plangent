//! SQLite storage of the projects domain.
//!
//! Every SQL statement and every use of `plangent_platform::db::sqlite` lives
//! in this file. The DDL fixture mirrors the `projects` table of the Node
//! migration chain (`001-schema.ts`, `003-migrateWorkspaces.ts` and
//! `006-migrateIntegrations.ts`), so standalone `cargo test` runs on
//! `:memory:` databases see the production shape. In the running server Node
//! owns migrations; [`init_sqlite_schema`] is only a test fixture
//! (`CREATE TABLE IF NOT EXISTS` keeps it a no-op on a migrated database).

use plangent_platform::db::sqlite::{SqliteDatabase, SqliteTransaction};
use plangent_platform::db::{DbError, DbResult};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::Value;

use crate::models::{
    GroupRepoLink, GroupRepoLinkCopyRule, Project, ProjectError, ProjectKind, ProjectsResult,
    SourceType,
};

use super::{
    NewGroupRepoLink, NewProjectRecord, ProjectsRepository, UpdateGroupRepoLinkRecord,
    UpdateProjectRecord,
};

/// Minimal DDL of the `projects` table, mirroring the Node migrations.
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS projects (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  repo_path TEXT NOT NULL,
  default_agent_id TEXT,
  config TEXT NOT NULL DEFAULT '{}',
  hide_from_git INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL DEFAULT (datetime('now')),
  kind TEXT NOT NULL DEFAULT 'project',
  key TEXT,
  group_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
  icon TEXT NOT NULL DEFAULT '',
  description TEXT NOT NULL DEFAULT '',
  clone_url TEXT NOT NULL DEFAULT '',
  host_project_path TEXT NOT NULL DEFAULT '',
  git_settings TEXT NOT NULL DEFAULT '{}',
  source_type TEXT NOT NULL DEFAULT 'folder',
  connection_id TEXT,
  docs_config TEXT NOT NULL DEFAULT '{}',
  docs_selection TEXT NOT NULL DEFAULT '[]',
  sync_status TEXT NOT NULL DEFAULT 'idle',
  last_sync_at TEXT,
  sync_stats TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS projects_group ON projects(group_id);
CREATE INDEX IF NOT EXISTS projects_connection ON projects(connection_id);
CREATE TABLE IF NOT EXISTS group_repo_links (
  id TEXT PRIMARY KEY,
  group_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  upstream_project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  target_project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  position INTEGER NOT NULL DEFAULT 0,
  copy_files_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(copy_files_json)),
  after_complete TEXT NOT NULL DEFAULT '',
  before_start TEXT NOT NULL DEFAULT '',
  before_finish TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
  UNIQUE(group_id, upstream_project_id, target_project_id)
);
CREATE INDEX IF NOT EXISTS group_repo_links_group_position
  ON group_repo_links(group_id, position, created_at);
";

/// Applies the minimal DDL of `projects` for standalone tests. Idempotent;
/// never migrates existing data.
pub fn init_sqlite_schema(db: &SqliteDatabase) -> ProjectsResult<()> {
    db.with_connection(|conn| {
        conn.execute_batch(SCHEMA)?;
        Ok(())
    })?;
    Ok(())
}

/// SQLite implementation of the `projects` storage contract.
#[derive(Debug, Clone)]
pub struct SqliteProjectsRepository {
    db: SqliteDatabase,
}

impl SqliteProjectsRepository {
    /// Wraps an open database (already migrated, or initialized with
    /// [`init_sqlite_schema`] in tests).
    pub fn new(db: SqliteDatabase) -> Self {
        Self { db }
    }

    /// The shared connection, for the composition level that owns both this
    /// repository and the migrations.
    pub fn database(&self) -> &SqliteDatabase {
        &self.db
    }

    fn list_raw(&self, kind: Option<ProjectKind>) -> ProjectsResult<Vec<RawProject>> {
        self.db
            .with_connection(|conn| list_projects_conn(conn, kind))
            .map_err(ProjectError::from)
    }

    fn get_raw(&self, id: &str) -> ProjectsResult<Option<RawProject>> {
        self.db
            .with_connection(|conn| get_project_conn(conn, id))
            .map_err(ProjectError::from)
    }
}

impl ProjectsRepository for SqliteProjectsRepository {
    fn list(&self, kind: Option<ProjectKind>) -> ProjectsResult<Vec<Project>> {
        self.list_raw(kind)?
            .into_iter()
            .map(Project::try_from)
            .collect()
    }

    fn get(&self, id: &str) -> ProjectsResult<Option<Project>> {
        self.get_raw(id)?.map(Project::try_from).transpose()
    }

    fn list_in_tx(&self, tx: &SqliteTransaction<'_>) -> ProjectsResult<Vec<Project>> {
        let raw = list_projects_conn(tx.conn(), None).map_err(ProjectError::from)?;
        raw.into_iter().map(Project::try_from).collect()
    }

    fn get_in_tx(&self, tx: &SqliteTransaction<'_>, id: &str) -> ProjectsResult<Option<Project>> {
        get_project_conn(tx.conn(), id)
            .map_err(ProjectError::from)?
            .map(Project::try_from)
            .transpose()
    }

    fn get_by_key(&self, key: &str) -> ProjectsResult<Option<Project>> {
        let raw = self
            .db
            .with_connection(|conn| get_project_by_key_conn(conn, key))
            .map_err(ProjectError::from)?;
        raw.map(Project::try_from).transpose()
    }

    fn get_by_key_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        key: &str,
    ) -> ProjectsResult<Option<Project>> {
        get_project_by_key_conn(tx.conn(), key)
            .map_err(ProjectError::from)?
            .map(Project::try_from)
            .transpose()
    }

    fn group_members(&self, group_id: &str) -> ProjectsResult<Vec<Project>> {
        let rows = self
            .db
            .with_connection(|conn| {
                let mut statement = conn.prepare(
                    "SELECT * FROM projects WHERE group_id = ?1 AND kind = 'project' \
                     ORDER BY name COLLATE NOCASE",
                )?;
                let mapped = statement.query_map(params![group_id], RawProject::from_row)?;
                let mut rows = Vec::new();
                for row in mapped {
                    rows.push(row?);
                }
                Ok(rows)
            })
            .map_err(ProjectError::from)?;
        rows.into_iter().map(Project::try_from).collect()
    }

    fn insert(&self, record: &NewProjectRecord) -> ProjectsResult<()> {
        self.db
            .with_connection(|conn| insert_project_conn(conn, record))
            .map_err(ProjectError::from)
    }

    fn insert_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        record: &NewProjectRecord,
    ) -> ProjectsResult<()> {
        insert_project_conn(tx.conn(), record).map_err(ProjectError::from)
    }

    fn update(&self, id: &str, record: &UpdateProjectRecord) -> ProjectsResult<()> {
        self.db
            .with_connection(|conn| update_project_conn(conn, id, record))
            .map_err(ProjectError::from)
    }

    fn update_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
        record: &UpdateProjectRecord,
    ) -> ProjectsResult<()> {
        update_project_conn(tx.conn(), id, record).map_err(ProjectError::from)
    }

    fn with_write_transaction(
        &self,
        work: &mut dyn FnMut(&mut SqliteTransaction<'_>) -> ProjectsResult<()>,
    ) -> ProjectsResult<()> {
        let mut work_error: Option<ProjectError> = None;
        let result = self.db.in_transaction(|tx| match work(tx) {
            Ok(()) => Ok(()),
            Err(error) => {
                let message = error.to_string();
                work_error = Some(error);
                Err(plangent_platform::db::DbError::Query { message })
            }
        });
        match result {
            Ok(()) => Ok(()),
            Err(database_error) => Err(work_error.unwrap_or_else(|| database_error.into())),
        }
    }

    fn delete(&self, id: &str) -> ProjectsResult<bool> {
        let changed = self
            .db
            .with_connection(|conn| {
                Ok(conn.execute("DELETE FROM projects WHERE id = ?1", params![id])?)
            })
            .map_err(ProjectError::from)?;
        Ok(changed > 0)
    }

    fn is_connection_in_use(&self, connection_id: &str) -> ProjectsResult<bool> {
        self.db
            .with_connection(|conn| connection_in_use_conn(conn, connection_id))
            .map_err(ProjectError::from)
    }

    fn is_connection_in_use_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        connection_id: &str,
    ) -> ProjectsResult<bool> {
        connection_in_use_conn(tx.conn(), connection_id).map_err(ProjectError::from)
    }

    fn clear_default_agent(&self, agent_id: &str) -> ProjectsResult<()> {
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "UPDATE projects SET default_agent_id = NULL WHERE default_agent_id = ?1",
                    params![agent_id],
                )?;
                Ok(())
            })
            .map_err(ProjectError::from)?;
        Ok(())
    }

    fn list_group_repo_links(&self, group_id: &str) -> ProjectsResult<Vec<GroupRepoLink>> {
        let links = self
            .db
            .with_connection(|conn| list_group_repo_links_conn(conn, group_id))
            .map_err(ProjectError::from)?;
        links.into_iter().map(GroupRepoLink::try_from).collect()
    }

    fn list_group_repo_links_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        group_id: &str,
    ) -> ProjectsResult<Vec<GroupRepoLink>> {
        let links = list_group_repo_links_conn(tx.conn(), group_id).map_err(ProjectError::from)?;
        links.into_iter().map(GroupRepoLink::try_from).collect()
    }

    fn get_group_repo_link(&self, id: &str) -> ProjectsResult<Option<GroupRepoLink>> {
        let raw = self
            .db
            .with_connection(|conn| get_group_repo_link_conn(conn, id))
            .map_err(ProjectError::from)?;
        raw.map(GroupRepoLink::try_from).transpose()
    }

    fn get_group_repo_link_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
    ) -> ProjectsResult<Option<GroupRepoLink>> {
        let raw = get_group_repo_link_conn(tx.conn(), id).map_err(ProjectError::from)?;
        raw.map(GroupRepoLink::try_from).transpose()
    }

    fn insert_group_repo_link_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        record: &NewGroupRepoLink,
    ) -> ProjectsResult<GroupRepoLink> {
        insert_group_repo_link_conn(tx.conn(), record)
    }

    fn update_group_repo_link_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
        record: &UpdateGroupRepoLinkRecord,
    ) -> ProjectsResult<Option<GroupRepoLink>> {
        update_group_repo_link_conn(tx.conn(), id, record)
    }

    fn delete_group_repo_link_in_tx(
        &self,
        tx: &SqliteTransaction<'_>,
        id: &str,
    ) -> ProjectsResult<bool> {
        let changed = tx
            .conn()
            .execute("DELETE FROM group_repo_links WHERE id = ?1", params![id])
            .map_err(|error| ProjectError::from(DbError::from(error)))?;
        Ok(changed > 0)
    }
}

fn list_projects_conn(conn: &Connection, kind: Option<ProjectKind>) -> DbResult<Vec<RawProject>> {
    let mut rows = Vec::new();
    match kind {
        Some(kind) => {
            let mut statement = conn
                .prepare("SELECT * FROM projects WHERE kind = ?1 ORDER BY name COLLATE NOCASE")?;
            let mapped = statement.query_map(params![kind.as_str()], RawProject::from_row)?;
            for row in mapped {
                rows.push(row?);
            }
        }
        None => {
            let mut statement =
                conn.prepare("SELECT * FROM projects ORDER BY name COLLATE NOCASE")?;
            let mapped = statement.query_map([], RawProject::from_row)?;
            for row in mapped {
                rows.push(row?);
            }
        }
    }
    Ok(rows)
}

fn get_project_conn(conn: &Connection, id: &str) -> DbResult<Option<RawProject>> {
    Ok(conn
        .query_row(
            "SELECT * FROM projects WHERE id = ?1",
            params![id],
            RawProject::from_row,
        )
        .optional()?)
}

fn get_project_by_key_conn(conn: &Connection, key: &str) -> DbResult<Option<RawProject>> {
    Ok(conn
        .query_row(
            "SELECT * FROM projects WHERE key = ?1 AND kind <> 'group'",
            params![key],
            RawProject::from_row,
        )
        .optional()?)
}

fn insert_project_conn(conn: &Connection, record: &NewProjectRecord) -> DbResult<()> {
    let config = encode_json_db(&record.config)?;
    let git_settings = encode_json_db(&record.git_settings)?;
    let docs_config = encode_json_db(&record.docs_config)?;
    let docs_selection =
        serde_json::to_string(&record.docs_selection).map_err(|error| DbError::Query {
            message: error.to_string(),
        })?;
    conn.execute(
        "INSERT INTO projects (id, kind, name, key, repo_path, group_id, icon, description, \
         default_agent_id, config, hide_from_git, clone_url, host_project_path, git_settings, \
         source_type, connection_id, docs_config, docs_selection) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        params![
            record.id,
            record.kind.as_str(),
            record.name,
            record.key,
            record.repo_path,
            record.group_id,
            record.icon,
            record.description,
            record.default_agent_id,
            config,
            i64::from(record.hide_from_git),
            record.clone_url,
            record.host_project_path,
            git_settings,
            record.source_type.as_str(),
            record.connection_id,
            docs_config,
            docs_selection,
        ],
    )?;
    Ok(())
}

fn update_project_conn(conn: &Connection, id: &str, record: &UpdateProjectRecord) -> DbResult<()> {
    let config = encode_json_db(&record.config)?;
    let git_settings = encode_json_db(&record.git_settings)?;
    let docs_config = encode_json_db(&record.docs_config)?;
    let docs_selection =
        serde_json::to_string(&record.docs_selection).map_err(|error| DbError::Query {
            message: error.to_string(),
        })?;
    conn.execute(
        "UPDATE projects SET name = ?1, key = ?2, repo_path = ?3, group_id = ?4, icon = ?5, \
         description = ?6, default_agent_id = ?7, config = ?8, hide_from_git = ?9, \
         clone_url = ?10, host_project_path = ?11, git_settings = ?12, source_type = ?13, \
         connection_id = ?14, docs_config = ?15, docs_selection = ?16 WHERE id = ?17",
        params![
            record.name,
            record.key,
            record.repo_path,
            record.group_id,
            record.icon,
            record.description,
            record.default_agent_id,
            config,
            i64::from(record.hide_from_git),
            record.clone_url,
            record.host_project_path,
            git_settings,
            record.source_type.as_str(),
            record.connection_id,
            docs_config,
            docs_selection,
            id,
        ],
    )?;
    Ok(())
}

fn connection_in_use_conn(conn: &Connection, connection_id: &str) -> DbResult<bool> {
    let found: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM projects WHERE connection_id = ?1)",
        params![connection_id],
        |row| row.get(0),
    )?;
    Ok(found != 0)
}

/// Raw row fields exactly as SQLite stores them.
struct RawProject {
    id: String,
    kind: String,
    name: String,
    key: Option<String>,
    repo_path: String,
    group_id: Option<String>,
    icon: String,
    description: String,
    default_agent_id: Option<String>,
    config: String,
    hide_from_git: i64,
    clone_url: String,
    host_project_path: String,
    git_settings: String,
    source_type: String,
    connection_id: Option<String>,
    docs_config: String,
    docs_selection: String,
    sync_status: String,
    last_sync_at: Option<String>,
    sync_stats: String,
    created_at: String,
}

impl RawProject {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            kind: row.get("kind")?,
            name: row.get("name")?,
            key: row.get("key")?,
            repo_path: row.get("repo_path")?,
            group_id: row.get("group_id")?,
            icon: row.get("icon")?,
            description: row.get("description")?,
            default_agent_id: row.get("default_agent_id")?,
            config: row.get("config")?,
            hide_from_git: row.get("hide_from_git")?,
            clone_url: row.get("clone_url")?,
            host_project_path: row.get("host_project_path")?,
            git_settings: row.get("git_settings")?,
            source_type: row.get("source_type")?,
            connection_id: row.get("connection_id")?,
            docs_config: row.get("docs_config")?,
            docs_selection: row.get("docs_selection")?,
            sync_status: row.get("sync_status")?,
            last_sync_at: row.get("last_sync_at")?,
            sync_stats: row.get("sync_stats")?,
            created_at: row.get("created_at")?,
        })
    }
}

impl TryFrom<RawProject> for Project {
    type Error = ProjectError;

    fn try_from(raw: RawProject) -> Result<Self, Self::Error> {
        let kind: ProjectKind = raw
            .kind
            .parse()
            .map_err(|message: String| ProjectError::internal(message))?;
        let source_type: SourceType = raw
            .source_type
            .parse()
            .map_err(|message: String| ProjectError::internal(message))?;
        let mut config: Value = serde_json::from_str(&raw.config)?;
        // Legacy visibility settings no longer apply: references are supplied
        // only by explicit mention.
        if kind == ProjectKind::Source {
            if let Value::Object(object) = &mut config {
                object.remove("available_everywhere");
            }
        }
        Ok(Self {
            id: raw.id,
            kind,
            name: raw.name,
            key: raw.key,
            repo_path: raw.repo_path,
            group_id: raw.group_id,
            icon: raw.icon,
            description: raw.description,
            default_agent_id: raw.default_agent_id,
            config,
            hide_from_git: raw.hide_from_git != 0,
            clone_url: raw.clone_url,
            host_project_path: raw.host_project_path,
            git_settings: serde_json::from_str(&raw.git_settings)?,
            source_type,
            connection_id: raw.connection_id,
            docs_config: serde_json::from_str(&raw.docs_config)?,
            docs_selection: serde_json::from_str(&raw.docs_selection)?,
            sync_status: raw.sync_status,
            last_sync_at: raw.last_sync_at,
            sync_stats: serde_json::from_str(&raw.sync_stats)?,
            created_at: raw.created_at,
        })
    }
}

fn encode_json_db(value: &Value) -> DbResult<String> {
    serde_json::to_string(value).map_err(|error| DbError::Query {
        message: error.to_string(),
    })
}

struct RawGroupRepoLink {
    id: String,
    group_id: String,
    upstream_project_id: String,
    target_project_id: String,
    position: i64,
    copy_files_json: String,
    after_complete: String,
    before_start: String,
    before_finish: String,
    created_at: String,
    updated_at: String,
}

impl RawGroupRepoLink {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            group_id: row.get("group_id")?,
            upstream_project_id: row.get("upstream_project_id")?,
            target_project_id: row.get("target_project_id")?,
            position: row.get("position")?,
            copy_files_json: row.get("copy_files_json")?,
            after_complete: row.get("after_complete")?,
            before_start: row.get("before_start")?,
            before_finish: row.get("before_finish")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        })
    }
}

impl TryFrom<RawGroupRepoLink> for GroupRepoLink {
    type Error = ProjectError;

    fn try_from(raw: RawGroupRepoLink) -> Result<Self, Self::Error> {
        let copy_files = serde_json::from_str::<Vec<GroupRepoLinkCopyRule>>(&raw.copy_files_json)
            .unwrap_or_default();
        Ok(Self {
            id: raw.id,
            group_id: raw.group_id,
            upstream_project_id: raw.upstream_project_id,
            target_project_id: raw.target_project_id,
            position: raw.position,
            copy_files,
            after_complete: raw.after_complete,
            before_start: raw.before_start,
            before_finish: raw.before_finish,
            created_at: raw.created_at,
            updated_at: raw.updated_at,
        })
    }
}

fn list_group_repo_links_conn(
    conn: &Connection,
    group_id: &str,
) -> DbResult<Vec<RawGroupRepoLink>> {
    let mut statement = conn.prepare(
        "SELECT * FROM group_repo_links WHERE group_id = ?1 \
         ORDER BY position ASC, created_at ASC, rowid ASC",
    )?;
    let mapped = statement.query_map(params![group_id], RawGroupRepoLink::from_row)?;
    let mut rows = Vec::new();
    for row in mapped {
        rows.push(row?);
    }
    Ok(rows)
}

fn get_group_repo_link_conn(conn: &Connection, id: &str) -> DbResult<Option<RawGroupRepoLink>> {
    Ok(conn
        .query_row(
            "SELECT * FROM group_repo_links WHERE id = ?1",
            params![id],
            RawGroupRepoLink::from_row,
        )
        .optional()?)
}

fn insert_group_repo_link_conn(
    conn: &Connection,
    record: &NewGroupRepoLink,
) -> ProjectsResult<GroupRepoLink> {
    let position = match record.position {
        Some(position) => position,
        None => conn
            .query_row(
                "SELECT COALESCE(MAX(position), -1) + 1 FROM group_repo_links WHERE group_id = ?1",
                params![record.group_id],
                |row| row.get::<_, i64>(0),
            )
            .map_err(DbError::from)?,
    };
    let copy_files = serde_json::to_string(&record.copy_files)?;
    conn.execute(
        "INSERT INTO group_repo_links ( \
           id, group_id, upstream_project_id, target_project_id, position, \
           copy_files_json, after_complete, before_start, before_finish \
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            record.id,
            record.group_id,
            record.upstream_project_id,
            record.target_project_id,
            position,
            copy_files,
            record.after_complete,
            record.before_start,
            record.before_finish,
        ],
    )
    .map_err(|error| ProjectError::from(DbError::from(error)))?;
    get_group_repo_link_conn(conn, &record.id)
        .map_err(ProjectError::from)?
        .map(GroupRepoLink::try_from)
        .transpose()?
        .ok_or_else(|| ProjectError::internal("inserted repo link disappeared"))
}

fn update_group_repo_link_conn(
    conn: &Connection,
    id: &str,
    record: &UpdateGroupRepoLinkRecord,
) -> ProjectsResult<Option<GroupRepoLink>> {
    let copy_files = serde_json::to_string(&record.copy_files)?;
    let changed = conn
        .execute(
            "UPDATE group_repo_links SET \
               upstream_project_id = ?1, target_project_id = ?2, position = ?3, \
               copy_files_json = ?4, after_complete = ?5, before_start = ?6, \
               before_finish = ?7, updated_at = strftime('%Y-%m-%d %H:%M:%f', 'now') \
             WHERE id = ?8",
            params![
                record.upstream_project_id,
                record.target_project_id,
                record.position,
                copy_files,
                record.after_complete,
                record.before_start,
                record.before_finish,
                id,
            ],
        )
        .map_err(|error| ProjectError::from(DbError::from(error)))?;
    if changed == 0 {
        return Ok(None);
    }
    get_group_repo_link_conn(conn, id)
        .map_err(ProjectError::from)?
        .map(GroupRepoLink::try_from)
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::DocsSelection;
    use serde_json::json;

    fn repository() -> SqliteProjectsRepository {
        let db = SqliteDatabase::open_in_memory().expect("open database");
        init_sqlite_schema(&db).expect("schema");
        SqliteProjectsRepository::new(db)
    }

    fn record(id: &str, kind: ProjectKind, name: &str) -> NewProjectRecord {
        NewProjectRecord {
            id: id.into(),
            kind,
            name: name.into(),
            key: if kind == ProjectKind::Group {
                None
            } else {
                Some(name.to_lowercase())
            },
            repo_path: format!("C:/projects/{id}"),
            group_id: None,
            icon: String::new(),
            description: String::new(),
            default_agent_id: None,
            config: json!({}),
            hide_from_git: true,
            clone_url: String::new(),
            host_project_path: String::new(),
            git_settings: json!({}),
            source_type: SourceType::Folder,
            connection_id: None,
            docs_config: json!({}),
            docs_selection: Vec::new(),
        }
    }

    fn update_from(record: &NewProjectRecord) -> UpdateProjectRecord {
        UpdateProjectRecord {
            name: record.name.clone(),
            key: record.key.clone(),
            repo_path: record.repo_path.clone(),
            group_id: record.group_id.clone(),
            icon: record.icon.clone(),
            description: record.description.clone(),
            default_agent_id: record.default_agent_id.clone(),
            config: record.config.clone(),
            hide_from_git: record.hide_from_git,
            clone_url: record.clone_url.clone(),
            host_project_path: record.host_project_path.clone(),
            git_settings: record.git_settings.clone(),
            source_type: record.source_type,
            connection_id: record.connection_id.clone(),
            docs_config: record.docs_config.clone(),
            docs_selection: record.docs_selection.clone(),
        }
    }

    #[test]
    fn inserted_project_round_trips_through_the_contract() {
        let repo = repository();
        let mut source = record("source", ProjectKind::Source, "Docs");
        source.source_type = SourceType::Docs;
        source.connection_id = Some("connection".into());
        source.docs_config = json!({ "root": "1" });
        source.docs_selection = vec![DocsSelection {
            id: "1".into(),
            include_descendants: true,
            excluded_ids: Some(vec!["2".into()]),
        }];
        source.config = json!({ "extra_env": { "A": "B" } });
        repo.insert(&source).expect("insert");

        let stored = repo.get("source").expect("get").expect("row");
        assert_eq!(stored.kind, ProjectKind::Source);
        assert_eq!(stored.source_type, SourceType::Docs);
        assert_eq!(stored.connection_id.as_deref(), Some("connection"));
        assert_eq!(stored.docs_config, json!({ "root": "1" }));
        assert_eq!(stored.docs_selection, source.docs_selection);
        assert_eq!(stored.config, json!({ "extra_env": { "A": "B" } }));
        assert_eq!(stored.sync_status, "idle");
        assert!(!stored.created_at.is_empty());
    }

    #[test]
    fn list_orders_by_name_and_filters_by_kind() {
        let repo = repository();
        repo.insert(&record("one", ProjectKind::Project, "beta"))
            .unwrap();
        repo.insert(&record("two", ProjectKind::Project, "Alpha"))
            .unwrap();
        repo.insert(&record("group", ProjectKind::Group, "Gamma"))
            .unwrap();
        let all: Vec<String> = repo
            .list(None)
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(all, ["Alpha", "beta", "Gamma"]);
        let projects: Vec<String> = repo
            .list(Some(ProjectKind::Project))
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(projects, ["Alpha", "beta"]);
    }

    #[test]
    fn key_lookup_never_returns_groups() {
        let repo = repository();
        repo.insert(&record("group", ProjectKind::Group, "group"))
            .unwrap();
        let mut project = record("project", ProjectKind::Project, "project");
        project.key = Some("shared".into());
        repo.insert(&project).unwrap();
        assert!(repo.get_by_key("shared").unwrap().is_some());
        assert!(repo.get_by_key("group").unwrap().is_none());
    }

    #[test]
    fn group_members_are_projects_of_the_group_ordered_by_name() {
        let repo = repository();
        repo.insert(&record("group", ProjectKind::Group, "Group"))
            .unwrap();
        let mut second = record("second", ProjectKind::Project, "second");
        second.group_id = Some("group".into());
        let mut first = record("first", ProjectKind::Project, "First");
        first.group_id = Some("group".into());
        repo.insert(&record("elsewhere", ProjectKind::Group, "Elsewhere"))
            .unwrap();
        let mut other = record("other", ProjectKind::Project, "other");
        other.group_id = Some("elsewhere".into());
        repo.insert(&second).unwrap();
        repo.insert(&first).unwrap();
        repo.insert(&other).unwrap();
        let members: Vec<String> = repo
            .group_members("group")
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(members, ["First", "second"]);
    }

    #[test]
    fn legacy_source_visibility_is_cleaned_on_read() {
        let repo = repository();
        let mut source = record("source", ProjectKind::Source, "Docs");
        source.config = json!({ "available_everywhere": true, "keep": 1 });
        repo.insert(&source).unwrap();
        let stored = repo.get("source").unwrap().unwrap();
        assert_eq!(stored.config, json!({ "keep": 1 }));
    }

    #[test]
    fn update_replaces_every_mutable_field() {
        let repo = repository();
        let original = record("project", ProjectKind::Project, "Project");
        repo.insert(&original).unwrap();
        let mut update = update_from(&original);
        update.name = "Renamed".into();
        update.key = Some("renamed".into());
        update.repo_path = "C:/other".into();
        update.icon = "box".into();
        update.description = "description".into();
        update.default_agent_id = Some("agent".into());
        update.config = json!({ "x": true });
        update.hide_from_git = false;
        update.clone_url = "https://example.com/group/repo.git".into();
        update.host_project_path = "group/repo".into();
        update.git_settings = json!({ "auto_review": true });
        repo.update("project", &update).unwrap();
        let stored = repo.get("project").unwrap().unwrap();
        assert_eq!(stored.name, "Renamed");
        assert_eq!(stored.key.as_deref(), Some("renamed"));
        assert_eq!(stored.repo_path, "C:/other");
        assert_eq!(stored.icon, "box");
        assert_eq!(stored.description, "description");
        assert_eq!(stored.default_agent_id.as_deref(), Some("agent"));
        assert_eq!(stored.config, json!({ "x": true }));
        assert!(!stored.hide_from_git);
        assert_eq!(stored.host_project_path, "group/repo");
        assert_eq!(stored.git_settings, json!({ "auto_review": true }));
    }

    #[test]
    fn delete_reports_whether_the_row_existed() {
        let repo = repository();
        repo.insert(&record("project", ProjectKind::Project, "Project"))
            .unwrap();
        assert!(repo.delete("project").unwrap());
        assert!(!repo.delete("project").unwrap());
        assert!(repo.get("project").unwrap().is_none());
    }

    #[test]
    fn connection_usage_checks_every_kind() {
        let repo = repository();
        assert!(!repo.is_connection_in_use("connection").unwrap());
        let mut source = record("source", ProjectKind::Source, "Docs");
        source.source_type = SourceType::Docs;
        source.connection_id = Some("connection".into());
        repo.insert(&source).unwrap();
        assert!(repo.is_connection_in_use("connection").unwrap());
        assert!(!repo.is_connection_in_use("other").unwrap());
    }

    #[test]
    fn clear_default_agent_only_clears_matching_rows() {
        let repo = repository();
        let mut first = record("first", ProjectKind::Project, "First");
        first.default_agent_id = Some("agent-1".into());
        let mut second = record("second", ProjectKind::Project, "Second");
        second.default_agent_id = Some("agent-2".into());
        let mut group = record("group", ProjectKind::Group, "Group");
        group.default_agent_id = Some("agent-1".into());
        repo.insert(&first).unwrap();
        repo.insert(&second).unwrap();
        repo.insert(&group).unwrap();

        repo.clear_default_agent("agent-1").unwrap();
        assert_eq!(repo.get("first").unwrap().unwrap().default_agent_id, None);
        assert_eq!(repo.get("group").unwrap().unwrap().default_agent_id, None);
        assert_eq!(
            repo.get("second")
                .unwrap()
                .unwrap()
                .default_agent_id
                .as_deref(),
            Some("agent-2")
        );
        repo.clear_default_agent("missing").unwrap();
    }

    #[test]
    fn schema_initialization_is_idempotent() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        init_sqlite_schema(&db).unwrap();
        init_sqlite_schema(&db).unwrap();
    }

    #[test]
    fn deleted_group_detaches_its_members() {
        // Mirrors `group_id ... ON DELETE SET NULL` of the Node schema.
        let repo = repository();
        repo.insert(&record("group", ProjectKind::Group, "Group"))
            .unwrap();
        let mut member = record("member", ProjectKind::Project, "Member");
        member.group_id = Some("group".into());
        repo.insert(&member).unwrap();
        repo.delete("group").unwrap();
        assert_eq!(repo.get("member").unwrap().unwrap().group_id, None);
    }

    #[test]
    fn json_conversion_errors_become_internal_errors() {
        let error = serde_json::from_str::<Value>("{").unwrap_err();
        let converted: ProjectError = error.into();
        assert_eq!(converted.code(), "internal");
    }

    #[test]
    fn raw_conversion_rejects_unknown_enum_values() {
        let repo = repository();
        repo.insert(&record("project", ProjectKind::Project, "Project"))
            .unwrap();
        repo.db
            .with_connection(|conn| {
                conn.execute(
                    "UPDATE projects SET kind = 'weird' WHERE id = 'project'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let error = repo.get("project").unwrap_err();
        assert_eq!(error.code(), "internal");
    }
}
