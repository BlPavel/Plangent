import test from 'node:test';
import assert from 'node:assert/strict';
import { getDb } from '../../infrastructure/db/schema';
import { migrate } from '../../infrastructure/db/migrations/001-schema';
import { DomainError } from '../../models/domain-error';
import type { CycleMetricsSummary, CyclePassportEntry, CycleRecommendation, FeedbackCardDraft } from '../../models/feedback';
import {
  insertRawFeedback,
  upsertConfirmedRaw,
  deleteUnprocessedRawByOrigin,
  getRawBatch,
  countUnprocessedRaw,
  cleanupRawFeedback,
  commitExtractionBatch,
  listFeedbackCards,
  listFeedbackCategories,
  pruneFeedbackCards,
  getOrCreateActiveCycle,
  getActiveCycle,
  getCycle,
  listCycles,
  updateCyclePassport,
  updateCycleRecommendations,
  updateCycleSummary,
  closeCycleTransaction,
  upsertCycleTask,
  listCycleTasks,
  createRunForActiveCycle,
  getActiveFeedbackRun,
  getFeedbackRun,
  updateFeedbackRun,
  failInterruptedRuns,
  listFeedbackRuns,
  getLatestFeedbackRun,
} from '../../infrastructure/db/repositories/feedback';

function resetStorage(): void {
  getDb().exec(`
    DELETE FROM feedback_runs;
    DELETE FROM feedback_cycle_tasks;
    DELETE FROM feedback_cards;
    DELETE FROM feedback_raw;
    DELETE FROM feedback_cycles;
    DELETE FROM app_settings WHERE key LIKE 'feedback_settings%';
  `);
}

function emptySummary(tasks = 0): CycleMetricsSummary {
  return {
    tasks_count: tasks,
    remarks_total: 0,
    remarks_per_task: 0,
    critical_count: 0,
    critical_share: 0,
    by_stage: { architecture: 0, planning: 0, implementation: 0, review: 0, qa: 0 },
    gitlab_count: 0,
    by_category: {},
    models_used: [],
  };
}

function cardDraft(rawId: string, projectCycleId: string, groupCycleId: string | null): FeedbackCardDraft {
  return {
    raw_id: rawId,
    project_id: 'p1',
    group_id: groupCycleId ? 'g1' : null,
    task_id: 't1',
    stage: 'implementation',
    source: 'developer',
    agent_id: 'a1',
    model: 'm1',
    category: 'code-style',
    severity: 'major',
    what_wrong: 'Wrong style',
    expected: 'Follow the style guide',
    project_cycle_id: projectCycleId,
    group_cycle_id: groupCycleId,
  };
}

