import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import Database from 'better-sqlite3';
import type { IterativeRun, Task, Workspace } from '../../models';
import { computeWorkState } from '../../core/work/state';

const baseTask: Task = {
  id: 't', project_id: 'p', key: 'T', kind: 'task', status: 'open', auto_review: false,
  closed_at: null, close_reason: null, origin_task_id: null, created_at: '',
};
const fullWorkspace: Workspace = {
  id: 'w', project_id: 'p', task_id: 't', mode: 'full', branch: 'feature/t', base_branch: 'main',
  path: '/w', port_slot: 1, status: 'ready', setup_done: 1, error: '', setup_log: '', created_at: '', removed_at: null,
};
const readonlyWorkspace: Workspace = { ...fullWorkspace, mode: 'readonly', branch: '', port_slot: 0 };
const baseRun: IterativeRun = {
  id: 'run', taskId: 't', projectId: 'p', goal: 'Goal', outputMode: 'code', constraints: '',
  extractedConstraints: '', checkCommands: [], baselineChecks: [], maxIterations: 3, maxFixAttempts: 2,
  maxNoProgress: 2, pauseAfterRecon: false, status: 'idle', phase: 'reconnaissance', currentIteration: 0,
  noProgressCount: 0, pauseRequested: false, orchestratorSessionId: null, baseCommit: null,
  activeCheckpointSha: null, finalSummary: null, stopReason: null, finalReviewSessionId: null,
  finalReviewSummary: null, directions: [], iterations: [], findings: [], checkedAreas: [],
  createdAt: '', updatedAt: '',
};

test('computeWorkState maps iterative run lifecycle onto the execution and check stages', () => {
  const task: Task = { ...baseTask, kind: 'iterative' };
  const state = (run: Partial<IterativeRun>, workspace = fullWorkspace) =>
    computeWorkState({ task, workspace, iterativeRun: { ...baseRun, ...run } });
  const idle = state({});
  assert.deepEqual([idle.stage, idle.group, idle.status, idle.canCheck, idle.agentWorking],
    ['execution', 'attention', 'waiting', false, false]);
  assert.match(idle.text, /готов/);

  const running = state({ status: 'running', phase: 'executing', currentIteration: 1 });
  assert.deepEqual([running.stage, running.group, running.status, running.agentWorking],
    ['execution', 'working', 'running', true]);
  assert.match(running.text, /Итерация 1 из 3/);
  assert.match(running.text, /Исполнитель/);
  assert.equal(running.canCheck, false);

  const waiting = state({ status: 'waiting_developer', phase: 'executing' });
  assert.deepEqual([waiting.stage, waiting.group, waiting.status, waiting.agentWorking, waiting.action],
    ['execution', 'attention', 'waiting', false, 'chat']);
  assert.equal(waiting.counts.waiting, 1);

  const paused = state({ status: 'paused', phase: 'paused_recon' });
  assert.deepEqual([paused.stage, paused.group, paused.status], ['execution', 'attention', 'waiting']);
  assert.match(paused.text, /Пауза после разведки/);

  const failed = state({ status: 'failed', stopReason: 'boom' });
  assert.deepEqual([failed.stage, failed.group, failed.status, failed.canCheck], ['execution', 'attention', 'failed', false]);
  assert.equal(failed.text, 'boom');

  const reviewing = state({ status: 'running', phase: 'reviewing' });
  assert.deepEqual([reviewing.stage, reviewing.group, reviewing.status], ['check', 'working', 'reviewing']);

  const finished = state({ status: 'finished', phase: 'done' });
  assert.deepEqual([finished.stage, finished.group, finished.status, finished.canCheck, finished.action, finished.actionLabel],
    ['check', 'attention', 'ready', true, 'check', 'Проверить']);

  const reportFinished = state({ status: 'finished', phase: 'done', outputMode: 'report' }, readonlyWorkspace);
  assert.deepEqual([reportFinished.stage, reportFinished.status, reportFinished.canCheck, reportFinished.actionLabel],
    ['check', 'ready', true, 'Отчёт']);
  assert.equal(reportFinished.hasBranch, false);
  assert.equal(state({}, readonlyWorkspace).hasBranch, false);
  assert.equal(state({}, fullWorkspace).hasBranch, true);

  const closed = computeWorkState({
    task: { ...task, status: 'done', closed_at: 'now' },
    workspace: fullWorkspace,
    iterativeRun: { ...baseRun, status: 'finished' },
  });
  assert.deepEqual([closed.stage, closed.group, closed.status], ['done', 'done', 'closed']);
});

