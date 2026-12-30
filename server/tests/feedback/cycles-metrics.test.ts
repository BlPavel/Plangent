import test from 'node:test';
import assert from 'node:assert/strict';
import { getDb } from '../../infrastructure/db/schema';
import { DomainError } from '../../models/domain-error';
import type {
  CyclePassportEntry,
  FeedbackCard,
  FeedbackCycle,
} from '../../models/feedback';
import {
  addCycleRecommendation,
  appendPassportEntry,
  closeCycle,
  computeComparison,
  computeCycleSummary,
  ensureActiveCycle,
  getDashboard,
  getFeedbackSettings,
  refreshClosedCycleSummary,
  resolveFeedbackSettingsState,
  runRetentionCleanup,
  saveFeedbackSettings,
  updateCyclePassport,
  validateFeedbackSettingsPatch,
} from '../../core/feedback';
import type { ComputeComparisonInput, CycleTaskUsage } from '../../core/feedback';
import {
  commitExtractionBatch,
  createRunForActiveCycle,
  getActiveCycle,
  getCycle,
  getRawBatch,
  insertRawFeedback,
  listCycleTasks,
  listFeedbackCards,
  updateFeedbackRun,
  upsertCycleTask,
} from '../../infrastructure/db/repositories/feedback';

const DAY_MS = 24 * 60 * 60 * 1000;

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

function approx(actual: number, expected: number, message?: string): void {
  assert.ok(Math.abs(actual - expected) < 1e-9, message ?? `expected ${actual} to be close to ${expected}`);
}

function makeCard(overrides: Partial<FeedbackCard> & Pick<FeedbackCard, 'task_id' | 'category'>): FeedbackCard {
  return {
    id: `card-${Math.random().toString(36).slice(2)}`,
    project_id: 'p1',
    group_id: null,
    stage: 'implementation',
    source: 'developer',
    agent_id: 'a1',
    model: 'model-a',
    severity: 'minor',
    what_wrong: 'Wrong',
    expected: 'Right',
    project_cycle_id: 'cycle-1',
    group_cycle_id: null,
    created_at: new Date().toISOString(),
    ...overrides,
  };
}

function makeCycle(overrides: Partial<FeedbackCycle> & Pick<FeedbackCycle, 'id' | 'cycle_number'>): FeedbackCycle {
  return {
    scope: 'project',
    scope_id: 'p1',
    status: 'closed',
    started_at: new Date().toISOString(),
    closed_at: new Date().toISOString(),
    passport: [],
    recommendations: [],
    summary: null,
    ...overrides,
  };
}

function makeTasks(count: number, model: string, prefix = 't'): CycleTaskUsage[] {
  return Array.from({ length: count }, (_, index) => ({
    task_id: `${prefix}${index + 1}`,
    models: model ? [model] : [],
  }));
}

function passportEntry(id: string, categories: string[]): CyclePassportEntry {
  return {
    id,
    source: 'manual',
    proposal_id: null,
    target_kind: 'external',
    target_ref: `ref-${id}`,
    summary: `Change ${id}`,
    target_categories: categories,
    created_at: new Date().toISOString(),
  };
}

function addCardThroughRaw(input: {
  name: string;
  projectId: string;
  groupId: string | null;
  projectCycleId: string;
  groupCycleId: string | null;
  model?: string;
  category?: string;
  severity?: FeedbackCard['severity'];
  taskId?: string;
}): void {
  const rawId = `raw-${input.name}`;
  const model = input.model ?? 'model-a';
  const taskId = input.taskId ?? 't1';
  insertRawFeedback({
    id: rawId,
    project_id: input.projectId,
    group_id: input.groupId,
    task_id: taskId,
    stage: 'implementation',
    source: 'developer',
    agent_id: 'a1',
    model,
    origin_ref: `origin-${input.name}`,
    developer_text: 'text',
    agent_context: 'context',
    project_cycle_id: input.projectCycleId,
    group_cycle_id: input.groupCycleId,
  });
  const result = commitExtractionBatch([{
    raw_id: rawId,
    project_id: input.projectId,
    group_id: input.groupId,
    task_id: taskId,
    stage: 'implementation',
    source: 'developer',
    agent_id: 'a1',
    model,
    category: input.category ?? 'code-style',
    severity: input.severity ?? 'minor',
    what_wrong: 'wrong',
    expected: 'right',
    project_cycle_id: input.projectCycleId,
    group_cycle_id: input.groupCycleId,
  }], [rawId]);
  assert.equal(result.created, 1);
}

