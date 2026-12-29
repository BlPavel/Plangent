import type Database from 'better-sqlite3';

/** Creates the local feedback storage: raw buffer, card pool, cycles, cycle tasks and runs. */
export function addFeedbackSchema(db: Database.Database): void {
  db.transaction(() => {
    db.exec(`
      CREATE TABLE IF NOT EXISTS feedback_raw (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL,
        group_id TEXT,
        task_id TEXT,
        stage TEXT NOT NULL CHECK(stage IN ('architecture','planning','implementation','review','qa')),
        source TEXT NOT NULL CHECK(source IN ('developer','agent_reviewer','gitlab')),
        agent_id TEXT NOT NULL DEFAULT '',
        model TEXT NOT NULL DEFAULT '',
        origin_ref TEXT NOT NULL UNIQUE,
        developer_text TEXT NOT NULL,
        agent_context TEXT NOT NULL DEFAULT '',
        project_cycle_id TEXT,
        group_cycle_id TEXT,
        processed INTEGER NOT NULL DEFAULT 0 CHECK(processed IN (0,1)),
        processed_at TEXT,
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
      );
      CREATE INDEX IF NOT EXISTS feedback_raw_processed_project
        ON feedback_raw(processed, project_id, created_at);
      CREATE INDEX IF NOT EXISTS feedback_raw_processed_group
        ON feedback_raw(processed, group_id, created_at);

      CREATE TABLE IF NOT EXISTS feedback_cards (
        id TEXT PRIMARY KEY,
        raw_id TEXT NOT NULL,
        project_id TEXT NOT NULL,
        group_id TEXT,
        task_id TEXT,
        stage TEXT NOT NULL CHECK(stage IN ('architecture','planning','implementation','review','qa')),
        source TEXT NOT NULL CHECK(source IN ('developer','agent_reviewer','gitlab')),
        agent_id TEXT NOT NULL DEFAULT '',
        model TEXT NOT NULL DEFAULT '',
        category TEXT NOT NULL,
        severity TEXT NOT NULL CHECK(severity IN ('blocker','major','minor')),
        what_wrong TEXT NOT NULL,
        expected TEXT NOT NULL,
        project_cycle_id TEXT NOT NULL,
        group_cycle_id TEXT,
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
      );
      CREATE INDEX IF NOT EXISTS feedback_cards_project_cycle
        ON feedback_cards(project_cycle_id);
      CREATE INDEX IF NOT EXISTS feedback_cards_group_cycle
        ON feedback_cards(group_cycle_id);
      CREATE INDEX IF NOT EXISTS feedback_cards_category
        ON feedback_cards(category);

      CREATE TABLE IF NOT EXISTS feedback_cycles (
        id TEXT PRIMARY KEY,
        scope TEXT NOT NULL CHECK(scope IN ('project','group')),
        scope_id TEXT NOT NULL,
        cycle_number INTEGER NOT NULL CHECK(cycle_number >= 1),
        status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','closed')),
        started_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
        closed_at TEXT,
        passport_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(passport_json)),
        recommendations_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(recommendations_json)),
        summary_json TEXT CHECK(summary_json IS NULL OR json_valid(summary_json))
      );
      CREATE UNIQUE INDEX IF NOT EXISTS feedback_cycles_scope_number
        ON feedback_cycles(scope, scope_id, cycle_number);
      CREATE UNIQUE INDEX IF NOT EXISTS feedback_cycles_one_active
        ON feedback_cycles(scope, scope_id) WHERE status = 'active';

      CREATE TABLE IF NOT EXISTS feedback_cycle_tasks (
        cycle_id TEXT NOT NULL REFERENCES feedback_cycles(id) ON DELETE CASCADE,
        task_id TEXT NOT NULL,
        project_id TEXT NOT NULL,
        models_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(models_json)),
        first_seen_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
        last_seen_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
        PRIMARY KEY(cycle_id, task_id)
      );

      CREATE TABLE IF NOT EXISTS feedback_runs (
        id TEXT PRIMARY KEY,
        scope TEXT NOT NULL CHECK(scope IN ('project','group')),
        scope_id TEXT NOT NULL,
        cycle_id TEXT NOT NULL REFERENCES feedback_cycles(id) ON DELETE CASCADE,
        kind TEXT NOT NULL CHECK(kind IN ('extract','analyze','extract_and_analyze')),
        status TEXT NOT NULL CHECK(status IN ('running','completed','failed','cancelled')),
        extract_session_id TEXT,
        analyze_session_id TEXT,
        raw_processed INTEGER NOT NULL DEFAULT 0,
        cards_created INTEGER NOT NULL DEFAULT 0,
        noise_filtered INTEGER NOT NULL DEFAULT 0,
        error TEXT NOT NULL DEFAULT '',
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
        finished_at TEXT
      );
      CREATE INDEX IF NOT EXISTS feedback_runs_scope_created
        ON feedback_runs(scope, scope_id, created_at);
    `);
  })();
}
