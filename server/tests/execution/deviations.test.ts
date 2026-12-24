import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

test('deviation journal: storage, lifecycle, remap and task context', async () => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-deviations-'));
  process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');
  const { getDb, closeDb, migrate } = await import('../../infrastructure/db/schema');
  await import('../../core-services');
  const { createTestDatabase } = await import('../support/database');
  const projects = await import('../../core/projects');
  const tasks = await import('../../core/tasks');
  const queues = await import('../../core/execution/queue');
  const deviations = await import('../../core/execution/deviations');
  const { taskContextFor } = await import('../../core/work/task-context');
  const { onBroadcast } = await import('../../core/shared/events');
  const { DomainError } = await import('../../models/domain-error');
  const { initSessions } = await import('../../core/agents');
  initSessions(); queues.initQueues();
  let stopEvents: (() => void) | undefined;
  try {
    // The migration can run again on an already migrated database.
    const memory = createTestDatabase();
    try {
      migrate(memory);
      const columns = (memory.prepare('PRAGMA table_info(task_deviations)').all() as { name: string }[]).map(column => column.name);
      for (const name of ['id', 'task_id', 'step_ids', 'plan_version', 'source', 'step_session_id',
        'orchestrator_session_id', 'summary', 'reason', 'status', 'decided_by', 'human_decision',
        'resolution', 'resolved_by', 'resolved_session_id', 'superseded_by', 'dispute_comment',
        'fix_state', 'created_at', 'updated_at']) {
        assert.ok(columns.includes(name), `missing column ${name}`);
      }
      assert.ok(memory.prepare("SELECT name FROM sqlite_master WHERE type='index' AND name='task_deviations_task_status'").get());
      assert.ok(memory.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name='task_deviation_messages'").get());
    } finally {
      memory.close();
    }

    const repo = path.join(temporary, 'repo');
    fs.mkdirSync(repo, { recursive: true });
    const project = projects.createProject({ name: 'Deviations', repo_path: repo, hide_from_git: false });
    const makeTask = (title: string) => tasks.createTask({ project_id: project.id, title });
    const events: { type: string; taskId?: string; deviations?: unknown[] }[] = [];
    stopEvents = onBroadcast(event => {
      if (event.type === 'deviations_updated') events.push(event as { type: string; taskId?: string; deviations?: unknown[] });
    });
    const deviationEventsFor = (taskId: string) => events.filter(event => event.taskId === taskId);

    // Recording saves the item and publishes the full task journal.
    const journalTask = makeTask('Journal');
    const [record] = deviations.recordTaskDeviations({
      taskId: journalTask.id, stepIds: ['p1', 'p2'], planVersion: 1, source: 'orchestrator',
      orchestratorSessionId: 'orch-1', items: [{ summary: '  Skip flaky test  ', reason: '  Unrelated to task  ' }],
    });
    assert.equal(record.taskId, journalTask.id);
    assert.deepEqual(record.stepIds, ['p1', 'p2']);
    assert.equal(record.planVersion, 1);
    assert.equal(record.source, 'orchestrator');
    assert.equal(record.orchestratorSessionId, 'orch-1');
    assert.equal('stepSessionId' in record, false);
    assert.equal(record.summary, 'Skip flaky test');
    assert.equal(record.reason, 'Unrelated to task');
    assert.equal(record.status, 'open');
    assert.equal(typeof record.createdAt, 'string');
    assert.equal(typeof record.updatedAt, 'string');
    assert.deepEqual(deviations.listTaskDeviations(journalTask.id), [record]);
    assert.deepEqual(deviations.listTaskDeviations(journalTask.id, { status: 'open' }), [record]);
    assert.deepEqual(deviations.listTaskDeviations(journalTask.id, { status: 'acknowledged' }), []);
    const lastEvent = deviationEventsFor(journalTask.id).at(-1);
    assert.ok(lastEvent);
    assert.deepEqual(lastEvent.deviations, [record]);

    const eventsBeforeEmpty = events.length;
    assert.deepEqual(deviations.recordTaskDeviations({
      taskId: journalTask.id, stepIds: ['p1'], planVersion: 1, source: 'executor', items: [],
    }), []);
    assert.equal(events.length, eventsBeforeEmpty);
    assert.throws(() => deviations.recordTaskDeviations({
      taskId: journalTask.id, stepIds: ['p1'], planVersion: 1, source: 'orchestrator',
      items: [{ summary: ' ', reason: 'Reason' }],
    }), DomainError);

    // Acknowledging only works within the owning task.
    const otherTask = makeTask('Other');
    const notFound = (error: unknown) => error instanceof DomainError && error.status === 404;
    assert.throws(() => deviations.acknowledgeDeviation(otherTask.id, record.id), notFound);
    assert.throws(() => deviations.acknowledgeDeviation(journalTask.id, 'missing'), notFound);
    const acknowledged = deviations.acknowledgeDeviation(journalTask.id, record.id);
    assert.equal(acknowledged.status, 'acknowledged');
    assert.deepEqual(deviations.listTaskDeviations(journalTask.id, { status: 'open' }), []);
    assert.deepEqual(deviations.listTaskDeviations(journalTask.id, { status: 'acknowledged' }), [acknowledged]);
    assert.deepEqual(deviationEventsFor(journalTask.id).at(-1)?.deviations, [acknowledged]);

    // Stale acknowledgements only close open records of earlier plan versions.
    const staleTask = makeTask('Stale');
    const recordForPlan = (version: number | null) => deviations.recordTaskDeviations({
      taskId: staleTask.id, stepIds: ['p1'], planVersion: version, source: 'orchestrator',
      items: [{ summary: 'Version ' + version, reason: 'Reason' }],
    })[0];
    const v1 = recordForPlan(1);
    const v1b = recordForPlan(1);
    deviations.acknowledgeDeviation(staleTask.id, v1.id);
    const v2 = recordForPlan(2);
    const v3 = recordForPlan(3);
    const vNull = recordForPlan(null);
    assert.equal(deviations.acknowledgeStaleDeviations(staleTask.id, 3), 2);
    const staleStatuses = new Map(deviations.listTaskDeviations(staleTask.id).map(item => [item.id, item.status]));
    assert.equal(staleStatuses.get(v1.id), 'acknowledged');
    assert.equal(staleStatuses.get(v1b.id), 'acknowledged');
    assert.equal(staleStatuses.get(v2.id), 'acknowledged');
    assert.equal(staleStatuses.get(v3.id), 'open');
    assert.equal(staleStatuses.get(vNull.id), 'open');
    assert.equal(deviations.acknowledgeStaleDeviations(staleTask.id, null), 0);
    const v2b = recordForPlan(2);
    const v1c = recordForPlan(1);
    assert.equal(deviations.acknowledgeStaleDeviations(staleTask.id, 2), 1);
    const scopedStatuses = new Map(deviations.listTaskDeviations(staleTask.id).map(item => [item.id, item.status]));
    assert.equal(scopedStatuses.get(v1c.id), 'acknowledged');
    assert.equal(scopedStatuses.get(v2b.id), 'open');

    // Superseding matches only complete subsets of non-empty step lists and can skip one session.
    const stepsTask = makeTask('Steps');
    const addOpen = (stepIds: string[], stepSessionId?: string) => deviations.recordTaskDeviations({
      taskId: stepsTask.id, stepIds, planVersion: 2, source: 'executor',
      ...(stepSessionId ? { stepSessionId } : {}),
      items: [{ summary: 'Deviation', reason: 'Reason' }],
    })[0];
    const full = addOpen(['p1', 'p2']);
    const subset = addOpen(['p1'], 'other-session');
    const current = addOpen(['p2'], 'current-session');
    const excluded = addOpen(['p1'], 'current-session');
    const partial = addOpen(['p1', 'p3']);
    const noSteps = addOpen([]);
    const closed = addOpen(['p1']);
    deviations.acknowledgeDeviation(stepsTask.id, closed.id);
    assert.equal(deviations.supersedeDeviationsForSteps(stepsTask.id, ['p1', 'p2'], 'current-session'), 2);
    let statuses = new Map(deviations.listTaskDeviations(stepsTask.id).map(item => [item.id, item.status]));
    assert.equal(statuses.get(full.id), 'superseded');
    assert.equal(statuses.get(subset.id), 'superseded');
    assert.equal(statuses.get(current.id), 'open');
    assert.equal(statuses.get(excluded.id), 'open');
    assert.equal(statuses.get(partial.id), 'open');
    assert.equal(statuses.get(noSteps.id), 'open');
    assert.equal(statuses.get(closed.id), 'acknowledged');
    assert.equal(deviations.supersedeDeviationsForSteps(stepsTask.id, ['p1']), 1);
    statuses = new Map(deviations.listTaskDeviations(stepsTask.id).map(item => [item.id, item.status]));
    assert.equal(statuses.get(excluded.id), 'superseded');
    assert.equal(statuses.get(current.id), 'open');
    assert.equal(deviations.supersedeDeviationsForSteps(stepsTask.id, ['p1', 'p2']), 1);
    statuses = new Map(deviations.listTaskDeviations(stepsTask.id).map(item => [item.id, item.status]));
    assert.equal(statuses.get(current.id), 'superseded');
    assert.equal(statuses.get(partial.id), 'open');
    assert.equal(statuses.get(noSteps.id), 'open');
    assert.equal(deviations.supersedeDeviationsForSteps(stepsTask.id, []), 0);

    // The run count includes deviations of both sources linked to the run's chats.
    const countTask = makeTask('Count');
    deviations.recordTaskDeviations({
      taskId: countTask.id, stepIds: ['p1'], planVersion: 1, source: 'executor', stepSessionId: 'exec-1',
      items: [{ summary: 'Executor deviation', reason: 'Reason' }],
    });
    deviations.recordTaskDeviations({
      taskId: countTask.id, stepIds: ['p2'], planVersion: 1, source: 'executor', stepSessionId: 'exec-2',
      items: [{ summary: 'Other executor', reason: 'Reason' }],
    });
    deviations.recordTaskDeviations({
      taskId: countTask.id, stepIds: ['p1'], planVersion: 1, source: 'orchestrator', orchestratorSessionId: 'orch-1',
      items: [{ summary: 'Orchestrator deviation', reason: 'Reason' }],
    });
    deviations.recordTaskDeviations({
      taskId: countTask.id, stepIds: ['p2'], planVersion: 1, source: 'orchestrator', orchestratorSessionId: 'orch-2',
      items: [{ summary: 'Other orchestrator', reason: 'Reason' }],
    });
    assert.equal(deviations.countRunDeviations(countTask.id, ['exec-1'], 'orch-1'), 2);
    assert.equal(deviations.countRunDeviations(countTask.id, ['exec-1', 'exec-2']), 2);
    assert.equal(deviations.countRunDeviations(countTask.id, ['exec-1', 'exec-1'], 'orch-1'), 2);
    assert.equal(deviations.countRunDeviations(countTask.id, [], 'orch-1'), 1);
    assert.equal(deviations.countRunDeviations(countTask.id, [], undefined), 0);

    // Developer workflow: disagreement, thread notes, fix progress and resolution.
    const workflowTask = makeTask('Workflow');
    const [humanDeviation] = deviations.recordTaskDeviations({
      taskId: workflowTask.id, stepIds: ['p1'], planVersion: 1, source: 'orchestrator',
      decidedBy: 'developer', humanDecision: true,
      items: [{ summary: 'Human decision', reason: 'Allowed by developer' }],
    });
    assert.equal(humanDeviation.decidedBy, 'developer');
    assert.equal(humanDeviation.humanDecision, true);
    const [workflowDeviation] = deviations.recordTaskDeviations({
      taskId: workflowTask.id, stepIds: ['p1'], planVersion: 1, source: 'executor',
      items: [{ summary: 'Compromise', reason: 'Temporary' }],
    });
    assert.equal(workflowDeviation.decidedBy, 'executor');
    const disputed = deviations.disputeDeviation(workflowTask.id, workflowDeviation.id, 'Переделай без обходного пути');
    assert.equal(disputed.status, 'disputed');
    assert.equal(disputed.fixState, 'requested');
    assert.equal(disputed.disputeComment, 'Переделай без обходного пути');
    assert.ok(deviations.listActiveTaskDeviations(workflowTask.id).some(item => item.id === disputed.id));
    const withMessage = deviations.addDeviationMessage(workflowTask.id, workflowDeviation.id, 'Почему так вышло?');
    assert.equal(withMessage.messages?.length, 1);
    assert.equal(withMessage.messages?.[0].text, 'Почему так вышло?');
    const needsHuman = deviations.markDeviationFix(workflowTask.id, workflowDeviation.id, 'needs_human', { resolution: 'Не могу исправить' });
    assert.equal(needsHuman.fixState, 'needs_human');
    assert.equal(needsHuman.status, 'disputed');
    assert.equal(needsHuman.resolution, 'Не могу исправить');
    const resolved = deviations.resolveDeviation(workflowTask.id, workflowDeviation.id, {
      reason: 'Исправлено', resolvedBy: 'executor', resolvedSessionId: 'fix-chat', fixState: 'fixed',
    });
    assert.equal(resolved.status, 'superseded');
    assert.equal(resolved.resolvedBy, 'executor');
    assert.equal(resolved.resolvedSessionId, 'fix-chat');
    assert.equal(resolved.resolution, 'Исправлено');
    assert.equal(resolved.fixState, 'fixed');
    assert.ok(!deviations.listActiveTaskDeviations(workflowTask.id).some(item => item.id === workflowDeviation.id));
    assert.throws(() => deviations.disputeDeviation(workflowTask.id, workflowDeviation.id, 'again'), /уже снято/i);

    // Plan edits supersede deviations attached to rewritten or removed steps, keeping unrelated records.
    const planDeviationTask = makeTask('Plan changes');
    const addPlanDeviation = (stepIds: string[]) => deviations.recordTaskDeviations({
      taskId: planDeviationTask.id, stepIds, planVersion: 1, source: 'executor',
      items: [{ summary: 'Plan deviation', reason: 'Reason' }],
    })[0];
    const changedStepDeviation = addPlanDeviation(['p1']);
    const removedStepDeviation = addPlanDeviation(['p2']);
    const untouchedStepDeviation = addPlanDeviation(['p3']);
    assert.equal(deviations.reconcileDeviationsWithPlan(planDeviationTask.id, { changed: ['p1'], removed: ['p2'] }), 2);
    const afterPlan = new Map(deviations.listTaskDeviations(planDeviationTask.id).map(item => [item.id, item]));
    assert.equal(afterPlan.get(changedStepDeviation.id)?.status, 'superseded');
    assert.equal(afterPlan.get(changedStepDeviation.id)?.resolvedBy, 'plan');
    assert.match(afterPlan.get(changedStepDeviation.id)?.resolution ?? '', /План изменён/);
    assert.equal(afterPlan.get(removedStepDeviation.id)?.status, 'superseded');
    assert.match(afterPlan.get(removedStepDeviation.id)?.resolution ?? '', /удалён/);
    assert.equal(afterPlan.get(untouchedStepDeviation.id)?.status, 'open');

    // Remapping steps updates the queue and the deviations, even without a stored queue.
    const queueTask = makeTask('Queue remap');
    queues.saveQueue(queues.replaceStages(queues.getQueue(queueTask.id, project.id), [
      { sessions: [{ points: ['p1', 'p2'], agentId: 'agent-1' }] },
    ]));
    const [queueDeviation] = deviations.recordTaskDeviations({
      taskId: queueTask.id, stepIds: ['p1', 'p2'], planVersion: 1, source: 'orchestrator',
      items: [{ summary: 'Remap me', reason: 'Reason' }],
    });
    queues.remapQueuePoints(queueTask.id, { p1: 'p2', p2: 'p3' });
    assert.deepEqual(queues.getQueue(queueTask.id, project.id).stages[0].sessions[0].points, ['p2', 'p3']);
    assert.equal(deviations.listTaskDeviations(queueTask.id)[0].id, queueDeviation.id);
    assert.deepEqual(deviations.listTaskDeviations(queueTask.id)[0].stepIds, ['p2', 'p3']);

    const remapOnlyTask = makeTask('Remap without queue');
    deviations.recordTaskDeviations({
      taskId: remapOnlyTask.id, stepIds: ['p1'], planVersion: 1, source: 'executor',
      items: [{ summary: 'Remap only', reason: 'Reason' }],
    });
    queues.remapQueuePoints(remapOnlyTask.id, { p1: 'p9' });
    assert.deepEqual(deviations.listTaskDeviations(remapOnlyTask.id)[0].stepIds, ['p9']);
    assert.deepEqual(queues.getQueue(remapOnlyTask.id, project.id).stages, []);
    queues.remapQueuePoints(remapOnlyTask.id, {});
    assert.deepEqual(deviations.listTaskDeviations(remapOnlyTask.id)[0].stepIds, ['p9']);

    // Archiving finished stages keeps the task journal.
    const archiveTask = makeTask('Archive');
    const [archivedDeviation] = deviations.recordTaskDeviations({
      taskId: archiveTask.id, stepIds: ['p1'], planVersion: 1, source: 'executor',
      items: [{ summary: 'Survive archive', reason: 'Reason' }],
    });
    const archiveQueue = queues.replaceStages(queues.getQueue(archiveTask.id, project.id), [
      { sessions: [{ points: ['p1'], agentId: 'agent-1' }] },
    ]);
    archiveQueue.stages[0].sessions[0].status = 'complete';
    queues.saveQueue(archiveQueue);
    queues.archiveFinished(archiveQueue);
    queues.saveQueue(archiveQueue);
    assert.equal(archiveQueue.stages.length, 0);
    assert.equal(archiveQueue.history?.[0].stages.length, 1);
    assert.deepEqual(deviations.listTaskDeviations(archiveTask.id).map(item => item.id), [archivedDeviation.id]);

    // Deleting the task cascades to its deviations.
    const deleteTaskItem = makeTask('Cascade delete');
    deviations.recordTaskDeviations({
      taskId: deleteTaskItem.id, stepIds: ['p1'], planVersion: 1, source: 'executor',
      items: [{ summary: 'Delete me', reason: 'Reason' }],
    });
    assert.equal(deviations.listTaskDeviations(deleteTaskItem.id).length, 1);
    await tasks.deleteTask(deleteTaskItem.id);
    assert.equal(deviations.listTaskDeviations(deleteTaskItem.id).length, 0);
    assert.equal((getDb().prepare('SELECT count(*) AS count FROM task_deviations WHERE task_id=?').get(deleteTaskItem.id) as { count: number }).count, 0);

    // Task context exposes active (open and disputed) deviations.
    const contextTask = makeTask('Context');
    const [openDeviation] = deviations.recordTaskDeviations({
      taskId: contextTask.id, stepIds: ['p1'], planVersion: 1, source: 'executor',
      items: [{ summary: 'Open deviation', reason: 'Reason' }],
    });
    const [closedDeviation] = deviations.recordTaskDeviations({
      taskId: contextTask.id, stepIds: ['p2'], planVersion: 1, source: 'orchestrator',
      items: [{ summary: 'Closed deviation', reason: 'Reason' }],
    });
    deviations.acknowledgeDeviation(contextTask.id, closedDeviation.id);
    const context = await taskContextFor(contextTask.id);
    assert.deepEqual(context.deviations.map(item => item.id), [openDeviation.id]);
  } finally {
    stopEvents?.();
    closeDb();
    fs.rmSync(temporary, { recursive: true, force: true });
  }
});