test('feedback settings inherit project → group → global → default, support reset and validate patches', () => {
  resetStorage();

  const defaults = getFeedbackSettings('global');
  assert.deepEqual(defaults.values, {
    capture_enabled: true,
    extractor_agent: null,
    analyzer_agent: null,
    min_sample_tasks: 5,
    raw_buffer_days: 7,
  });
  assert.deepEqual(defaults.own, {});
  for (const key of ['capture_enabled', 'extractor_agent', 'analyzer_agent', 'min_sample_tasks', 'raw_buffer_days'] as const) {
    assert.equal(defaults.sources[key], 'default');
  }

  const globalSaved = saveFeedbackSettings('global', undefined, {
    settings: { min_sample_tasks: 3, capture_enabled: false, raw_buffer_days: 6 },
  });
  assert.equal(globalSaved.values.min_sample_tasks, 3);
  assert.equal(globalSaved.sources.min_sample_tasks, 'own');

  const groupSaved = saveFeedbackSettings('group', 'g1', {
    settings: { raw_buffer_days: 2, min_sample_tasks: 4 },
  });
  assert.equal(groupSaved.values.raw_buffer_days, 2);
  assert.equal(groupSaved.sources.raw_buffer_days, 'own');
  assert.equal(groupSaved.values.min_sample_tasks, 4);
  assert.equal(groupSaved.sources.min_sample_tasks, 'own');
  assert.equal(groupSaved.values.capture_enabled, false);
  assert.equal(groupSaved.sources.capture_enabled, 'global');

  const chain = resolveFeedbackSettingsState('project', {
    project: { min_sample_tasks: 9, extractor_agent: { agent_id: 'project-agent' } },
    group: { min_sample_tasks: 7, analyzer_agent: { agent_id: 'group-agent' }, capture_enabled: false },
    global: { min_sample_tasks: 3, raw_buffer_days: 4, extractor_agent: { agent_id: 'global-agent' } },
  });
  assert.equal(chain.values.min_sample_tasks, 9);
  assert.equal(chain.sources.min_sample_tasks, 'own');
  assert.deepEqual(chain.values.extractor_agent, { agent_id: 'project-agent' });
  assert.equal(chain.sources.extractor_agent, 'own');
  assert.deepEqual(chain.values.analyzer_agent, { agent_id: 'group-agent' });
  assert.equal(chain.sources.analyzer_agent, 'group');
  assert.equal(chain.values.capture_enabled, false);
  assert.equal(chain.sources.capture_enabled, 'group');
  assert.equal(chain.values.raw_buffer_days, 4);
  assert.equal(chain.sources.raw_buffer_days, 'global');

  // Reset removes only the requested own key and returns the inherited value.
  const db = getDb();
  for (const [id, name] of [['global-agent', 'Global Agent'], ['group-agent', 'Group Agent']] as const) {
    db.prepare('INSERT OR REPLACE INTO agents (id, name, command) VALUES (?, ?, ?)').run(id, name, '');
  }
  saveFeedbackSettings('global', undefined, {
    reset: ['raw_buffer_days'],
    settings: {
      capture_enabled: false,
      min_sample_tasks: 3,
      extractor_agent: { agent_id: 'global-agent', effort: 'high' },
    },
  });
  saveFeedbackSettings('group', 'g1', {
    reset: ['min_sample_tasks'],
    settings: {
      extractor_agent: { agent_id: 'group-agent', model: 'group-model' },
      raw_buffer_days: 2,
    },
  });
  const beforeReset = getFeedbackSettings('group', 'g1');
  assert.deepEqual(beforeReset.values.extractor_agent, { agent_id: 'group-agent', model: 'group-model' });
  assert.equal(beforeReset.sources.extractor_agent, 'own');

  const afterAgentReset = saveFeedbackSettings('group', 'g1', { reset: ['extractor_agent'] });
  assert.deepEqual(afterAgentReset.values.extractor_agent, { agent_id: 'global-agent', effort: 'high' });
  assert.equal(afterAgentReset.sources.extractor_agent, 'global');
  assert.equal(afterAgentReset.values.raw_buffer_days, 2);
  assert.equal(afterAgentReset.sources.raw_buffer_days, 'own');
  assert.equal(afterAgentReset.own.extractor_agent, undefined);
  assert.equal(afterAgentReset.own.raw_buffer_days, 2);

  const afterAllReset = saveFeedbackSettings('group', 'g1', { reset: ['raw_buffer_days'] });
  assert.deepEqual(afterAllReset.own, {});
  assert.equal(afterAllReset.values.raw_buffer_days, 7);
  assert.equal(afterAllReset.sources.raw_buffer_days, 'default');
  assert.equal(
    db.prepare("SELECT value FROM app_settings WHERE key = 'feedback_settings:g1'").get(),
    undefined,
  );

  // Explicit null is an own override, different from removing the override.
  const explicitNull = saveFeedbackSettings('group', 'g1', { settings: { extractor_agent: null } });
  assert.equal(explicitNull.values.extractor_agent, null);
  assert.equal(explicitNull.sources.extractor_agent, 'own');
  assert.deepEqual(getFeedbackSettings('global').values.extractor_agent, { agent_id: 'global-agent', effort: 'high' });

  assert.throws(
    () => saveFeedbackSettings('global', undefined, { settings: { min_sample_tasks: 0 } }),
    (error: unknown) => error instanceof DomainError && error.status === 400,
  );
  assert.throws(
    () => saveFeedbackSettings('global', undefined, { settings: { raw_buffer_days: -1 } }),
    (error: unknown) => error instanceof DomainError && error.status === 400,
  );
  assert.throws(
    () => validateFeedbackSettingsPatch({ unknown: true } as never, () => ({ id: 'a1' })),
    (error: unknown) => error instanceof DomainError && error.status === 400,
  );
  assert.throws(
    () => validateFeedbackSettingsPatch({ extractor_agent: { agent_id: 'missing' } }, () => null),
    (error: unknown) => error instanceof DomainError && error.status === 400,
  );
  const validated = validateFeedbackSettingsPatch(
    { extractor_agent: { agent_id: 'a1', model: 'm1', effort: 'low' }, capture_enabled: false },
    id => ({ id }),
  );
  assert.deepEqual(validated, {
    extractor_agent: { agent_id: 'a1', model: 'm1', effort: 'low' },
    capture_enabled: false,
  });
  assert.throws(
    () => getFeedbackSettings('group', ''),
    (error: unknown) => error instanceof DomainError && error.status === 400,
  );
});

