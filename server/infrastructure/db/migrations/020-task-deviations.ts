import type Database from 'better-sqlite3';

export function addTaskDeviations(db: Database.Database): void {
  db.transaction(() => {
    db.exec(`
      CREATE TABLE IF NOT EXISTS task_deviations (
        id TEXT PRIMARY KEY,
        task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        step_ids TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(step_ids)),
        plan_version INTEGER,
        source TEXT NOT NULL CHECK(source IN ('orchestrator', 'executor')),
        step_session_id TEXT,
        orchestrator_session_id TEXT,
        summary TEXT NOT NULL,
        reason TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'open' CHECK(status IN ('open', 'acknowledged', 'superseded')),
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
        updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
      );
      CREATE INDEX IF NOT EXISTS task_deviations_task_status
        ON task_deviations(task_id, status, created_at);
    `);
  })();
}
