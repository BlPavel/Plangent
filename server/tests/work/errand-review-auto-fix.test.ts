import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import Database from 'better-sqlite3';
import type { CodeReviewAutoFixConfig } from '../../../contracts';

test('task review_auto_fix migration, errand validation and persistence across SQLite reopening', async t => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-review-auto-fix-'));
  const previous = process.env.PLANGENT_DATA_DIR;
  process.env.PLANGENT_DATA_DIR = directory;
  t.after(() => {
    if (previous === undefined) delete process.env.PLANGENT_DATA_DIR;
    else process.env.PLANGENT_DATA_DIR = previous;
    fs.rmSync(directory, { recursive: true, force: true });
  });

  const legacy = new Database(path.join(directory, 'plangent.db'));
  try {
    legacy.pragma('foreign_keys = OFF');
    legacy.exec(`
      CREATE TABLE projects (id TEXT PRIMARY KEY, name TEXT NOT NULL, repo_path TEXT NOT NULL,
        default_agent_id TEXT REFERENCES agents(id), config TEXT NOT NULL DEFAULT '{}',
        hide_from_git INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL DEFAULT (datetime('now')));
      CREATE TABLE tasks (id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        key TEXT NOT NULL, title TEXT, description TEXT, jira_url TEXT, branch_name TEXT,
        status TEXT NOT NULL DEFAULT 'open', created_at TEXT NOT NULL DEFAULT (datetime('now')), UNIQUE(project_id, key));
      INSERT INTO projects (id, name, repo_path) VALUES ('legacy-project', 'Legacy project', '/legacy');
      INSERT INTO tasks (id, project_id, key, title) VALUES ('legacy-task', 'legacy-project', 'LEG-1', 'Old task');
    `);
  } finally {
    legacy.close();
  }

  await import('../../core-services');
  const { closeDb, getDb, migrate } = await import('../../infrastructure/db/schema');
  const { addTaskReviewAutoFix } = await import('../../infrastructure/db/migrations/028-task-review-auto-fix');
  const { getTask, listTasks } = await import('../../core/tasks');
  const { createErrand } = await import('../../core/work/errands');
  const { createAgent } = await import('../../core/agents');
  const { createProject } = await import('../../core/projects');
  const { DomainError } = await import('../../models/domain-error');

  try {
    const db = getDb();
    const taskColumns = () => (db.prepare('PRAGMA table_info(tasks)').all() as { name: string }[]).map(column => column.name);

    assert.equal(taskColumns().filter(name => name === 'review_auto_fix').length, 1);
    addTaskReviewAutoFix(db);
    migrate(db);
    assert.equal(taskColumns().filter(name => name === 'review_auto_fix').length, 1, 'migration 028 is idempotent');
    assert.equal(getTask('legacy-task')?.review_auto_fix, null, 'legacy task reads a null auto-fix config');

    const agent = await createAgent({ name: 'Auto-fix fixture', command: process.execPath, acp_command: process.execPath });
    const repo = path.join(directory, 'repo');
    fs.mkdirSync(repo);
    const project = createProject({ name: 'Auto-fix project', repo_path: repo, default_agent_id: agent.id });

    const valid: CodeReviewAutoFixConfig = {
      enabled: true,
      iterations: 3,
      target: 'new',
      agent_id: agent.id,
      model: ' model-x ',
      effort: 'high',
      policy: 'allow-edits',
      config: { temperature: '0' },
      session_mode: 'reuse',
      per_iteration: [
        { target: 'work', policy: 'ask' },
        { target: 'new', agent_id: agent.id, model: ' second-model ' },
      ],
    };
    const tasksBefore = listTasks(project.id).length;
    const rejects = async (patch: Partial<CodeReviewAutoFixConfig>, pattern: RegExp) => {
      await assert.rejects(createErrand(project.id, { title: 'Invalid auto-fix', agent_id: agent.id, review_auto_fix: { ...valid, ...patch } as never }),
        (error: unknown) => {
          assert.ok(error instanceof DomainError, 'expected DomainError: ' + String(error));
          assert.equal(error.status, 400);
          assert.match(error.message, pattern);
          return true;
        });
    };
    await rejects({ iterations: 0 }, /Invalid review_auto_fix iterations/);
    await rejects({ iterations: 11 }, /Invalid review_auto_fix iterations/);
    await rejects({ iterations: 1.5 }, /Invalid review_auto_fix iterations/);
    await rejects({ target: 'author' as never }, /Invalid review_auto_fix target/);
    await rejects({ agent_id: 'missing-agent' }, /Агент-исправитель не найден/);
    await rejects({ session_mode: 'other' as never }, /Invalid review_auto_fix session_mode/);
    await rejects({ policy: 'read-only' as never }, /Invalid review_auto_fix policy/);
    await rejects({ per_iteration: [...valid.per_iteration!, { target: 'work' }, { target: 'new' }] }, /Invalid review_auto_fix per_iteration/);
    await rejects({ per_iteration: [{ target: 'work' }, { target: 'new', agent_id: 'missing-agent' }] }, /Агент-исправитель не найден/);
    assert.equal(listTasks(project.id).length, tasksBefore, 'invalid configs create no errand');

    const expected = {
      target: 'new',
      agent_id: agent.id,
      model: 'model-x',
      effort: 'high',
      policy: 'allow-edits',
      config: { temperature: '0' },
      enabled: true,
      iterations: 3,
      session_mode: 'reuse',
      per_iteration: [
        { target: 'work', policy: 'ask' },
        { target: 'new', agent_id: agent.id, model: 'second-model' },
      ],
    };
    let errandId = '';
    // The fixture project has no base branch: preparation stops after the task and its auto-fix settings are saved.
    await assert.rejects(
      createErrand(project.id, { title: 'Errand with auto-fix', agent_id: agent.id, review_auto_fix: valid }, task => { errandId = task.id; }),
      /Выберите базовую ветку/,
    );
    assert.ok(errandId);
    const saved = getTask(errandId)!;
    assert.equal(saved.kind, 'errand');
    assert.deepEqual(saved.review_auto_fix, expected);

    closeDb();
    const reopenedDb = getDb();
    const persisted = getTask(errandId)!;
    assert.equal(persisted.kind, 'errand');
    assert.deepEqual(persisted.review_auto_fix, expected);
    addTaskReviewAutoFix(reopenedDb);
    migrate(reopenedDb);
    assert.equal((reopenedDb.prepare('PRAGMA table_info(tasks)').all() as { name: string }[])
      .filter(column => column.name === 'review_auto_fix').length, 1);
    assert.deepEqual(getTask(errandId)!.review_auto_fix, expected);

    reopenedDb.prepare('UPDATE tasks SET review_auto_fix=? WHERE id=?').run('{broken', errandId);
    assert.equal(getTask(errandId)!.review_auto_fix, null, 'corrupted JSON reads as null');
  } finally {
    closeDb();
  }
});