test('cycle summary counts zero-remark tasks in the denominator and aggregates categories', () => {
  const cards = [
    makeCard({ task_id: 't1', category: 'code-style', stage: 'implementation', source: 'developer', severity: 'blocker', model: 'model-a' }),
    makeCard({ task_id: 't1', category: 'code-style', stage: 'review', source: 'gitlab', severity: 'minor', model: 'model-b' }),
    makeCard({ task_id: 't2', category: 'missing-tests', stage: 'qa', source: 'agent_reviewer', severity: 'major', model: 'model-a' }),
    makeCard({ task_id: null, category: 'api-contract', stage: 'planning', source: 'developer', severity: 'blocker', model: 'model-a' }),
  ];
  const tasks: CycleTaskUsage[] = [
    { task_id: 't1', models: ['model-a'] },
    { task_id: 't2', models: ['model-b'] },
    { task_id: 't3', models: [] },
    { task_id: 't4', models: [] },
    { task_id: 't5', models: [] },
  ];

  const summary = computeCycleSummary(cards, tasks);
  assert.equal(summary.tasks_count, 5);
  assert.equal(summary.remarks_total, 4);
  assert.equal(summary.remarks_per_task, 4 / 5);
  assert.equal(summary.critical_count, 2);
  assert.equal(summary.critical_share, 2 / 4);
  assert.deepEqual(summary.by_stage, {
    architecture: 0,
    planning: 1,
    implementation: 1,
    review: 1,
    qa: 1,
  });
  assert.equal(summary.gitlab_count, 1);
  assert.deepEqual(summary.by_category, {
    'api-contract': { count: 1, task_count: 0 },
    'code-style': { count: 2, task_count: 1 },
    'missing-tests': { count: 1, task_count: 1 },
  });
  assert.deepEqual(summary.models_used, ['model-a', 'model-b']);
});

