import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import Database from 'better-sqlite3';
import type {
  IterativeCheckedArea,
  IterativeCheckResult,
  IterativeDirection,
  IterativeFinding,
  IterativeIteration,
  IterativeRun,
} from '@contracts';

const CHECK_RESULT: IterativeCheckResult = {
  commandId: 'c1', label: 'unit tests', exitCode: 0, passed: true, durationMs: 120,
  summary: '42 passed', logId: 'log-1', metrics: { score: 10 }, metricDirection: 'higher_is_better',
};

function direction(id: string, position: number): IterativeDirection {
  return {
    id, title: `Direction ${id}`, scope: `scope-${id}`, lens: `lens-${id}`,
    status: 'pending', notes: `notes-${id}`, position,
  };
}

function iteration(id: string, number: number, overrides: Partial<IterativeIteration> = {}): IterativeIteration {
  return {
    id, number, kind: 'execute', directionId: 'd1', focus: `focus-${id}`, lens: 'correctness',
    strategy: 'stacking', baseSha: `base-${id}`, resultSha: `result-${id}`, altRef: null, sessionId: `session-${id}`,
    status: 'accepted', fixAttempts: 1, summary: `summary-${id}`, tradeOffs: `tradeoffs-${id}`,
    effectSummary: `effect-${id}`, effectImproved: true, pros: `pros-${id}`, cons: `cons-${id}`,
    coveredIndex: [`cover-${id}`], checks: [CHECK_RESULT], sanityWarnings: [`warning-${id}`],
    decisionReason: `reason-${id}`, createdAt: `2026-01-0${number} 10:00:00.000`, finishedAt: '2026-01-09 10:00:00.000',
    ...overrides,
  };
}

function finding(id: string, createdAt: string, overrides: Partial<IterativeFinding> = {}): IterativeFinding {
  return {
    id, iterationId: 'i1', title: `Finding ${id}`, category: 'security', severity: 'high',
    locations: [{ file: 'src/app.ts', startLine: 10, endLine: 12 }], description: `Description ${id}`,
    recommendation: `Fix ${id}`, status: 'open', linkedTaskIds: [], createdAt,
    ...overrides,
  };
}

function area(id: string, overrides: Partial<IterativeCheckedArea> = {}): IterativeCheckedArea {
  return { id, area: `Area ${id}`, note: `Note ${id}`, ...overrides };
}

function baseRun(taskId: string, projectId: string, overrides: Partial<IterativeRun> = {}): IterativeRun {
  return {
    id: `run-${taskId}`,
    taskId,
    projectId,
    goal: 'Optimize the cache',
    outputMode: 'code',
    constraints: 'Do not change the public API',
    extractedConstraints: 'Keep Node 22 compatibility',
    checkCommands: [{
      id: 'c1', label: 'unit tests', command: 'npm test', kind: 'test', heavy: true, source: 'developer',
    }],
    baselineChecks: [CHECK_RESULT],
    maxIterations: 5,
    maxFixAttempts: 3,
    maxNoProgress: 2,
    pauseAfterRecon: false,
    status: 'idle',
    phase: 'reconnaissance',
    currentIteration: 0,
    noProgressCount: 0,
    pauseRequested: false,
    orchestratorSessionId: null,
    baseCommit: 'base-commit',
    activeCheckpointSha: null,
    finalSummary: null,
    stopReason: null,
    finalReviewSessionId: null,
    finalReviewSummary: null,
    directions: [],
    iterations: [],
    findings: [],
    checkedAreas: [],
    createdAt: '2026-01-01 09:00:00.000',
    updatedAt: '2026-01-01 09:00:00.000',
    ...overrides,
  };
}