test('iterative migration extends the task kind constraint without losing dependent rows', async () => {
  const db = new Database(':memory:');
  db.pragma('foreign_keys = ON');
  try {
    db.exec(`
      CREATE TABLE projects (id TEXT PRIMARY KEY, name TEXT NOT NULL, repo_path TEXT NOT NULL);
      CREATE TABLE tasks (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        key TEXT NOT NULL,
        kind TEXT NOT NULL DEFAULT 'task' CHECK(kind IN ('task','errand')),
        UNIQUE(project_id, key)
      );
      CREATE INDEX idx_tasks_kind ON tasks(kind);
      CREATE TABLE workspaces (
        id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id),
        task_id TEXT NOT NULL REFERENCES tasks(id), branch TEXT NOT NULL, base_branch TEXT NOT NULL,
        path TEXT NOT NULL, status TEXT NOT NULL, error TEXT NOT NULL DEFAULT '',
        setup_log TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL DEFAULT (datetime('now')), removed_at TEXT
      );
      CREATE TABLE task_children (id TEXT PRIMARY KEY, task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE);
      INSERT INTO projects(id,name,repo_path) VALUES ('p','P','/p');
      INSERT INTO tasks(id,project_id,key,kind) VALUES ('t','p','T','errand');
      INSERT INTO task_children(id,task_id) VALUES ('c','t');
    `);
    const { addIterativeTasks } = await import('../../infrastructure/db/migrations/028-iterative-tasks');
    addIterativeTasks(db);
    addIterativeTasks(db);
    assert.equal((db.prepare('SELECT kind FROM tasks WHERE id=?').get('t') as { kind: string }).kind, 'errand');
    assert.equal((db.prepare('SELECT task_id FROM task_children WHERE id=?').get('c') as { task_id: string }).task_id, 't');
    db.prepare("INSERT INTO tasks(id,project_id,key,kind) VALUES ('i','p','I','iterative')").run();
    assert.equal((db.prepare('SELECT kind FROM tasks WHERE id=?').get('i') as { kind: string }).kind, 'iterative');
    assert.throws(() => db.prepare("INSERT INTO tasks(id,project_id,key,kind) VALUES ('x','p','X','other')").run());
    assert.ok(db.prepare("SELECT name FROM sqlite_master WHERE type='index' AND name='idx_tasks_kind'").get());
    db.prepare("DELETE FROM tasks WHERE id='t'").run();
    assert.equal(db.prepare("SELECT id FROM task_children WHERE id='c'").get(), undefined);
  } finally {
    db.close();
  }
});