test('comparison computes improved, regression, no_effect, low_data and model_changed', () => {
  const baselineTasks = makeTasks(10, 'model-a');
  const activeTasks = makeTasks(10, 'model-b');
  const baselineCards = [
    ...['t1', 't2', 't3', 't4'].map(task => makeCard({ task_id: task, category: 'code-style' })),
    makeCard({ task_id: 't1', category: 'missing-tests' }),
    makeCard({ task_id: 't5', category: 'api-contract' }),
    makeCard({ task_id: 't6', category: 'api-contract' }),
  ];
  const activeCards = [
    makeCard({ task_id: 't1', category: 'code-style', model: 'model-b' }),
    ...['t1', 't2', 't3'].map(task => makeCard({ task_id: task, category: 'missing-tests', model: 'model-b' })),
    makeCard({ task_id: 't5', category: 'api-contract', model: 'model-b' }),
    makeCard({ task_id: 't6', category: 'api-contract', model: 'model-b' }),
  ];
  const baselineSummary = computeCycleSummary(baselineCards, baselineTasks);
  const activeSummary = computeCycleSummary(activeCards, activeTasks);
  const baselineCycle = makeCycle({
    id: 'base-cycle',
    cycle_number: 1,
    summary: baselineSummary,
    passport: [
      passportEntry('improved-entry', ['code-style']),
      passportEntry('regression-entry', ['missing-tests']),
      passportEntry('no-effect-entry', ['api-contract']),
    ],
  });
  const activeCycle = makeCycle({ id: 'active-cycle', cycle_number: 2, status: 'active' });
  const input: ComputeComparisonInput = {
    baselineCycle,
    activeCycle,
    activeSummary,
    activeCards,
    baselineCards,
    minSampleTasks: 5,
  };

  const comparison = computeComparison(input);
  assert.equal(comparison.baseline_cycle_id, 'base-cycle');
  assert.equal(comparison.baseline_cycle_number, 1);
  assert.equal(comparison.sample_status, 'sufficient');
  assert.equal(comparison.min_sample_tasks, 5);
  assert.equal(comparison.model_changed, true);
  assert.deepEqual(comparison.models_before, ['model-a']);
  assert.deepEqual(comparison.models_after, ['model-b']);
  assert.equal(comparison.before.tasks_count, 10);
  assert.equal(comparison.after.tasks_count, 10);
  assert.deepEqual(comparison.regressions, []);

  const [improved, regression, noEffect] = comparison.passport_effects;
  assert.equal(improved.status, 'improved');
  approx(improved.before_rate, 0.4);
  approx(improved.after_rate, 0.1);
  assert.equal(improved.before_count, 4);
  assert.equal(improved.after_count, 1);

  assert.equal(regression.status, 'regression');
  approx(regression.before_rate, 0.1);
  approx(regression.after_rate, 0.3);
  assert.equal(regression.before_count, 1);
  assert.equal(regression.after_count, 3);

  assert.equal(noEffect.status, 'no_effect');
  approx(noEffect.before_rate, 0.2);
  approx(noEffect.after_rate, 0.2);
  assert.equal(noEffect.before_count, 2);
  assert.equal(noEffect.after_count, 2);

  // Too few tasks in the current cycle mark the overall report and every passport row low_data.
  const lowActiveTasks = makeTasks(2, 'model-b');
  const lowActiveCards = [makeCard({ task_id: 't1', category: 'code-style', model: 'model-b' })];
  const lowComparison = computeComparison({
    ...input,
    activeSummary: computeCycleSummary(lowActiveCards, lowActiveTasks),
    activeCards: lowActiveCards,
  });
  assert.equal(lowComparison.sample_status, 'low_data');
  assert.equal(lowComparison.passport_effects.length, 3);
  for (const row of lowComparison.passport_effects) assert.equal(row.status, 'low_data');
});