test('iterative tasks migration is idempotent and adds workspace mode', async () => {
  const { createTestDatabase } = await import('../support/database');
  const { migrate } = await import('../../infrastructure/db/schema');
  const db = createTestDatabase();
  try {
    migrate(db);
    migrate(db);
    const tables = (db.prepare("SELECT name FROM sqlite_master WHERE type='table'").all() as { name: string }[]).map(row => row.name);
    for (const table of ['iterative_runs', 'iterative_directions', 'iterative_iterations', 'iterative_findings', 'iterative_checked_areas']) {
      assert.ok(tables.includes(table), `missing table ${table}`);
    }
    const indexes = (db.prepare("SELECT name FROM sqlite_master WHERE type='index'").all() as { name: string }[]).map(row => row.name);
    for (const index of ['iterative_runs_task', 'iterative_runs_status', 'iterative_directions_run',
      'iterative_iterations_run', 'iterative_iterations_status', 'iterative_findings_run',
      'iterative_findings_status', 'iterative_checked_areas_run']) {
      assert.ok(indexes.includes(index), `missing index ${index}`);
    }
    const runColumns = (db.prepare('PRAGMA table_info(iterative_runs)').all() as { name: string }[]).map(column => column.name);
    for (const column of ['baseline_checks_json', 'extracted_constraints', 'final_review_session_id', 'final_review_summary']) {
      assert.ok(runColumns.includes(column), `missing iterative_runs column ${column}`);
    }
    const iterationColumns = (db.prepare('PRAGMA table_info(iterative_iterations)').all() as { name: string }[]).map(column => column.name);
    for (const column of ['effect_summary', 'effect_improved', 'pros', 'cons', 'covered_index_json']) {
      assert.ok(iterationColumns.includes(column), `missing iterative_iterations column ${column}`);
    }
    const workspaceColumns = (db.prepare('PRAGMA table_info(workspaces)').all() as { name: string }[]).map(column => column.name);
    assert.ok(workspaceColumns.includes('mode'));
    db.exec(`INSERT INTO projects(id,name,repo_path,kind) VALUES ('p','P','/p','project');
      INSERT INTO tasks(id,project_id,key) VALUES ('t','p','T'),('t2','p','T2'),('t3','p','T3');`);
    db.prepare('INSERT INTO workspaces(id,project_id,task_id,branch,base_branch,path,status) VALUES (?,?,?,?,?,?,?)')
      .run('w1', 'p', 't', 'feature/a', 'main', '/w', 'ready');
    assert.equal((db.prepare('SELECT mode FROM workspaces WHERE id=?').get('w1') as { mode: string }).mode, 'full');
    db.prepare('INSERT INTO workspaces(id,project_id,task_id,mode,branch,base_branch,path,status) VALUES (?,?,?,?,?,?,?,?)')
      .run('w2', 'p', 't2', 'readonly', '', 'main', '/w2', 'ready');
    assert.equal((db.prepare('SELECT mode FROM workspaces WHERE id=?').get('w2') as { mode: string }).mode, 'readonly');
    assert.throws(() => db.prepare('INSERT INTO workspaces(id,project_id,task_id,mode,branch,base_branch,path,status) VALUES (?,?,?,?,?,?,?,?)')
      .run('w3', 'p', 't3', 'other', '', 'main', '/w3', 'ready'));
  } finally {
    db.close();
  }

  // Upgrading an existing database adds the workspace mode column without losing rows.
  const { addIterativeTasks } = await import('../../infrastructure/db/migrations/028-iterative-tasks');
  const legacy = new Database(':memory:');
  legacy.pragma('foreign_keys = ON');
  try {
    legacy.exec(`
      CREATE TABLE projects (id TEXT PRIMARY KEY, name TEXT NOT NULL, repo_path TEXT NOT NULL);
      CREATE TABLE tasks (id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE, key TEXT NOT NULL);
      CREATE TABLE workspaces (
        id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id),
        task_id TEXT NOT NULL REFERENCES tasks(id), branch TEXT NOT NULL, base_branch TEXT NOT NULL,
        path TEXT NOT NULL, status TEXT NOT NULL, error TEXT NOT NULL DEFAULT '',
        setup_log TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL DEFAULT (datetime('now')), removed_at TEXT
      );
      INSERT INTO projects(id,name,repo_path) VALUES ('p','P','/p');
      INSERT INTO tasks(id,project_id,key) VALUES ('t','p','T');
      INSERT INTO workspaces(id,project_id,task_id,branch,base_branch,path,status)
        VALUES ('w','p','t','feature','main','/w','ready');
    `);
    addIterativeTasks(legacy);
    addIterativeTasks(legacy);
    assert.equal((legacy.prepare('SELECT mode FROM workspaces WHERE id=?').get('w') as { mode: string }).mode, 'full');
    assert.ok(legacy.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name='iterative_runs'").get());
  } finally {
    legacy.close();
  }
});

test('iterative run repository persists the aggregate, switches alternatives, converts findings and pauses interrupted runs', async () => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-iterative-'));
  process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');
  const { getDb, closeDb } = await import('../../infrastructure/db/schema');
  await import('../../core-services');
  const projects = await import('../../core/projects');
  const tasks = await import('../../core/tasks');
  const repo = await import('../../infrastructure/db/repositories/execution/iterative');
  try {
    const repoPath = path.join(temporary, 'repo');
    fs.mkdirSync(repoPath, { recursive: true });
    const project = projects.createProject({ name: 'Iterative', repo_path: repoPath, hide_from_git: false });
    const makeTask = (title: string) => tasks.createTask({ project_id: project.id, title });

    // Full aggregate round-trip with child ordering.
    const task = makeTask('Main run');
    const run = baseRun(task.id, project.id, {
      directions: [direction('d2', 2), direction('d1', 1)],
      iterations: [iteration('i2', 2), iteration('i1', 1)],
      findings: [finding('f2', '2026-01-02 10:00:00.000'), finding('f1', '2026-01-01 10:00:00.000')],
      checkedAreas: [area('a1'), area('a2')],
    });
    const created = repo.createIterativeRun(run);
    const sortedExpected: IterativeRun = {
      ...run,
      directions: [direction('d1', 1), direction('d2', 2)],
      iterations: [iteration('i1', 1), iteration('i2', 2)],
      findings: [finding('f1', '2026-01-01 10:00:00.000'), finding('f2', '2026-01-02 10:00:00.000')],
      checkedAreas: [area('a1'), area('a2')],
    };
    assert.deepEqual(created, sortedExpected);
    assert.deepEqual(repo.getIterativeRun(run.id), sortedExpected);
    assert.deepEqual(repo.getIterativeRunByTaskId(task.id), sortedExpected);

    // Partial run updates (status/phase/checkpoint/counters/final review) keep the aggregate intact.
    const updated = repo.updateIterativeRun(run.id, {
      status: 'running', phase: 'checking', currentIteration: 2, noProgressCount: 1, pauseRequested: true,
      activeCheckpointSha: 'checkpoint-1', finalReviewSessionId: 'review-session',
      finalReviewSummary: 'Looks good', extractedConstraints: 'Updated constrains',
      pauseAfterRecon: true, checkCommands: [], baselineChecks: [],
    });
    assert.ok(updated);
    assert.equal(updated.status, 'running');
    assert.equal(updated.phase, 'checking');
    assert.equal(updated.currentIteration, 2);
    assert.equal(updated.noProgressCount, 1);
    assert.equal(updated.pauseRequested, true);
    assert.equal(updated.pauseAfterRecon, true);
    assert.equal(updated.activeCheckpointSha, 'checkpoint-1');
    assert.equal(updated.finalReviewSessionId, 'review-session');
    assert.equal(updated.finalReviewSummary, 'Looks good');
    assert.equal(updated.extractedConstraints, 'Updated constrains');
    assert.deepEqual(updated.checkCommands, []);
    assert.deepEqual(updated.baselineChecks, []);
    assert.deepEqual(updated.iterations.map(item => item.id), ['i1', 'i2']);
    assert.equal(repo.updateIterativeRun('missing-run', { status: 'paused' }), null);

    // Directions are replaced atomically.
    const replaced = repo.replaceIterativeDirections(run.id, [direction('d3', 1), direction('d4', 2)]);
    assert.deepEqual(replaced?.directions.map(item => item.id), ['d3', 'd4']);

    // Iterations can be inserted, updated and upserted.
    const inserted = repo.insertIterativeIteration(run.id, iteration('i3', 3, {
      status: 'running', resultSha: null, finishedAt: null, decisionReason: undefined, effectImproved: undefined,
    }));
    assert.equal(inserted.id, 'i3');
    assert.equal(inserted.status, 'running');
    const changed = repo.updateIterativeIteration(run.id, { ...inserted, status: 'deciding', fixAttempts: 2, summary: 'changed' });
    assert.equal(changed.status, 'deciding');
    assert.equal(changed.fixAttempts, 2);
    assert.equal(changed.summary, 'changed');
    const upserted = repo.saveIterativeIteration(run.id, iteration('i3', 3, {
      status: 'accepted', fixAttempts: 2, summary: 'changed again', resultSha: 'result-i3',
    }));
    assert.equal(upserted.status, 'accepted');
    assert.equal(upserted.summary, 'changed again');
    assert.equal(repo.getIterativeRun(run.id)?.iterations.length, 3);

    // Alternative switch keeps refs and updates statuses and the active checkpoint.
    repo.updateIterativeRun(run.id, { activeCheckpointSha: 'head-a' });
    repo.saveIterativeIteration(run.id, iteration('i3', 3, {
      status: 'reverted', fixAttempts: 2, summary: 'changed again', resultSha: 'result-i3',
    }));
    repo.saveIterativeIteration(run.id, iteration('i1', 1, { status: 'accepted', altRef: null }));
    repo.saveIterativeIteration(run.id, iteration('i2', 2, {
      status: 'alternative', altRef: 'refs/plangent/iterative/task/i-2',
    }));
    const switched = repo.applyAlternativeSwitch({
      runId: run.id, targetIterationId: 'i2', previousIterationId: 'i1',
      preservedRef: 'refs/plangent/iterative/task/i-1', newHeadSha: 'head-b',
    });
    assert.equal(switched?.activeCheckpointSha, 'head-b');
    const afterSwitch = new Map(switched?.iterations.map(item => [item.id, item]));
    assert.equal(afterSwitch.get('i1')?.status, 'alternative');
    assert.equal(afterSwitch.get('i1')?.altRef, 'refs/plangent/iterative/task/i-1');
    assert.equal(afterSwitch.get('i2')?.status, 'accepted');
    assert.equal(afterSwitch.get('i2')?.altRef, 'refs/plangent/iterative/task/i-2');
    const switchedBack = repo.applyAlternativeSwitch({
      runId: run.id, targetIterationId: 'i1',
      preservedRef: 'refs/plangent/iterative/task/i-2b', newHeadSha: 'head-a2',
    });
    assert.equal(switchedBack?.activeCheckpointSha, 'head-a2');
    const afterBack = new Map(switchedBack?.iterations.map(item => [item.id, item]));
    assert.equal(afterBack.get('i2')?.status, 'alternative');
    assert.equal(afterBack.get('i2')?.altRef, 'refs/plangent/iterative/task/i-2b');
    assert.equal(afterBack.get('i1')?.status, 'accepted');
    assert.equal(afterBack.get('i1')?.altRef, 'refs/plangent/iterative/task/i-1');

    // Findings and checked areas: add, convert atomically, consolidate and replace.
    repo.addIterativeFindings(run.id, [finding('f3', '2026-01-03 10:00:00.000'), finding('f4', '2026-01-04 10:00:00.000')]);
    assert.deepEqual(repo.getIterativeRun(run.id)?.findings.map(item => item.id), ['f1', 'f2', 'f3', 'f4']);
    repo.addIterativeCheckedAreas(run.id, [area('a3'), area('a4')]);
    assert.deepEqual(repo.getIterativeRun(run.id)?.checkedAreas.map(item => item.id), ['a1', 'a2', 'a3', 'a4']);
    const otherTask = makeTask('Created from finding');
    const converted = repo.markFindingsConverted(run.id, ['f1', 'f2'], [otherTask.id, otherTask.id]);
    const convertedMap = new Map(converted?.findings.map(item => [item.id, item]));
    assert.equal(convertedMap.get('f1')?.status, 'converted');
    assert.deepEqual(convertedMap.get('f1')?.linkedTaskIds, [otherTask.id]);
    assert.equal(convertedMap.get('f2')?.status, 'converted');
    assert.equal(convertedMap.get('f3')?.status, 'open');
    const secondTask = makeTask('Second task');
    const reconverted = repo.markFindingsConverted(run.id, ['f1'], secondTask.id);
    const reconvertedF1 = reconverted?.findings.find(item => item.id === 'f1');
    assert.equal(reconvertedF1?.status, 'converted');
    assert.deepEqual(reconvertedF1?.linkedTaskIds, [otherTask.id, secondTask.id]);

    const consolidated = repo.consolidateIterativeFindings(run.id, [
      finding('f1', '2026-01-01 10:00:00.000', { title: 'Consolidated f1', status: 'open', linkedTaskIds: [] }),
      finding('f3', '2026-01-03 10:00:00.000', { title: 'Consolidated f3' }),
      finding('f5', '2026-01-05 10:00:00.000', { title: 'New finding' }),
    ]);
    assert.deepEqual(consolidated?.findings.map(item => item.id), ['f1', 'f3', 'f5']);
    const consolidatedMap = new Map(consolidated?.findings.map(item => [item.id, item]));
    assert.equal(consolidatedMap.get('f1')?.title, 'Consolidated f1');
    assert.equal(consolidatedMap.get('f1')?.status, 'converted');
    assert.deepEqual(consolidatedMap.get('f1')?.linkedTaskIds, [otherTask.id, secondTask.id]);
    assert.equal(consolidatedMap.get('f5')?.status, 'open');
    const consolidatedAreas = repo.consolidateIterativeCheckedAreas(run.id, [
      area('a2', { note: 'Updated note' }), area('a5'),
    ]);
    assert.deepEqual(consolidatedAreas?.checkedAreas, [
      { id: 'a2', area: 'Area a2', note: 'Updated note' },
      { id: 'a5', area: 'Area a5', note: 'Note a5' },
    ]);

    // Full aggregate save replaces nested arrays.
    const saved = repo.saveIterativeRun({
      ...sortedExpected,
      goal: 'Saved goal',
      directions: [direction('d9', 1)],
      iterations: [iteration('i9', 1)],
      findings: [finding('f9', '2026-01-09 10:00:00.000')],
      checkedAreas: [area('a9')],
    });
    assert.equal(saved.goal, 'Saved goal');
    assert.deepEqual(saved.directions.map(item => item.id), ['d9']);
    assert.deepEqual(saved.iterations.map(item => item.id), ['i9']);
    assert.deepEqual(saved.findings.map(item => item.id), ['f9']);
    assert.deepEqual(saved.checkedAreas.map(item => item.id), ['a9']);

    // Deleting the task cascades to the run and all nested tables.
    const cascadeTask = makeTask('Cascade run');
    const cascadeRun = repo.createIterativeRun(baseRun(cascadeTask.id, project.id, {
      id: 'run-cascade',
      directions: [direction('cd', 1)],
      iterations: [iteration('ci', 1)],
      findings: [finding('cf', '2026-01-01 10:00:00.000')],
      checkedAreas: [area('ca')],
    }));
    assert.equal(repo.getIterativeRun(cascadeRun.id)?.id, cascadeRun.id);
    getDb().prepare('DELETE FROM tasks WHERE id=?').run(cascadeTask.id);
    assert.equal(repo.getIterativeRun(cascadeRun.id), null);
    for (const table of ['iterative_runs', 'iterative_directions', 'iterative_iterations', 'iterative_findings', 'iterative_checked_areas']) {
      const column = table === 'iterative_runs' ? 'id' : 'run_id';
      const count = (getDb().prepare(`SELECT count(*) AS count FROM ${table} WHERE ${column}=?`).get(cascadeRun.id) as { count: number }).count;
      assert.equal(count, 0, `${table} rows survived task deletion`);
    }

    // Interrupted active runs are paused and their unfinished iterations fail with a reason.
    repo.updateIterativeRun(run.id, { status: 'stopped', phase: 'done' });
    const runningTask = makeTask('Running run');
    const runningRun = repo.createIterativeRun(baseRun(runningTask.id, project.id, {
      id: 'run-running', status: 'running', phase: 'executing', baseCommit: 'base-running',
      activeCheckpointSha: 'checkpoint-running', outputMode: 'code',
      iterations: [
        iteration('ri1', 1, { status: 'running' }),
        iteration('ri2', 2, { status: 'accepted' }),
      ],
    }));
    const waitingTask = makeTask('Waiting run');
    const waitingRun = repo.createIterativeRun(baseRun(waitingTask.id, project.id, {
      id: 'run-waiting', status: 'waiting_developer', phase: 'executing', baseCommit: 'base-waiting',
      activeCheckpointSha: 'checkpoint-waiting', outputMode: 'report',
      iterations: [iteration('wi1', 1, { status: 'deciding' })],
    }));
    const finishedTask = makeTask('Finished run');
    const finishedRun = repo.createIterativeRun(baseRun(finishedTask.id, project.id, {
      id: 'run-finished', status: 'finished', phase: 'done',
      iterations: [iteration('fi1', 1, { status: 'accepted' })],
    }));
    const interrupted = repo.pauseInterruptedRuns();
    assert.deepEqual(interrupted.map(item => item.runId).sort(), [runningRun.id, waitingRun.id].sort());
    const runningEntry = interrupted.find(item => item.runId === runningRun.id);
    assert.deepEqual(runningEntry, {
      runId: runningRun.id, taskId: runningTask.id, outputMode: 'code',
      baseCommit: 'base-running', activeCheckpointSha: 'checkpoint-running',
    });
    const waitingEntry = interrupted.find(item => item.runId === waitingRun.id);
    assert.equal(waitingEntry?.activeCheckpointSha, 'checkpoint-waiting');
    const pausedRunning = repo.getIterativeRun(runningRun.id);
    assert.equal(pausedRunning?.status, 'paused');
    assert.equal(pausedRunning?.iterations.find(item => item.id === 'ri1')?.status, 'failed');
    assert.equal(pausedRunning?.iterations.find(item => item.id === 'ri1')?.decisionReason, 'Прервано перезапуском сервера');
    assert.ok(pausedRunning?.iterations.find(item => item.id === 'ri1')?.finishedAt);
    assert.equal(pausedRunning?.iterations.find(item => item.id === 'ri2')?.status, 'accepted');
    const pausedWaiting = repo.getIterativeRun(waitingRun.id);
    assert.equal(pausedWaiting?.status, 'paused');
    assert.equal(pausedWaiting?.iterations[0].status, 'failed');
    assert.equal(repo.getIterativeRun(finishedRun.id)?.status, 'finished');
    assert.equal(repo.getIterativeRun(finishedRun.id)?.iterations[0].status, 'accepted');
    assert.deepEqual(repo.pauseInterruptedRuns(), []);
  } finally {
    closeDb();
    fs.rmSync(temporary, { recursive: true, force: true });
  }
});