test('iterative work lifecycle: workEntry reflects run status, closing is blocked while active and keeps report artifacts', async () => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-iterative-work-'));
  process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');
  const git = (cwd: string, ...args: string[]) => execFileSync('git', ['-c', 'core.autocrlf=false', ...args], {
    cwd, encoding: 'utf8', windowsHide: true, stdio: 'pipe',
  }).trim();
  const { closeDb } = await import('../../infrastructure/db/schema');
  await import('../../core-services');
  const { initializeAgentPresets } = await import('../../core/settings');
  const agents = await import('../../core/agents');
  const projects = await import('../../core/projects');
  const work = await import('../../core/work');
  const execution = await import('../../core/execution');
  const repository = await import('../../infrastructure/db/repositories/execution/iterative');
  const { updateInternalRef } = await import('../../infrastructure/git/operations');
  const { createTask } = await import('../../core/tasks');
  const taskFiles = await import('../../core/tasks/task-files');
  const files = await import('../../core/files');

  initializeAgentPresets();
  agents.initSessions();
  execution.initQueues();
  const repo = path.join(temporary, 'repo');
  fs.mkdirSync(repo, { recursive: true });
  git(repo, 'init', '-b', 'main');
  git(repo, 'config', 'user.name', 'Iterative Work Test');
  git(repo, 'config', 'user.email', 'iterative-work@example.invalid');
  git(repo, 'config', 'core.autocrlf', 'false');
  fs.writeFileSync(path.join(repo, 'app.txt'), 'base\n');
  git(repo, 'add', '-A');
  git(repo, 'commit', '-q', '-m', 'base');
  const baseSha = git(repo, 'rev-parse', 'HEAD');
  const remote = path.join(temporary, 'remote.git');
  git(temporary, 'init', '--bare', remote);
  git(repo, 'remote', 'add', 'origin', remote);
  git(repo, 'push', '-u', 'origin', 'main');
  const project = projects.createProject({ name: 'Iterative work', repo_path: repo, git_settings: { base_branch: 'main' } });
  const watched: string[] = [];

  try {
    const created = await work.createIterativeTask(project.id, {
      title: 'Iterative work code', goal: 'Improve app', max_iterations: 3, output_mode: 'code', auto_start: false,
    });
    watched.push(created.task.id);
    let state = work.workEntry(created.task.id).state;
    assert.equal(created.task.kind, 'iterative');
    assert.deepEqual([state.stage, state.status, state.group, state.canCheck], ['execution', 'waiting', 'attention', false]);

    repository.updateIterativeRun(created.run.id, { status: 'running', phase: 'executing', currentIteration: 1 });
    state = work.workEntry(created.task.id).state;
    assert.deepEqual([state.stage, state.status, state.group, state.agentWorking], ['execution', 'running', 'working', true]);
    await assert.rejects(work.closeWork(created.task.id), /остановите итеративный прогон/);

    const workspace = work.workEntry(created.task.id).workspace!;
    const ref = `refs/plangent/iterative/${created.task.id}/alt-1`;
    await updateInternalRef(workspace.path, { update: { name: ref, target: baseSha } });
    assert.equal(git(workspace.path, 'for-each-ref', '--format=%(refname)', ref), ref);
    repository.updateIterativeRun(created.run.id, { status: 'finished', phase: 'done' });
    state = work.workEntry(created.task.id).state;
    assert.deepEqual([state.stage, state.status, state.canCheck, state.action], ['check', 'ready', true, 'check']);
    await work.closeWork(created.task.id, { discard: false });
    assert.equal(work.workEntry(created.task.id).state.stage, 'done');
    assert.equal(git(repo, 'for-each-ref', '--format=%(refname)', `refs/plangent/iterative/${created.task.id}/`), '');

    const report = await work.createIterativeTask(project.id, {
      title: 'Iterative work report', goal: 'Audit app', max_iterations: 2,
      output_mode: 'report', base_branch: 'main', auto_start: false,
    });
    watched.push(report.task.id);
    const reportWorkspace = work.workEntry(report.task.id).workspace!;
    assert.equal(reportWorkspace.mode, 'readonly');
    assert.equal(work.workEntry(report.task.id).state.hasBranch, false);
    repository.updateIterativeRun(report.run.id, { status: 'finished', phase: 'done' });
    const reportArtifact = path.join(repo, '.plangent', report.task.key, 'iterative-report.md');
    taskFiles.materializeIterativeReport(report.task, repo, '# Отчёт\n\nНаходка X\n');
    assert.equal(fs.existsSync(reportArtifact), true);
    const headBefore = git(repo, 'rev-parse', 'HEAD');
    const refsBefore = git(repo, 'for-each-ref', '--format=%(refname)');
    // A dirty readonly checkout is discarded on close without touching repository state.
    fs.writeFileSync(path.join(reportWorkspace.path, 'stray.txt'), 'stray\n');
    await work.closeWork(report.task.id, { discard: false });
    assert.equal(fs.existsSync(reportWorkspace.path), false);
    assert.equal(fs.existsSync(reportArtifact), true);
    assert.match(fs.readFileSync(reportArtifact, 'utf8'), /Находка X/);
    assert.equal(git(repo, 'rev-parse', 'HEAD'), headBefore);
    assert.equal(git(repo, 'for-each-ref', '--format=%(refname)'), refsBefore);
    assert.equal(work.workEntry(report.task.id).state.stage, 'done');

    // Plain tasks keep their existing close behavior.
    const plain = createTask({ project_id: project.id, title: 'Plain task' });
    const closed = await work.closeWork(plain.id);
    assert.equal(closed.status, 'done');
  } finally {
    closeDb();
    for (const id of watched) taskFiles.stopWatchAnalysis(id);
    files.shutdownFiles();
  }
});