test('comparison detects category regressions and blocks improved status while they exist', () => {
  const baselineTasks = makeTasks(10, 'model-a');
  const activeTasks = makeTasks(10, 'model-a');
  const baselineCards = [
    ...['t1', 't2', 't3', 't4'].map(task => makeCard({ task_id: task, category: 'code-style' })),
    ...['t2', 't3'].map(task => makeCard({ task_id: task, category: 'ux-mismatch' })),
    makeCard({ task_id: 't4', category: 'scope-creep' }),
  ];
  const activeCards = [
    makeCard({ task_id: 't1', category: 'code-style' }),
    ...['t2', 't3', 't4', 't5'].map(task => makeCard({ task_id: task, category: 'ux-mismatch' })),
    ...['t4', 't5'].map(task => makeCard({ task_id: task, category: 'scope-creep' })),
  ];
  const baselineSummary = computeCycleSummary(baselineCards, baselineTasks);
  const activeSummary = computeCycleSummary(activeCards, activeTasks);
  const comparison = computeComparison({
    baselineCycle: makeCycle({
      id: 'base',
      cycle_number: 1,
      summary: baselineSummary,
      passport: [passportEntry('style-entry', ['code-style'])],
    }),
    activeCycle: makeCycle({ id: 'active', cycle_number: 2, status: 'active' }),
    activeSummary,
    activeCards,
    baselineCards,
    minSampleTasks: 5,
  });

  assert.equal(comparison.model_changed, false);
  assert.equal(comparison.regressions.length, 1);
  const regression = comparison.regressions[0];
  assert.equal(regression.category, 'ux-mismatch');
  assert.equal(regression.before_count, 2);
  assert.equal(regression.after_count, 4);
  approx(regression.before_per_task, 0.2);
  approx(regression.after_per_task, 0.4);

  // code-style dropped from 40% to 10%, but a regression exists, so it is not marked improved.
  assert.equal(comparison.passport_effects[0].status, 'no_effect');
  approx(comparison.passport_effects[0].before_rate, 0.4);
  approx(comparison.passport_effects[0].after_rate, 0.1);
});

test('cycles close independently, freeze summaries, guard 409 and refresh late extracted raw', () => {
  resetStorage();
  const projectCycle = ensureActiveCycle('project', 'p1');
  const groupCycle = ensureActiveCycle('group', 'g1');
  upsertCycleTask(projectCycle.id, 't1', 'p1', 'model-a');
  upsertCycleTask(projectCycle.id, 't2', 'p1', 'model-a');
  upsertCycleTask(groupCycle.id, 't1', 'p1', 'model-a');

  insertRawFeedback({
    id: 'raw-late',
    project_id: 'p1',
    group_id: 'g1',
    task_id: 't1',
    stage: 'implementation',
    source: 'developer',
    agent_id: 'a1',
    model: 'model-a',
    origin_ref: 'late-origin',
    developer_text: 'fix late',
    agent_context: 'context',
    project_cycle_id: projectCycle.id,
    group_cycle_id: groupCycle.id,
  });

  const running = createRunForActiveCycle({
    scope: 'project',
    scope_id: 'p1',
    cycle_id: projectCycle.id,
    kind: 'extract',
  });
  assert.throws(
    () => closeCycle(projectCycle.id),
    (error: unknown) => error instanceof DomainError && error.status === 409,
  );
  assert.equal(getCycle(projectCycle.id)?.status, 'active');
  updateFeedbackRun(running.id, { status: 'completed' });

  const passportInput = {
    source: 'manual' as const,
    target_kind: 'external' as const,
    target_ref: 'lint',
    summary: 'Add lint rule',
    target_categories: ['code-style'],
  };
  const withPassport = updateCyclePassport(projectCycle.id, [passportInput]);
  assert.equal(withPassport.passport.length, 1);
  assert.ok(withPassport.passport[0].id);
  assert.equal(withPassport.passport[0].source, 'manual');

  const closedProject = closeCycle(projectCycle.id);
  assert.equal(closedProject.closed_cycle.status, 'closed');
  assert.equal(closedProject.closed_cycle.passport.length, 1);
  assert.equal(closedProject.closed_cycle.summary?.tasks_count, 2);
  assert.equal(closedProject.closed_cycle.summary?.remarks_total, 0);
  assert.equal(closedProject.next_cycle.cycle_number, 2);
  assert.equal(closedProject.next_cycle.status, 'active');
  assert.equal(ensureActiveCycle('project', 'p1').id, closedProject.next_cycle.id);

  assert.throws(
    () => closeCycle(projectCycle.id),
    (error: unknown) => error instanceof DomainError && error.status === 409,
  );
  assert.throws(
    () => updateCyclePassport(projectCycle.id, []),
    (error: unknown) => error instanceof DomainError && error.status === 409,
  );

  // Closing the project cycle leaves the group cycle untouched.
  assert.equal(getCycle(groupCycle.id)?.status, 'active');
  assert.equal(getActiveCycle('group', 'g1')?.id, groupCycle.id);

  // A later extraction still binds to the cycle stored on the raw record, not to N+1.
  const raw = getRawBatch('project', 'p1', 10)[0];
  assert.equal(raw.id, 'raw-late');
  const batch = commitExtractionBatch([{
    raw_id: 'raw-late',
    project_id: 'p1',
    group_id: 'g1',
    task_id: 't1',
    stage: 'implementation',
    source: 'developer',
    agent_id: 'a1',
    model: 'model-a',
    category: 'code-style',
    severity: 'major',
    what_wrong: 'wrong',
    expected: 'right',
    project_cycle_id: projectCycle.id,
    group_cycle_id: groupCycle.id,
  }], ['raw-late']);
  assert.equal(batch.created, 1);
  assert.equal(listFeedbackCards({ scope: 'project', scopeId: 'p1', cycleId: closedProject.next_cycle.id }).length, 0);
  assert.equal(listCycleTasks(closedProject.next_cycle.id).length, 0);
  assert.equal(listFeedbackCards({ scope: 'project', scopeId: 'p1', cycleId: projectCycle.id }).length, 1);

  const refreshed = refreshClosedCycleSummary(projectCycle.id);
  assert.equal(refreshed?.summary?.remarks_total, 1);
  assert.equal(refreshed?.summary?.tasks_count, 2);
  assert.equal(refreshed?.summary?.by_category['code-style']?.count, 1);
  assert.equal(getCycle(projectCycle.id)?.summary?.remarks_total, 1);
  assert.equal(getCycle(closedProject.next_cycle.id)?.summary, null);

  const closedGroup = closeCycle(groupCycle.id);
  assert.equal(closedGroup.closed_cycle.summary?.remarks_total, 1);
  assert.equal(closedGroup.closed_cycle.summary?.tasks_count, 1);
  assert.equal(closedGroup.next_cycle.cycle_number, 2);
  assert.equal(getCycle(projectCycle.id)?.status, 'closed');

  const recommendation = addCycleRecommendation(closedGroup.next_cycle.id, {
    kind: 'linter',
    title: 'Enable lint',
    detail: 'Run lint in CI',
    categories: ['code-style'],
  });
  assert.equal(recommendation.kind, 'linter');
  assert.equal(getCycle(closedGroup.next_cycle.id)?.recommendations.length, 1);

  const appended = appendPassportEntry(closedGroup.next_cycle.id, {
    source: 'proposal',
    proposal_id: 'proposal-1',
    target_kind: 'instruction',
    target_ref: 'item-1',
    summary: 'Update instruction',
    target_categories: ['code-style'],
  });
  assert.equal(appended.proposal_id, 'proposal-1');
  assert.equal(getCycle(closedGroup.next_cycle.id)?.passport.length, 1);
});

