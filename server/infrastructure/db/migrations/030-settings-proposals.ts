import type Database from 'better-sqlite3';

/** Creates storage for assistant settings proposals linked to agent sessions. */
export function addSettingsProposalsSchema(db: Database.Database): void {
  db.exec(`
    CREATE TABLE IF NOT EXISTS settings_proposals (
      id TEXT PRIMARY KEY,
      session_id TEXT NOT NULL REFERENCES agent_sessions(id) ON DELETE CASCADE,
      scope TEXT NOT NULL CHECK(scope IN ('global', 'group', 'project', 'source', 'agent')),
      target_id TEXT,
      status TEXT NOT NULL CHECK(status IN ('pending', 'applied', 'rejected', 'stale')),
      data TEXT NOT NULL,
      created_at TEXT NOT NULL DEFAULT (datetime('now')),
      updated_at TEXT NOT NULL DEFAULT (datetime('now'))
    );
    CREATE INDEX IF NOT EXISTS idx_settings_proposals_session
      ON settings_proposals(session_id, created_at);
  `);
}
