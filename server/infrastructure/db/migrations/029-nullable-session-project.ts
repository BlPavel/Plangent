import type Database from 'better-sqlite3';

/**
 * Makes `agent_sessions.project_id` nullable for global chats while keeping the
 * project cascade and all child rows. SQLite cannot alter column constraints in
 * place, so the table is rebuilt with foreign keys disabled and relations are
 * verified before the transaction commits.
 */
export function makeSessionProjectNullable(db: Database.Database): void {
  const columns = db.prepare('PRAGMA table_info(agent_sessions)').all() as {
    name: string;
    notnull: number;
  }[];
  const projectColumn = columns.find(column => column.name === 'project_id');
  if (!projectColumn || projectColumn.notnull === 0) return;

  db.pragma('foreign_keys = OFF');
  try {
    db.transaction(() => {
      db.exec(`
        CREATE TABLE agent_sessions_new (
          id TEXT PRIMARY KEY,
          project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
          task_id TEXT REFERENCES tasks(id) ON DELETE CASCADE,
          step_ids TEXT NOT NULL DEFAULT '[]',
          role TEXT NOT NULL,
          agent_id TEXT NOT NULL REFERENCES agents(id),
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
        INSERT INTO agent_sessions_new
          (id, project_id, task_id, step_ids, role, agent_id, model, acp_session_id,
           title, status, reason, policy, metadata, created_at, updated_at)
        SELECT
          id, project_id, task_id, step_ids, role, agent_id, model, acp_session_id,
          title, status, reason, policy, metadata, created_at, updated_at
        FROM agent_sessions;
        DROP TABLE agent_sessions;
        ALTER TABLE agent_sessions_new RENAME TO agent_sessions;
        CREATE INDEX IF NOT EXISTS idx_agent_sessions_task_project
          ON agent_sessions(task_id, project_id);
        CREATE INDEX IF NOT EXISTS idx_agent_sessions_role
          ON agent_sessions(role, updated_at);
      `);
      const violations = db.pragma('foreign_key_check') as unknown[];
      if (violations.length > 0) {
        throw new Error('Failed to preserve agent session relations while making project_id nullable');
      }
    }).immediate();
  } finally {
    db.pragma('foreign_keys = ON');
  }
}