test('dashboard summarises the active cycle, history and comparison for a scope', () => {
  resetStorage();
  const first = ensureActiveCycle('group', 'g1');
  upsertCycleTask(first.id, 't1', 'p1', 'model-a');
  addCardThroughRaw({
    name: 'dash-first',
    projectId: 'p1',
    groupId: 'g1',
    projectCycleId: 'project-cycle-1',
    groupCycleId: first.id,
  });
  const second = closeCycle(first.id).next_cycle;
  upsertCycleTask(second.id, 't1', 'p1', 'model-b');
  addCardThroughRaw({
    name: 'dash-second',
    projectId: 'p1',
    groupId: 'g1',
    projectCycleId: 'project-cycle-2',
    groupCycleId: second.id,
    model: 'model-b',
  });
  insertRawFeedback({
    project_id: 'p1',
    group_id: 'g1',
    stage: 'implementation',
    source: 'developer',
    origin_ref: 'dash-pending',
    developer_text: 'pending',
    group_cycle_id: second.id,
  });

  const dashboard = getDashboard('group', 'g1');
  assert.equal(dashboard.scope, 'group');
  assert.equal(dashboard.scope_id, 'g1');
  assert.equal(dashboard.active_cycle.id, second.id);
  assert.equal(dashboard.active_metrics.tasks_count, 1);
  assert.equal(dashboard.active_metrics.remarks_total, 1);
  assert.equal(dashboard.unprocessed_raw_count, 1);
  assert.equal(dashboard.comparison?.baseline_cycle_id, first.id);
  assert.equal(dashboard.comparison?.baseline_cycle_number, 1);
  assert.equal(dashboard.comparison?.model_changed, true);
  assert.deepEqual(dashboard.comparable_cycles.map(cycle => cycle.id), [first.id]);
  assert.deepEqual(dashboard.history.map(cycle => cycle.id), [second.id, first.id]);
  assert.equal(dashboard.latest_run, null);

  const third = closeCycle(second.id).next_cycle;
  const dashboardWithBaseline = getDashboard('group', 'g1', first.id);
  assert.equal(dashboardWithBaseline.active_cycle.id, third.id);
  assert.equal(dashboardWithBaseline.comparison?.baseline_cycle_id, first.id);
  assert.equal(dashboardWithBaseline.comparable_cycles.length, 2);
  assert.throws(
    () => getDashboard('group', 'g1', 'missing-baseline'),
    (error: unknown) => error instanceof DomainError && error.status === 404,
  );
});

