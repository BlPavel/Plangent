import type Database from 'better-sqlite3';

/**
 * Extends the deviation journal with the developer decision workflow: dispute status,
 * who proposed/decided/allowed the deviation, its resolution and developer notes.
 */
export function addDeviationWorkflow(db: Database.Database): void {
  const info = db.prepare('PRAGMA table_info(task_deviations)').all() as { name: string }[];
  const columns = new Set(info.map(column => column.name));
  const tableSql = (db.prepare("SELECT sql FROM sqlite_master WHERE type='table' AND name='task_deviations'").get() as { sql?: string } | undefined)?.sql ?? '';
  const needsRebuild = columns.size > 0 && (!columns.has('decided_by') || !tableSql.includes("'disputed'"));
  if (needsRebuild) {
    db.transaction(() => {
      db.exec(`
        CREATE TABLE task_deviations_workflow (
          id TEXT PRIMARY KEY,
          task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
          project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
          step_ids TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(step_ids)),
          plan_version INTEGER,
          source TEXT NOT NULL CHECK(source IN ('orchestrator', 'executor')),
          step_session_id TEXT,
          orchestrator_session_id TEXT,
          summary TEXT NOT NULL,
          reason TEXT NOT NULL,
          status TEXT NOT NULL DEFAULT 'open' CHECK(status IN ('open', 'acknowledged', 'superseded', 'disputed')),
          decided_by TEXT NOT NULL DEFAULT 'executor' CHECK(decided_by IN ('orchestrator', 'executor', 'developer')),
          human_decision INTEGER NOT NULL DEFAULT 0 CHECK(human_decision IN (0, 1)),
          resolution TEXT NOT NULL DEFAULT '',
          resolved_by TEXT NOT NULL DEFAULT '' CHECK(resolved_by IN ('', 'orchestrator', 'executor', 'developer', 'plan')),
          resolved_session_id TEXT,
          superseded_by TEXT,
          dispute_comment TEXT NOT NULL DEFAULT '',
          fix_state TEXT NOT NULL DEFAULT '' CHECK(fix_state IN ('', 'requested', 'assigned', 'fixed', 'needs_human')),
          created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
          updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
        );
      `);
      const pick = (column: string, fallback: string) => columns.has(column) ? column : fallback;
      db.exec(`
        INSERT INTO task_deviations_workflow
          (id, task_id, project_id, step_ids, plan_version, source, step_session_id, orchestrator_session_id,
           summary, reason, status, decided_by, human_decision, resolution, resolved_by,
           resolved_session_id, superseded_by, dispute_comment, fix_state, created_at, updated_at)
        SELECT id, task_id, ${pick('project_id', 'NULL')}, step_ids, plan_version, source, step_session_id, orchestrator_session_id,
           summary, reason, status, ${pick('decided_by', 'source')}, ${pick('human_decision', '0')},
           ${pick('resolution', "''")}, ${pick('resolved_by', "''")}, ${pick('resolved_session_id', 'NULL')},
           ${pick('superseded_by', 'NULL')}, ${pick('dispute_comment', "''")}, ${pick('fix_state', "''")},
           created_at, updated_at
        FROM task_deviations;
      `);
      db.exec('DROP TABLE task_deviations; ALTER TABLE task_deviations_workflow RENAME TO task_deviations;');
      db.exec('CREATE INDEX IF NOT EXISTS task_deviations_task_status ON task_deviations(task_id, status, created_at);');
    })();
  }
  db.exec(`
    CREATE TABLE IF NOT EXISTS task_deviation_messages (
      id TEXT PRIMARY KEY,
      deviation_id TEXT NOT NULL REFERENCES task_deviations(id) ON DELETE CASCADE,
      author TEXT NOT NULL DEFAULT 'developer' CHECK(author IN ('developer')),
      text TEXT NOT NULL,
      created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
    );
    CREATE INDEX IF NOT EXISTS task_deviation_messages_deviation
      ON task_deviation_messages(deviation_id, created_at);
  `);
}
