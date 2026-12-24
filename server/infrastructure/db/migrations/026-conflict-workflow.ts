import type Database from 'better-sqlite3';

/**
 * Conflict workflow cards: agent outcome `failed`, per-resolution mode/error/history/result
 * and the card message thread. Existing databases get the new columns and the widened
 * `outcome` check; new databases already have the final schema and skip the rewrite.
 */
export function addConflictWorkflow(db: Database.Database): void {
  db.transaction(() => {
    const resolutionColumns = new Set((db.prepare('PRAGMA table_info(conflict_resolutions)').all() as { name: string }[]).map(c => c.name));
    if (resolutionColumns.size) {
      const additions: [string, string][] = [
        ['workspace_id', "TEXT NOT NULL DEFAULT ''"],
        ['mode', "TEXT NOT NULL DEFAULT 'check' CHECK(mode IN ('auto','check'))"],
        ['error', "TEXT NOT NULL DEFAULT ''"],
        ['history', "TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(history))"],
        ['outcome', "TEXT NOT NULL DEFAULT ''"],
        ['result', "TEXT NOT NULL DEFAULT ''"],
        ['result_dismissed', 'INTEGER NOT NULL DEFAULT 0 CHECK(result_dismissed IN (0,1))'],
      ];
      for (const [name, definition] of additions) {
        if (!resolutionColumns.has(name)) db.exec(`ALTER TABLE conflict_resolutions ADD COLUMN ${name} ${definition}`);
      }
      if (!resolutionColumns.has('workspace_id')) {
        // Backfill from the session before queries switch to the column.
        db.exec("UPDATE conflict_resolutions SET workspace_id = coalesce((SELECT json_extract(s.metadata,'$.workspace_id') FROM agent_sessions s WHERE s.id=conflict_resolutions.session_id),'') WHERE workspace_id=''");
      }
    }
    const table = db.prepare("SELECT sql FROM sqlite_master WHERE type='table' AND name='conflict_files'").get() as { sql?: string } | undefined;
    if (table?.sql && !table.sql.includes("'failed'")) {
      db.exec(`
        ALTER TABLE conflict_files RENAME TO conflict_files_old;
        CREATE TABLE conflict_files (
          resolution_id TEXT NOT NULL REFERENCES conflict_resolutions(id) ON DELETE CASCADE,
          step TEXT NOT NULL,
          path TEXT NOT NULL,
          outcome TEXT NOT NULL CHECK(outcome IN ('resolved','question','recommend','failed')),
          text TEXT NOT NULL,
          answer TEXT NOT NULL DEFAULT '',
          answer_sent INTEGER NOT NULL DEFAULT 0,
          updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f','now')),
          PRIMARY KEY(resolution_id, step, path)
        );
        INSERT INTO conflict_files(resolution_id, step, path, outcome, text, answer, answer_sent, updated_at)
          SELECT resolution_id, step, path, outcome, text, answer, answer_sent, updated_at FROM conflict_files_old;
        DROP TABLE conflict_files_old;
      `);
    }
    db.exec(`
      CREATE TABLE IF NOT EXISTS conflict_messages (
        id TEXT PRIMARY KEY,
        resolution_id TEXT NOT NULL REFERENCES conflict_resolutions(id) ON DELETE CASCADE,
        step TEXT NOT NULL,
        path TEXT NOT NULL,
        author TEXT NOT NULL CHECK(author IN ('agent','developer')),
        kind TEXT NOT NULL,
        text TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f','now'))
      );
      CREATE INDEX IF NOT EXISTS conflict_messages_card ON conflict_messages(resolution_id, step, path);
    `);
  })();
}
