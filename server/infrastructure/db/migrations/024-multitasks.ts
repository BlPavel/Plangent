import type Database from 'better-sqlite3';

export function addMultitasks(db: Database.Database): void {
  db.transaction(() => {
    const taskColumns = db.prepare('PRAGMA table_info(tasks)').all() as { name: string }[];
    if (!taskColumns.some(column => column.name === 'parent_task_id')) {
      db.exec('ALTER TABLE tasks ADD COLUMN parent_task_id TEXT REFERENCES tasks(id) ON DELETE CASCADE');
    }
    const deviationColumns = db.prepare('PRAGMA table_info(task_deviations)').all() as { name: string }[];
    if (deviationColumns.length && !deviationColumns.some(column => column.name === 'project_id')) {
      db.exec('ALTER TABLE task_deviations ADD COLUMN project_id TEXT REFERENCES projects(id) ON DELETE SET NULL');
    }
    db.exec(`
      CREATE INDEX IF NOT EXISTS idx_tasks_parent_task_id ON tasks(parent_task_id);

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

      CREATE TABLE IF NOT EXISTS multitask_repos (
        id TEXT PRIMARY KEY,
        parent_task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        child_task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        stage_order INTEGER NOT NULL DEFAULT 0,
        position INTEGER NOT NULL DEFAULT 0,
        approved INTEGER NOT NULL DEFAULT 0 CHECK(approved IN (0, 1)),
        approved_at TEXT,
        stale INTEGER NOT NULL DEFAULT 0 CHECK(stale IN (0, 1)),
        stale_reason TEXT,
        cleanup_files_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(cleanup_files_json)),
        handoff_summary TEXT NOT NULL DEFAULT '',
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
        updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
        UNIQUE(parent_task_id, project_id)
      );
      CREATE INDEX IF NOT EXISTS multitask_repos_child_task_id ON multitask_repos(child_task_id);
      CREATE INDEX IF NOT EXISTS multitask_repos_project_id ON multitask_repos(project_id);

      CREATE TABLE IF NOT EXISTS multitask_repo_snapshots (
        multitask_repo_id TEXT NOT NULL REFERENCES multitask_repos(id) ON DELETE CASCADE,
        upstream_task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        tree_hash TEXT NOT NULL,
        head_sha TEXT NOT NULL,
        updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
        PRIMARY KEY(multitask_repo_id, upstream_task_id)
      );
      CREATE INDEX IF NOT EXISTS multitask_repo_snapshots_upstream_task_id
        ON multitask_repo_snapshots(upstream_task_id);

      CREATE TABLE IF NOT EXISTS multitask_finish_runs (
        id TEXT PRIMARY KEY,
        parent_task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        status TEXT NOT NULL DEFAULT 'running' CHECK(status IN ('running', 'waiting', 'error', 'complete', 'cancelled')),
        cross_link_mrs INTEGER NOT NULL DEFAULT 0 CHECK(cross_link_mrs IN (0, 1)),
        current_index INTEGER NOT NULL DEFAULT 0,
        items_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(items_json)),
        warnings_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(warnings_json)),
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
        updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
      );
      CREATE INDEX IF NOT EXISTS multitask_finish_runs_parent_task_id
        ON multitask_finish_runs(parent_task_id);
    `);
  })();
}
