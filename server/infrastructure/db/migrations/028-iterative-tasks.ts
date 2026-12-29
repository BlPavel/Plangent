import type Database from 'better-sqlite3';

/**
 * Extends the tasks.kind CHECK constraint for databases created before
 * iterative tasks existed. SQLite cannot alter a CHECK constraint in place,
 * so the table is rebuilt with foreign keys temporarily disabled.
 */
function allowIterativeTaskKind(db: Database.Database): void {
  const row = db.prepare("SELECT sql FROM sqlite_master WHERE type='table' AND name='tasks'").get() as { sql?: string } | undefined;
  const sql = row?.sql ?? '';
  if (!sql || sql.includes("'iterative'")) return;
  const columns = db.prepare('PRAGMA table_info(tasks)').all() as { name: string }[];
  if (!columns.some(column => column.name === 'kind')) return;
  const pattern = /CHECK\s*\(\s*kind\s+IN\s*\(\s*'task'\s*,\s*'errand'\s*\)\s*\)/i;
  if (!pattern.test(sql)) return;
  const rebuiltSql = sql
    .replace(/^CREATE\s+TABLE\s+(?:["`\[]?tasks["`\]]?)/i, 'CREATE TABLE tasks__iterative_new')
    .replace(pattern, "CHECK(kind IN ('task','errand','iterative'))");
  if (!rebuiltSql.includes("'iterative'") || !/^CREATE\s+TABLE\s+tasks__iterative_new/i.test(rebuiltSql)) return;
  const names = columns.map(column => '"' + column.name.replace(/"/g, '""') + '"').join(', ');
  const indexes = db.prepare("SELECT sql FROM sqlite_master WHERE type='index' AND tbl_name='tasks' AND sql IS NOT NULL").all() as { sql: string }[];
  const foreignKeys = db.pragma('foreign_keys', { simple: true }) as number;
  if (foreignKeys) db.pragma('foreign_keys = OFF');
  try {
    db.transaction(() => {
      db.exec(rebuiltSql);
      db.exec(`INSERT INTO tasks__iterative_new (${names}) SELECT ${names} FROM tasks`);
      db.exec('DROP TABLE tasks');
      db.exec('ALTER TABLE tasks__iterative_new RENAME TO tasks');
      for (const index of indexes) db.exec(index.sql);
    })();
    const violations = db.pragma('foreign_key_check') as unknown[];
    if (violations.length) throw new Error('Failed to preserve task relations while enabling iterative tasks');
  } finally {
    if (foreignKeys) db.pragma('foreign_keys = ON');
  }
}

/**
 * Adds the iterative execution storage: the workspace mode column (full working
 * tree or lightweight read-only checkout) and the run aggregate tables.
 * Re-running the migration on an already migrated database is a no-op.
 */
export function addIterativeTasks(db: Database.Database): void {
  allowIterativeTaskKind(db);
  db.transaction(() => {
    const workspaceColumns = db.prepare('PRAGMA table_info(workspaces)').all() as { name: string }[];
    if (workspaceColumns.length && !workspaceColumns.some(column => column.name === 'mode')) {
      db.exec("ALTER TABLE workspaces ADD COLUMN mode TEXT NOT NULL DEFAULT 'full' CHECK(mode IN ('full', 'readonly'))");
    }

    // Lightweight readonly workspaces are detached and have no branch, so any
    // number of them may be active in one project. Only named branches are
    // unique among active workspaces.
    db.exec(`
      DROP INDEX IF EXISTS workspace_active_branch;
      CREATE UNIQUE INDEX IF NOT EXISTS workspace_active_branch
        ON workspaces(project_id, branch) WHERE status <> 'removed' AND branch <> '';
    `);

    db.exec(`
      CREATE TABLE IF NOT EXISTS iterative_runs (
        id TEXT PRIMARY KEY,
        task_id TEXT NOT NULL UNIQUE REFERENCES tasks(id) ON DELETE CASCADE,
        project_id TEXT NOT NULL,
        goal TEXT NOT NULL,
        output_mode TEXT NOT NULL DEFAULT 'code' CHECK(output_mode IN ('code', 'report')),
        constraints TEXT NOT NULL DEFAULT '',
        extracted_constraints TEXT NOT NULL DEFAULT '',
        check_commands_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(check_commands_json)),
        baseline_checks_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(baseline_checks_json)),
        max_iterations INTEGER NOT NULL DEFAULT 5 CHECK(max_iterations >= 1),
        max_fix_attempts INTEGER NOT NULL DEFAULT 3 CHECK(max_fix_attempts >= 0),
        max_no_progress INTEGER NOT NULL DEFAULT 2 CHECK(max_no_progress >= 0),
        pause_after_recon INTEGER NOT NULL DEFAULT 0 CHECK(pause_after_recon IN (0, 1)),
        status TEXT NOT NULL DEFAULT 'idle'
          CHECK(status IN ('idle', 'running', 'paused', 'waiting_developer', 'finished', 'stopped', 'failed')),
        phase TEXT NOT NULL DEFAULT 'reconnaissance'
          CHECK(phase IN ('reconnaissance', 'paused_recon', 'planning', 'executing', 'checking', 'repairing',
            'deciding', 'consolidating', 'reviewing', 'done')),
        current_iteration INTEGER NOT NULL DEFAULT 0 CHECK(current_iteration >= 0),
        no_progress_count INTEGER NOT NULL DEFAULT 0 CHECK(no_progress_count >= 0),
        pause_requested INTEGER NOT NULL DEFAULT 0 CHECK(pause_requested IN (0, 1)),
        orchestrator_session_id TEXT,
        base_commit TEXT,
        active_checkpoint_sha TEXT,
        final_summary TEXT,
        stop_reason TEXT,
        final_review_session_id TEXT,
        final_review_summary TEXT,
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
        updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
      );
      CREATE INDEX IF NOT EXISTS iterative_runs_task ON iterative_runs(task_id);
      CREATE INDEX IF NOT EXISTS iterative_runs_project ON iterative_runs(project_id);
      CREATE INDEX IF NOT EXISTS iterative_runs_status ON iterative_runs(status);

      CREATE TABLE IF NOT EXISTS iterative_directions (
        id TEXT PRIMARY KEY,
        run_id TEXT NOT NULL REFERENCES iterative_runs(id) ON DELETE CASCADE,
        title TEXT NOT NULL,
        scope TEXT NOT NULL DEFAULT '',
        lens TEXT,
        status TEXT NOT NULL DEFAULT 'pending'
          CHECK(status IN ('pending', 'in_progress', 'done', 'dead_end')),
        notes TEXT,
        position INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
      );
      CREATE INDEX IF NOT EXISTS iterative_directions_run ON iterative_directions(run_id, position);
      CREATE INDEX IF NOT EXISTS iterative_directions_status ON iterative_directions(status);

      CREATE TABLE IF NOT EXISTS iterative_iterations (
        id TEXT PRIMARY KEY,
        run_id TEXT NOT NULL REFERENCES iterative_runs(id) ON DELETE CASCADE,
        number INTEGER NOT NULL CHECK(number >= 1),
        kind TEXT NOT NULL DEFAULT 'execute' CHECK(kind IN ('execute', 'consolidate')),
        direction_id TEXT,
        focus TEXT NOT NULL,
        lens TEXT,
        strategy TEXT NOT NULL DEFAULT 'stacking' CHECK(strategy IN ('stacking', 'branching', 'synthesis')),
        base_sha TEXT,
        result_sha TEXT,
        alt_ref TEXT,
        session_id TEXT,
        status TEXT NOT NULL DEFAULT 'running'
          CHECK(status IN ('running', 'checking', 'repairing', 'deciding', 'accepted', 'alternative', 'reverted', 'failed')),
        fix_attempts INTEGER NOT NULL DEFAULT 0 CHECK(fix_attempts >= 0),
        summary TEXT,
        trade_offs TEXT,
        effect_summary TEXT,
        effect_improved INTEGER CHECK(effect_improved IN (0, 1)),
        pros TEXT,
        cons TEXT,
        covered_index_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(covered_index_json)),
        checks_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(checks_json)),
        sanity_warnings_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(sanity_warnings_json)),
        decision_reason TEXT,
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
        finished_at TEXT,
        UNIQUE(run_id, number)
      );
      CREATE INDEX IF NOT EXISTS iterative_iterations_run ON iterative_iterations(run_id, number);
      CREATE INDEX IF NOT EXISTS iterative_iterations_status ON iterative_iterations(status);

      CREATE TABLE IF NOT EXISTS iterative_findings (
        id TEXT PRIMARY KEY,
        run_id TEXT NOT NULL REFERENCES iterative_runs(id) ON DELETE CASCADE,
        iteration_id TEXT,
        title TEXT NOT NULL,
        category TEXT NOT NULL DEFAULT '',
        severity TEXT NOT NULL DEFAULT 'info'
          CHECK(severity IN ('critical', 'high', 'medium', 'low', 'info')),
        locations_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(locations_json)),
        description TEXT NOT NULL DEFAULT '',
        recommendation TEXT NOT NULL DEFAULT '',
        status TEXT NOT NULL DEFAULT 'open' CHECK(status IN ('open', 'converted', 'dismissed')),
        linked_task_ids_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(linked_task_ids_json)),
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
      );
      CREATE INDEX IF NOT EXISTS iterative_findings_run ON iterative_findings(run_id, created_at);
      CREATE INDEX IF NOT EXISTS iterative_findings_status ON iterative_findings(status);

      CREATE TABLE IF NOT EXISTS iterative_checked_areas (
        id TEXT PRIMARY KEY,
        run_id TEXT NOT NULL REFERENCES iterative_runs(id) ON DELETE CASCADE,
        area TEXT NOT NULL,
        note TEXT NOT NULL DEFAULT '',
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
      );
      CREATE INDEX IF NOT EXISTS iterative_checked_areas_run ON iterative_checked_areas(run_id, created_at);
    `);
  })();
}