test('feedback migration is idempotent and creates the schema', () => {
  resetStorage();
  const db = getDb();
  assert.doesNotThrow(() => {
    migrate(db);
    migrate(db);
  });
  const tables = (db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'feedback_%' ORDER BY name").all() as { name: string }[])
    .map(row => row.name);
  assert.deepEqual(tables, ['feedback_cards', 'feedback_cycle_tasks', 'feedback_cycles', 'feedback_raw', 'feedback_runs']);
  const indexes = (db.prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name LIKE 'feedback_%'").all() as { name: string }[])
    .map(row => row.name);
  assert.ok(indexes.includes('feedback_cycles_one_active'));
  assert.ok(indexes.includes('feedback_cycles_scope_number'));
});

test('raw repository deduplicates origin_ref, upserts confirmed rows and filters by scope', () => {
  resetStorage();
  const db = getDb();
  const base = {
    project_id: 'p1',
    group_id: 'g1',
    task_id: 't1',
    stage: 'implementation' as const,
    source: 'gitlab' as const,
    agent_id: 'a1',
    model: 'm1',
  };
  assert.equal(insertRawFeedback({ ...base, origin_ref: 'gitlab_thread:t1', developer_text: 'first', agent_context: 'ctx' }), true);
  assert.equal(insertRawFeedback({ ...base, origin_ref: 'gitlab_thread:t1', developer_text: 'duplicate' }), false);
  assert.equal(countUnprocessedRaw('project', 'p1'), 1);
  assert.equal(countUnprocessedRaw('group', 'g1'), 1);
  assert.equal(countUnprocessedRaw('group', 'g2'), 0);
  assert.deepEqual(getRawBatch('project', 'p1', 10).map(item => item.developer_text), ['first']);
  assert.deepEqual(getRawBatch('group', 'g1', 10).map(item => item.developer_text), ['first']);
  assert.deepEqual(getRawBatch('group', 'g2', 10), []);

  assert.equal(upsertConfirmedRaw({
    ...base,
    origin_ref: 'gitlab_thread:t1',
    developer_text: 'Please fix the naming',
    agent_context: 'updated context',
  }), true);
  let row = db.prepare('SELECT * FROM feedback_raw WHERE origin_ref = ?').get('gitlab_thread:t1') as {
    id: string; developer_text: string; agent_context: string; processed: number;
  };
  assert.match(row.developer_text, /\[confirmed: implement\]/);
  assert.match(row.developer_text, /Please fix the naming/);
  assert.equal(row.agent_context, 'updated context');
  assert.equal(row.processed, 0);

  insertRawFeedback({ ...base, origin_ref: 'gitlab_thread:t2', developer_text: 'Is this a bug?', agent_context: 'old context' });
  db.prepare(`UPDATE feedback_raw SET processed = 1, processed_at = ?, project_cycle_id = 'old-pc', group_cycle_id = 'old-gc'
    WHERE origin_ref = 'gitlab_thread:t2'`).run(new Date().toISOString());
  assert.equal(upsertConfirmedRaw({
    ...base,
    origin_ref: 'gitlab_thread:t2',
    developer_text: 'Implement it',
    agent_context: 'new context',
    project_cycle_id: 'pc2',
    group_cycle_id: 'gc2',
  }), true);
  const requeued = db.prepare('SELECT * FROM feedback_raw WHERE origin_ref = ?').get('gitlab_thread:t2') as {
    id: string; developer_text: string; agent_context: string; processed: number; processed_at: string | null;
    project_cycle_id: string | null; group_cycle_id: string | null;
  };
  assert.equal(requeued.processed, 0);
  assert.equal(requeued.processed_at, null);
  assert.match(requeued.developer_text, /\[confirmed: implement\]/);
  assert.match(requeued.developer_text, /Implement it/);
  assert.equal(requeued.agent_context, 'new context');
  assert.equal(requeued.project_cycle_id, 'pc2');
  assert.equal(requeued.group_cycle_id, 'gc2');

  insertRawFeedback({ ...base, origin_ref: 'gitlab_thread:t3', developer_text: 'already extracted' });
  const extracted = db.prepare('SELECT * FROM feedback_raw WHERE origin_ref = ?').get('gitlab_thread:t3') as { id: string };
  db.prepare('UPDATE feedback_raw SET processed = 1, processed_at = ? WHERE id = ?').run(new Date().toISOString(), extracted.id);
  db.prepare(`INSERT INTO feedback_cards
    (id, raw_id, project_id, group_id, task_id, stage, source, agent_id, model, category, severity,
     what_wrong, expected, project_cycle_id, group_cycle_id)
    VALUES ('card-t3', ?, 'p1', 'g1', 't1', 'implementation', 'gitlab', 'a1', 'm1', 'code-style', 'minor',
     'wrong', 'right', 'pc2', 'gc2')`).run(extracted.id);
  assert.equal(upsertConfirmedRaw({ ...base, origin_ref: 'gitlab_thread:t3', developer_text: 'again' }), false);
  const unchanged = db.prepare('SELECT * FROM feedback_raw WHERE id = ?').get(extracted.id) as { processed: number; developer_text: string };
  assert.equal(unchanged.processed, 1);
  assert.equal(unchanged.developer_text, 'already extracted');

  insertRawFeedback({ ...base, origin_ref: 'plan_remark:r1', developer_text: 'review remark' });
  assert.equal(deleteUnprocessedRawByOrigin('plan_remark:r1'), true);
  assert.equal(deleteUnprocessedRawByOrigin('plan_remark:r1'), false);
  assert.equal(deleteUnprocessedRawByOrigin('gitlab_thread:t3'), false);
  assert.equal(countUnprocessedRaw('project', 'p1'), 2);
});

test('raw cleanup removes processed past cutoff and unprocessed past 180 days', () => {
  resetStorage();
  const db = getDb();
  const now = Date.now();
  const tenDaysAgo = new Date(now - 10 * 24 * 60 * 60 * 1000).toISOString();
  const eightDaysAgo = new Date(now - 8 * 24 * 60 * 60 * 1000).toISOString();
  const old = new Date(now - 190 * 24 * 60 * 60 * 1000).toISOString();
  insertRawFeedback({ project_id: 'p1', stage: 'implementation', source: 'developer', origin_ref: 'old-processed', developer_text: 'x', created_at: tenDaysAgo });
  db.prepare("UPDATE feedback_raw SET processed = 1, processed_at = ? WHERE origin_ref = 'old-processed'").run(eightDaysAgo);
  insertRawFeedback({ project_id: 'p1', stage: 'implementation', source: 'developer', origin_ref: 'old-unprocessed', developer_text: 'y', created_at: old });
  insertRawFeedback({ project_id: 'p1', stage: 'implementation', source: 'developer', origin_ref: 'fresh-unprocessed', developer_text: 'z' });
  const deleted = cleanupRawFeedback(new Date(now - 7 * 24 * 60 * 60 * 1000).toISOString());
  assert.equal(deleted, 2);
  const remaining = (db.prepare('SELECT origin_ref FROM feedback_raw ORDER BY origin_ref').all() as { origin_ref: string }[])
    .map(item => item.origin_ref);
  assert.deepEqual(remaining, ['fresh-unprocessed']);
});

test('extraction batch is atomic, idempotent and lists cards by scope', () => {
  resetStorage();
  const db = getDb();
  const projectCycle = getOrCreateActiveCycle('project', 'p1');
  const groupCycle = getOrCreateActiveCycle('group', 'g1');
  insertRawFeedback({
    project_id: 'p1', group_id: 'g1', task_id: 't1', stage: 'implementation', source: 'developer',
    agent_id: 'a1', model: 'm1', origin_ref: 'origin-1', developer_text: 'fix style',
    project_cycle_id: projectCycle.id, group_cycle_id: groupCycle.id,
  });
  const firstRaw = getRawBatch('project', 'p1', 10)[0];
  const card = cardDraft(firstRaw.id, projectCycle.id, groupCycle.id);
  const first = commitExtractionBatch([card], [firstRaw.id]);
  assert.equal(first.created, 1);
  assert.equal(first.noise, 0);
  assert.deepEqual(first.claimedRawIds, [firstRaw.id]);
  assert.deepEqual(new Set(first.affectedCycleIds), new Set([projectCycle.id, groupCycle.id]));
  const processed = db.prepare('SELECT processed, processed_at FROM feedback_raw WHERE id = ?').get(firstRaw.id) as { processed: number; processed_at: string | null };
  assert.equal(processed.processed, 1);
  assert.ok(processed.processed_at);

  const repeated = commitExtractionBatch([card], [firstRaw.id]);
  assert.equal(repeated.created, 0);
  assert.equal(repeated.noise, 0);
  assert.deepEqual(repeated.claimedRawIds, []);
  assert.deepEqual(repeated.affectedCycleIds, []);
  assert.equal((db.prepare('SELECT count(*) AS count FROM feedback_cards').get() as { count: number }).count, 1);

  const projectCards = listFeedbackCards({ scope: 'project', scopeId: 'p1', cycleId: projectCycle.id });
  assert.equal(projectCards.length, 1);
  assert.equal(projectCards[0].category, 'code-style');
  assert.equal(projectCards[0].what_wrong, 'Wrong style');
  assert.equal(listFeedbackCards({ scope: 'group', scopeId: 'g1', cycleId: groupCycle.id }).length, 1);
  assert.equal(listFeedbackCards({ scope: 'project', scopeId: 'p1', cycleId: projectCycle.id, category: 'code-style', stage: 'implementation' }).length, 1);
  assert.equal(listFeedbackCards({ scope: 'project', scopeId: 'p1', cycleId: projectCycle.id, category: 'missing-tests' }).length, 0);
  assert.equal(listFeedbackCards({ scope: 'project', scopeId: 'p1', cycleId: projectCycle.id, stage: 'qa' }).length, 0);
  assert.deepEqual(listFeedbackCategories('project', 'p1'), ['code-style']);
  assert.deepEqual(listFeedbackCategories('group', 'g1', groupCycle.id), ['code-style']);

  insertRawFeedback({
    project_id: 'p1', group_id: 'g1', stage: 'implementation', source: 'developer',
    origin_ref: 'origin-noise', developer_text: 'just a question',
    project_cycle_id: projectCycle.id, group_cycle_id: groupCycle.id,
  });
  const noiseRaw = getRawBatch('project', 'p1', 10)[0];
  const noiseBatch = commitExtractionBatch([], [noiseRaw.id, firstRaw.id]);
  assert.equal(noiseBatch.created, 0);
  assert.equal(noiseBatch.noise, 1);
  assert.deepEqual(noiseBatch.claimedRawIds, [noiseRaw.id]);
  assert.deepEqual(noiseBatch.affectedCycleIds, []);

  insertRawFeedback({
    project_id: 'p1', group_id: 'g1', stage: 'implementation', source: 'developer',
    origin_ref: 'origin-bad-card', developer_text: 'bad card input',
    project_cycle_id: projectCycle.id, group_cycle_id: groupCycle.id,
  });
  const badRaw = getRawBatch('project', 'p1', 10)[0];
  const invalidCard = { ...cardDraft(badRaw.id, projectCycle.id, groupCycle.id), severity: 'critical' as unknown as FeedbackCardDraft['severity'] };
  assert.throws(() => commitExtractionBatch([invalidCard], [badRaw.id]));
  const badAfter = db.prepare('SELECT processed, processed_at FROM feedback_raw WHERE id = ?').get(badRaw.id) as { processed: number; processed_at: string | null };
  assert.equal(badAfter.processed, 0);
  assert.equal(badAfter.processed_at, null);
  assert.equal((db.prepare('SELECT count(*) AS count FROM feedback_cards WHERE raw_id = ?').get(badRaw.id) as { count: number }).count, 0);
});

test('card pruning keeps cards only inside their recent cycle windows and age bound', () => {
  resetStorage();
  const db = getDb();
  const projectKeep = getOrCreateActiveCycle('project', 'p1');
  const groupKeep = getOrCreateActiveCycle('group', 'g1');
  const addCard = (name: string, projectCycleId: string, groupCycleId: string | null) => {
    const rawId = `raw-${name}`;
    insertRawFeedback({
      id: rawId, project_id: 'p1', group_id: groupCycleId ? 'g1' : null, stage: 'implementation', source: 'developer',
      origin_ref: `origin-${name}`, developer_text: 'text', project_cycle_id: projectCycleId, group_cycle_id: groupCycleId,
    });
    commitExtractionBatch([cardDraft(rawId, projectCycleId, groupCycleId)], [rawId]);
  };
  addCard('both-keep', projectKeep.id, groupKeep.id);
  addCard('group-keep', 'p-old-cycle', groupKeep.id);
  addCard('project-keep', projectKeep.id, 'g-old-cycle');
  addCard('both-outside', 'p-old-cycle', 'g-old-cycle');
  addCard('too-old', projectKeep.id, groupKeep.id);
  db.prepare("UPDATE feedback_cards SET created_at = '2019-01-01T00:00:00.000Z' WHERE raw_id = 'raw-too-old'").run();
  const deleted = pruneFeedbackCards({
    cutoff: '2020-01-01T00:00:00.000Z',
    keepProjectCycleIds: [projectKeep.id],
    keepGroupCycleIds: [groupKeep.id],
  });
  assert.equal(deleted, 2);
  const remaining = (db.prepare('SELECT raw_id FROM feedback_cards ORDER BY raw_id').all() as { raw_id: string }[]).map(row => row.raw_id);
  assert.deepEqual(remaining, ['raw-both-keep', 'raw-group-keep', 'raw-project-keep']);
});

test('cycles enforce one active cycle, merge task models and close to N+1', () => {
  resetStorage();
  const db = getDb();
  const first = getOrCreateActiveCycle('project', 'p1');
  assert.equal(first.cycle_number, 1);
  assert.equal(first.status, 'active');
  assert.deepEqual(first.passport, []);
  assert.equal(getOrCreateActiveCycle('project', 'p1').id, first.id);
  assert.throws(() => {
    db.prepare(`INSERT INTO feedback_cycles (id, scope, scope_id, cycle_number, status)
      VALUES ('duplicate-active', 'project', 'p1', 2, 'active')`).run();
  }, /UNIQUE/);

  upsertCycleTask(first.id, 't1', 'p1', 'model-a');
  upsertCycleTask(first.id, 't1', 'p1', 'model-a');
  upsertCycleTask(first.id, 't1', 'p1', 'model-b');
  upsertCycleTask(first.id, 't2', 'p1', '');
  const tasks = listCycleTasks(first.id);
  assert.equal(tasks.length, 2);
  assert.deepEqual(tasks.find(task => task.task_id === 't1')?.models, ['model-a', 'model-b']);
  assert.deepEqual(tasks.find(task => task.task_id === 't2')?.models, []);

  const entry: CyclePassportEntry = {
    id: 'entry-1', source: 'manual', target_kind: 'external', target_ref: 'lint',
    summary: 'Add lint rule', target_categories: ['code-style'], created_at: new Date().toISOString(),
  };
  const recommendation: CycleRecommendation = {
    id: 'rec-1', kind: 'linter', title: 'Lint', detail: 'Enable linting', categories: ['code-style'], created_at: new Date().toISOString(),
  };
  assert.equal(updateCyclePassport(first.id, [entry]), true);
  assert.equal(updateCycleRecommendations(first.id, [recommendation]), true);
  const draftSummary = emptySummary(1);
  assert.equal(updateCycleSummary(first.id, draftSummary), true);
  assert.deepEqual(getCycle(first.id)?.passport, [entry]);
  assert.deepEqual(getCycle(first.id)?.recommendations, [recommendation]);
  assert.deepEqual(getCycle(first.id)?.summary, draftSummary);

  const summary = emptySummary(3);
  const closed = closeCycleTransaction(first.id, JSON.stringify([entry]), () => summary);
  assert.equal(closed.closed_cycle.status, 'closed');
  assert.ok(closed.closed_cycle.closed_at);
  assert.deepEqual(closed.closed_cycle.passport, [entry]);
  assert.deepEqual(closed.closed_cycle.summary, summary);
  assert.equal(closed.next_cycle.status, 'active');
  assert.equal(closed.next_cycle.cycle_number, 2);
  assert.equal(closed.next_cycle.scope_id, 'p1');
  assert.deepEqual(closed.next_cycle.passport, []);
  assert.deepEqual(closed.next_cycle.recommendations, []);
  assert.equal(closed.next_cycle.summary, null);
  assert.equal(getActiveCycle('project', 'p1')?.id, closed.next_cycle.id);
  assert.deepEqual(listCycles('project', 'p1').map(cycle => cycle.cycle_number), [2, 1]);
  assert.throws(() => closeCycleTransaction(first.id, null, () => null), (error: unknown) => error instanceof DomainError && error.status === 409);
});

test('runs and cycle closing are mutually exclusive and interrupted runs recover', () => {
  resetStorage();
  const cycle = getOrCreateActiveCycle('project', 'p2');
  const started = createRunForActiveCycle({ scope: 'project', scope_id: 'p2', cycle_id: cycle.id, kind: 'extract_and_analyze' });
  assert.equal(started.status, 'running');
  assert.equal(started.kind, 'extract_and_analyze');
  assert.equal(started.raw_processed, 0);
  assert.equal(started.cards_created, 0);
  assert.equal(started.noise_filtered, 0);
  assert.equal(started.extract_session_id, null);
  assert.equal(started.analyze_session_id, null);
  assert.equal(started.finished_at, null);
  assert.equal(getActiveFeedbackRun('project', 'p2')?.id, started.id);
  assert.equal(getFeedbackRun(started.id)?.id, started.id);
  assert.throws(() => createRunForActiveCycle({ scope: 'project', scope_id: 'p2', cycle_id: cycle.id, kind: 'extract' }),
    (error: unknown) => error instanceof DomainError && error.status === 409);
  assert.throws(() => closeCycleTransaction(cycle.id, null, () => null),
    (error: unknown) => error instanceof DomainError && error.status === 409);
  assert.equal(getCycle(cycle.id)?.status, 'active');

  const updated = updateFeedbackRun(started.id, {
    extract_session_id: 'sess-extract', analyze_session_id: 'sess-analyze',
    raw_processed: 4, cards_created: 3, noise_filtered: 1,
  });
  assert.equal(updated.extract_session_id, 'sess-extract');
  assert.equal(updated.analyze_session_id, 'sess-analyze');
  assert.equal(updated.raw_processed, 4);
  assert.equal(updated.cards_created, 3);
  assert.equal(updated.noise_filtered, 1);
  assert.equal(updated.status, 'running');
  const completed = updateFeedbackRun(started.id, { status: 'completed' });
  assert.equal(completed.status, 'completed');
  assert.ok(completed.finished_at);
  assert.equal(getActiveFeedbackRun('project', 'p2'), null);

  const closed = closeCycleTransaction(cycle.id, null, () => null);
  assert.equal(closed.closed_cycle.status, 'closed');
  assert.throws(() => createRunForActiveCycle({ scope: 'project', scope_id: 'p2', cycle_id: cycle.id, kind: 'extract' }),
    (error: unknown) => error instanceof DomainError && error.status === 409);

  const interrupted = createRunForActiveCycle({ scope: 'project', scope_id: 'p2', cycle_id: closed.next_cycle.id, kind: 'analyze' });
  assert.equal(failInterruptedRuns('Interrupted by server restart'), 1);
  const failed = getFeedbackRun(interrupted.id);
  assert.equal(failed?.status, 'failed');
  assert.equal(failed?.error, 'Interrupted by server restart');
  assert.ok(failed?.finished_at);
  assert.equal(getActiveFeedbackRun('project', 'p2'), null);
  assert.equal(listFeedbackRuns('project', 'p2').length, 2);
  assert.equal(listFeedbackRuns('project', 'p2', closed.next_cycle.id).length, 1);
  assert.equal(getLatestFeedbackRun('project', 'p2')?.id, interrupted.id);
});

test('feedback settings are stored in app_settings by the native settings domain', async () => {
  resetStorage();
  const db = getDb();
  db.prepare("INSERT OR REPLACE INTO projects (id, name, kind, key, repo_path, group_id) VALUES ('g1', 'Group', 'group', NULL, '/tmp/g1', NULL)").run();
  db.prepare("INSERT OR REPLACE INTO projects (id, name, kind, key, repo_path, group_id) VALUES ('p1', 'Project', 'project', 'p1', '/tmp/p1', 'g1')").run();
  const { getFeedbackSettings, saveFeedbackSettings } = await import('../../core/feedback');

  assert.equal((db.prepare("SELECT value FROM app_settings WHERE key = 'feedback_settings'").get() as { value: string } | undefined), undefined);
  assert.deepEqual(getFeedbackSettings('global').values, {
    capture_enabled: true,
    extractor_agent: null,
    analyzer_agent: null,
    min_sample_tasks: 5,
    raw_buffer_days: 7,
  });

  saveFeedbackSettings('global', undefined, { settings: { capture_enabled: true } });
  saveFeedbackSettings('group', 'g1', { settings: { min_sample_tasks: 3 } });
  saveFeedbackSettings('project', 'p1', { settings: { raw_buffer_days: 2 } });
  assert.equal((db.prepare("SELECT value FROM app_settings WHERE key = 'feedback_settings'").get() as { value: string }).value, '{"capture_enabled":true}');
  assert.equal((db.prepare("SELECT value FROM app_settings WHERE key = 'feedback_settings:g1'").get() as { value: string }).value, '{"min_sample_tasks":3}');
  assert.equal((db.prepare("SELECT value FROM app_settings WHERE key = 'feedback_settings:p1'").get() as { value: string }).value, '{"raw_buffer_days":2}');

  const projectState = getFeedbackSettings('project', 'p1');
  assert.equal(projectState.values.capture_enabled, true);
  assert.equal(projectState.values.min_sample_tasks, 3);
  assert.equal(projectState.sources.min_sample_tasks, 'group');
  assert.equal(projectState.sources.raw_buffer_days, 'own');

  saveFeedbackSettings('project', 'p1', { reset: ['raw_buffer_days'] });
  assert.equal((db.prepare("SELECT value FROM app_settings WHERE key = 'feedback_settings:p1'").get() as { value: string } | undefined), undefined);
  assert.equal(getFeedbackSettings('project', 'p1').values.raw_buffer_days, 7);
});
