import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

test('task review brief carries recorded plan deviations with their statuses', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-review-deviations-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const { getDb } = await import('../../../infrastructure/db/schema');
  const { createProject } = await import('../../../core-services').then(() => import('../../../core/projects'));
  const { createTask } = await import('../../../core-services').then(() => import('../../../core/tasks'));
  const { createAgent } = await import('../../../core-services').then(() => import('../../../core/agents'));
  const { createSession, initSessions } = await import('../../../core-services').then(() => import('../../../core/agents/sessions/sessions'));
  const { initQueues } = await import('../../../core-services').then(() => import('../../../core/execution/queue'));
  const deviations = await import('../../../core-services').then(() => import('../../../core/execution/deviations'));
  const { taskReviewBrief } = await import('../../../core-services').then(() => import('../../../core/review/code/task-review'));
  const { stopWatchAnalysis } = await import('../../../core-services').then(() => import('../../../core/tasks/task-files'));
  initSessions(); initQueues();
  const project = createProject({ name: 'Review deviations', repo_path: root });
  const task = createTask({ project_id: project.id, key: 'REVIEW-DEVIATIONS' });
  const agent = await createAgent({ name: 'Review test', command: process.execPath, acp_command: process.execPath });
  const session = createSession({ project_id: project.id, task_id: task.id,
    agent_id: agent.id, role: 'task-reviewer', policy: 'read-only',
    metadata: { task_review_independent: true, task_review_active: true, task_review_changes: null } });
  try {
    assert.deepEqual((await taskReviewBrief(session)).deviations, []);
    const [open] = deviations.recordTaskDeviations({ taskId: task.id, stepIds: ['p1'], planVersion: 1, source: 'executor',
      stepSessionId: session.id, items: [{ summary: 'Moved the file to another folder', reason: 'The plan used the old name; no public contract changed.' }] });
    const [accepted] = deviations.recordTaskDeviations({ taskId: task.id, stepIds: ['p2'], planVersion: 1, source: 'orchestrator',
      orchestratorSessionId: 'orchestrator-chat', items: [{ summary: 'Skipped the optional migration', reason: 'The test database has no rows to migrate.' }] });
    deviations.acknowledgeDeviation(task.id, accepted.id);
    const brief = await taskReviewBrief(session);
    assert.deepEqual(brief.deviations.map(item => item.id).sort(), [open.id, accepted.id].sort());
    assert.equal(brief.deviations.find(item => item.id === open.id)?.status, 'open');
    assert.equal(brief.deviations.find(item => item.id === accepted.id)?.status, 'acknowledged');
    assert.match(brief.protocol.join('\n'), /do not report a recorded departure as an unplanned change/);
  } finally {
    stopWatchAnalysis(task.id);
    getDb().close();
    fs.rmSync(root, { recursive: true, force: true });
  }
});
