import test from 'node:test';
import assert from 'node:assert/strict';
import Database from 'better-sqlite3';
import { migrate } from '../../infrastructure/db/schema';

function openDatabase(): Database.Database {
  const db = new Database(':memory:');
  db.pragma('foreign_keys = ON');
  return db;
}

function columns(db: Database.Database, table: string): string[] {
  return (db.prepare(`PRAGMA table_info(${table})`).all() as { name: string }[]).map(column => column.name);
}

function count(db: Database.Database, table: string): number {
  return (db.prepare(`SELECT count(*) AS count FROM ${table}`).get() as { count: number }).count;
}

function assertMultitaskSchema(db: Database.Database): void {
  assert.ok(columns(db, 'tasks').includes('parent_task_id'));
  assert.ok(columns(db, 'tasks').includes('repo_branches_json'));
  const indexList = db.prepare('PRAGMA index_list(tasks)').all() as { name: string }[];
  const indexedColumns = indexList.map(index =>
    (db.prepare(`PRAGMA index_info(${JSON.stringify(index.name)})`).all() as { name: string }[]).map(column => column.name));
  assert.ok(indexedColumns.some(names => names.join(',') === 'parent_task_id'), 'expected an index on tasks(parent_task_id)');

  assert.deepEqual(columns(db, 'group_repo_links'), [
    'id', 'group_id', 'upstream_project_id', 'target_project_id', 'position',
    'copy_files_json', 'after_complete', 'before_start', 'before_finish', 'created_at', 'updated_at',
  ]);
  assert.deepEqual(columns(db, 'multitask_repos'), [
    'id', 'parent_task_id', 'child_task_id', 'project_id', 'stage_order', 'position',
    'approved', 'approved_at', 'stale', 'stale_reason', 'cleanup_files_json', 'handoff_summary',
    'created_at', 'updated_at',
  ]);
  assert.deepEqual(columns(db, 'multitask_repo_snapshots'), [
    'multitask_repo_id', 'upstream_task_id', 'tree_hash', 'head_sha', 'updated_at',
  ]);
  assert.deepEqual(columns(db, 'multitask_finish_runs'), [
    'id', 'parent_task_id', 'status', 'cross_link_mrs', 'current_index', 'items_json',
    'warnings_json', 'created_at', 'updated_at',
  ]);
}

function seedMultitask(db: Database.Database): void {
  db.exec(`
    INSERT INTO projects (id, name, repo_path, kind) VALUES
      ('group', 'Group', '/group', 'group'),
      ('repo', 'Repo', '/repo', 'project'),
      ('upstream', 'Upstream', '/upstream', 'project');
    INSERT INTO tasks (id, project_id, key, title) VALUES
      ('parent', 'group', 'M-1', 'Multitask'),
      ('child-1', 'repo', 'R-1', 'Child 1'),
      ('child-2', 'upstream', 'U-1', 'Child 2');
    UPDATE tasks SET parent_task_id = 'parent' WHERE id IN ('child-1', 'child-2');
    INSERT INTO group_repo_links (id, group_id, upstream_project_id, target_project_id)
      VALUES ('link', 'group', 'upstream', 'repo');
    INSERT INTO multitask_repos (id, parent_task_id, child_task_id, project_id, stage_order, position) VALUES
      ('mr-1', 'parent', 'child-1', 'repo', 1, 0),
      ('mr-2', 'parent', 'child-2', 'upstream', 0, 0);
    INSERT INTO multitask_repo_snapshots (multitask_repo_id, upstream_task_id, tree_hash, head_sha)
      VALUES ('mr-1', 'child-2', 'tree', 'head');
    INSERT INTO multitask_finish_runs (id, parent_task_id, status)
      VALUES ('finish', 'parent', 'running');
  `);
}

test('multitasks migration creates columns and tables on a fresh database and is idempotent', () => {
  const db = openDatabase();
  try {
    migrate(db);
    migrate(db);
    assertMultitaskSchema(db);
  } finally { db.close(); }
});

test('multitasks migration upgrades an existing database without losing rows', () => {
  const db = openDatabase();
  try {
    db.exec(`
      CREATE TABLE projects (
        id TEXT PRIMARY KEY, name TEXT NOT NULL, repo_path TEXT NOT NULL,
        default_agent_id TEXT, config TEXT NOT NULL DEFAULT '{}',
        hide_from_git INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE TABLE tasks (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        key TEXT NOT NULL, title TEXT, description TEXT, jira_url TEXT, branch_name TEXT,
        status TEXT NOT NULL DEFAULT 'open', created_at TEXT NOT NULL DEFAULT (datetime('now')),
        UNIQUE(project_id, key)
      );
      INSERT INTO projects (id, name, repo_path) VALUES ('p', 'Project', '/p');
      INSERT INTO tasks (id, project_id, key, title) VALUES ('t', 'p', 'T-1', 'Existing');
    `);
    migrate(db);
    const upgraded = db.prepare('SELECT id, parent_task_id FROM tasks').all();
    migrate(db);
    assertMultitaskSchema(db);
    assert.deepEqual(upgraded, [{ id: 't', parent_task_id: null }]);
    assert.deepEqual(db.prepare('SELECT id, parent_task_id FROM tasks').all(), upgraded);
  } finally { db.close(); }
});

test('multitasks tables enforce uniqueness and cascade deletes', () => {
  const db = openDatabase();
  try {
    migrate(db);
    seedMultitask(db);
    assert.throws(() => db.prepare(`INSERT INTO group_repo_links
      (id, group_id, upstream_project_id, target_project_id) VALUES ('duplicate', 'group', 'upstream', 'repo')`).run(),
      /UNIQUE constraint failed/);
    assert.throws(() => db.prepare(`INSERT INTO multitask_repos
      (id, parent_task_id, child_task_id, project_id) VALUES ('duplicate', 'parent', 'child-2', 'upstream')`).run(),
      /UNIQUE constraint failed/);
    assert.throws(() => db.prepare(`INSERT INTO multitask_finish_runs (id, parent_task_id, status)
      VALUES ('bad', 'parent', 'unknown')`).run(), /CHECK constraint failed/);

    db.prepare("DELETE FROM tasks WHERE id = 'parent'").run();
    assert.equal(count(db, 'tasks'), 0);
    assert.equal(count(db, 'multitask_repos'), 0);
    assert.equal(count(db, 'multitask_repo_snapshots'), 0);
    assert.equal(count(db, 'multitask_finish_runs'), 0);

    db.prepare("DELETE FROM projects WHERE id = 'group'").run();
    assert.equal(count(db, 'group_repo_links'), 0);
    assert.deepEqual(db.pragma('foreign_key_check'), []);
  } finally { db.close(); }
});