test('comparison uses the frozen baseline basis after baseline cards are cleaned up', () => {
  resetStorage();
  const baseline = ensureActiveCycle('group', 'g1');
  for (const taskId of ['t1', 't2', 't3', 't4', 't5']) upsertCycleTask(baseline.id, taskId, 'p1', 'model-a');
  addCardThroughRaw({ name: 'basis-reg-1', projectId: 'p1', groupId: 'g1', projectCycleId: 'pc-basis', groupCycleId: baseline.id, category: 'ux-mismatch', taskId: 't1' });
  addCardThroughRaw({ name: 'basis-reg-2', projectId: 'p1', groupId: 'g1', projectCycleId: 'pc-basis', groupCycleId: baseline.id, category: 'ux-mismatch', taskId: 't2' });
  addCardThroughRaw({ name: 'basis-target', projectId: 'p1', groupId: 'g1', projectCycleId: 'pc-basis', groupCycleId: baseline.id, category: 'code-style', taskId: 't1' });
  const closed = closeCycle(baseline.id, [{
    source: 'manual', target_kind: 'external', target_ref: 'style-lint',
    summary: 'Style rule', target_categories: ['code-style'],
  }]);
  const entryId = closed.closed_cycle.passport[0].id;
  assert.equal(getDb().prepare('DELETE FROM feedback_cards WHERE group_cycle_id = ?').run(baseline.id).changes, 3);

  const active = closed.next_cycle;
  for (const taskId of ['t1', 't2', 't3', 't4', 't5']) upsertCycleTask(active.id, taskId, 'p1', 'model-a');
  addCardThroughRaw({ name: 'basis-active-reg-1', projectId: 'p1', groupId: 'g1', projectCycleId: 'pc-basis-2', groupCycleId: active.id, category: 'ux-mismatch', taskId: 't1' });
  addCardThroughRaw({ name: 'basis-active-reg-2', projectId: 'p1', groupId: 'g1', projectCycleId: 'pc-basis-2', groupCycleId: active.id, category: 'ux-mismatch', taskId: 't2' });
  addCardThroughRaw({ name: 'basis-active-target', projectId: 'p1', groupId: 'g1', projectCycleId: 'pc-basis-2', groupCycleId: active.id, category: 'code-style', taskId: 't1' });

  const dashboard = getDashboard('group', 'g1');
  assert.ok(dashboard.comparison);
  assert.deepEqual(dashboard.comparison.regressions, []);
  const effect = dashboard.comparison.passport_effects.find(row => row.entry.id === entryId);
  assert.ok(effect);
  assert.equal(effect.before_count, 1);
  assert.equal(effect.after_count, 1);
  approx(effect.before_rate, 0.2);
  approx(effect.after_rate, 0.2);
  assert.equal(effect.status, 'no_effect');
  assert.equal(dashboard.comparison.before.by_category['ux-mismatch']?.count, 2);
});

