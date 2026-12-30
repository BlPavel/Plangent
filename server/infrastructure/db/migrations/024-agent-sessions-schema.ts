import type Database from 'better-sqlite3';

/**
 * Production schema of the agents runtime tables owned by Rust modules.
 *
 * Clean databases must receive the full schema from Node migrations before
 * `NativeRuntime` opens the database: sessions, events, prompt queue, cached
 * ACP options and review findings.
 */
export function addAgentSessionsSchema(db: Database.Database): void {
  db.exec(`
    CREATE TABLE IF NOT EXISTS agent_sessions (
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
      agent_id TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
      options TEXT NOT NULL,
      updated_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS review_findings (
      id TEXT PRIMARY KEY,
      session_id TEXT NOT NULL REFERENCES agent_sessions(id) ON DELETE CASCADE,
      file TEXT NOT NULL,
      line INTEGER NOT NULL,
      severity TEXT NOT NULL,
      message TEXT NOT NULL
    );
  `);
}