test('runRetentionCleanup applies raw buffer days, 180-day bounds and cycle windows', () => {
  resetStorage();
  const groupCycle = ensureActiveCycle('group', 'g1');
  const p1c1 = ensureActiveCycle('project', 'p1');

  addCardThroughRaw({
    name: 'ret-c1-only',
    projectId: 'p1',
    groupId: null,
    projectCycleId: p1c1.id,
    groupCycleId: null,
  });
  addCardThroughRaw({
    name: 'ret-c1-group',
    projectId: 'p1',
    groupId: 'g1',
    projectCycleId: p1c1.id,
    groupCycleId: groupCycle.id,
  });

  const p1c2 = closeCycle(p1c1.id).next_cycle;
  addCardThroughRaw({
    name: 'ret-c2',
    projectId: 'p1',
    groupId: null,
    projectCycleId: p1c2.id,
    groupCycleId: null,
  });
  const p1c3 = closeCycle(p1c2.id).next_cycle;
  const p1c4 = closeCycle(p1c3.id).next_cycle;
  addCardThroughRaw({
    name: 'ret-c4-recent',
    projectId: 'p1',
    groupId: null,
    projectCycleId: p1c4.id,
    groupCycleId: null,
  });
  addCardThroughRaw({
    name: 'ret-c4-old',
    projectId: 'p1',
    groupId: null,
    projectCycleId: p1c4.id,
    groupCycleId: null,
  });
  const oldIso = new Date(Date.now() - 200 * DAY_MS).toISOString();
  getDb().prepare('UPDATE feedback_cards SET created_at = ? WHERE raw_id = ?').run(oldIso, 'raw-ret-c4-old');

  const tenDaysAgo = new Date(Date.now() - 10 * DAY_MS).toISOString();
  const oldUnprocessed = new Date(Date.now() - 190 * DAY_MS).toISOString();
  insertRawFeedback({
    project_id: 'p1', group_id: 'g1', stage: 'implementation', source: 'developer',
    origin_ref: 'raw-old-processed', developer_text: 'old processed', created_at: tenDaysAgo,
  });
  insertRawFeedback({
    project_id: 'p1', group_id: 'g1', stage: 'implementation', source: 'developer',
    origin_ref: 'raw-recent-processed', developer_text: 'recent processed',
  });
  insertRawFeedback({
    project_id: 'p1', group_id: 'g1', stage: 'implementation', source: 'developer',
    origin_ref: 'raw-old-unprocessed', developer_text: 'old unprocessed', created_at: oldUnprocessed,
  });
  insertRawFeedback({
    project_id: 'p1', group_id: 'g1', stage: 'implementation', source: 'developer',
    origin_ref: 'raw-recent-unprocessed', developer_text: 'recent unprocessed',
  });
  const db = getDb();
  db.prepare("UPDATE feedback_raw SET processed = 1, processed_at = ? WHERE origin_ref = 'raw-old-processed'").run(tenDaysAgo);
  db.prepare("UPDATE feedback_raw SET processed = 1, processed_at = ? WHERE origin_ref = 'raw-recent-processed'").run(new Date().toISOString());
  const cyclesBefore = (db.prepare('SELECT count(*) AS count FROM feedback_cycles').get() as { count: number }).count;

  const result = runRetentionCleanup();
  assert.equal(result.deletedRaw, 2);
  assert.equal(result.deletedCards, 2);
  const remainingCards = (db.prepare('SELECT raw_id FROM feedback_cards ORDER BY raw_id').all() as { raw_id: string }[])
    .map(row => row.raw_id);
  assert.deepEqual(remainingCards, ['raw-ret-c1-group', 'raw-ret-c2', 'raw-ret-c4-recent']);
  const remainingRaw = (db.prepare('SELECT origin_ref FROM feedback_raw').all() as { origin_ref: string }[])
    .map(row => row.origin_ref);
  assert.equal(remainingRaw.includes('raw-old-processed'), false);
  assert.equal(remainingRaw.includes('raw-old-unprocessed'), false);
  assert.equal(remainingRaw.includes('raw-recent-processed'), true);
  assert.equal(remainingRaw.includes('raw-recent-unprocessed'), true);
  assert.equal((db.prepare('SELECT count(*) AS count FROM feedback_cycles').get() as { count: number }).count, cyclesBefore);

  // raw_buffer_days = 0 removes processed raw immediately and leaves unprocessed raw alone.
  saveFeedbackSettings('global', undefined, { settings: { raw_buffer_days: 0 } });
  const immediate = runRetentionCleanup();
  assert.ok(immediate.deletedRaw >= 1);
  assert.equal(immediate.deletedCards, 0);
  const afterImmediate = (db.prepare('SELECT origin_ref FROM feedback_raw').all() as { origin_ref: string }[])
    .map(row => row.origin_ref);
  assert.equal(afterImmediate.includes('raw-recent-processed'), false);
  assert.equal(afterImmediate.includes('raw-recent-unprocessed'), true);
});
