import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import express from 'express';
import { once } from 'node:events';

test('complete_step stores executor deviations atomically and the orchestrator role has read access', async () => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-complete-step-'));
  process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');
  const repo = path.join(temporary, 'repo');
  fs.mkdirSync(repo, { recursive: true });
  const { getDb, closeDb } = await import('../../infrastructure/db/schema');
  await import('../../core-services');
  const agents = await import('../../core/agents');
  const { createProject } = await import('../../core/projects');
  const { createTask } = await import('../../core/tasks');
  const { createPlan } = await import('../../core/preparation');
  const deviations = await import('../../core/execution/deviations');
  const { callTool, allowed } = await import('../../api/mcp/server');
  const { isPlangentToolCall } = await import('../../api/mcp/plangent-tools');
  const { agentSessionsRouter } = await import('../../api/http/routes/agent-sessions');
  const { idleTimeout, COMPLETED_WORK_IDLE_MS, CHAT_IDLE_MS } = await import('../../core/agents/sessions/idle-policy');
  agents.initSessions();
  agents.configureSessionHost({ mcp: () => [] });
  let server: ReturnType<ReturnType<typeof express>['listen']> | undefined;
  try {
    const agent = await agents.createAgent({ name: 'Worker', acp_command: 'node' });
    const replacement = await agents.createAgent({
      name: 'Orchestrator replacement', command: process.execPath,
      acp_command: process.execPath, acp_args: [path.resolve('server/tests/support/mock-acp-agent.mjs')],
    });
    const project = createProject({ name: 'Complete step deviations', repo_path: repo });
    const task = createTask({ project_id: project.id, title: 'Deviations' });
    createPlan({ task_id: task.id, content: '- [ ] (p1) First step' });

    const executor = agents.createAgentSession({
      project_id: project.id, task_id: task.id, step_ids: ['p1'],
      agent_id: agent.id, role: 'executor', policy: 'allow-all',
    });
    agents.updateSession(executor.id, { status: 'thinking' });

    // Invalid deviations are rejected before the session is completed.
    for (const invalidDeviations of [[{ summary: ' ', reason: 'because' }], [{ summary: 'Why', reason: '' }], 'not-an-array', null]) {
      const invalid = await callTool(executor.id, 'complete_step', { summary: 'done', deviations: invalidDeviations });
      assert.equal(invalid.isError, true);
    }
    assert.equal(agents.getSession(executor.id).status, 'thinking');
    assert.deepEqual(deviations.listTaskDeviations(task.id), []);

    // A failed deviation insert rolls back both the completion and its event.
    const db = getDb();
    db.exec("CREATE TRIGGER fail_deviation_insert BEFORE INSERT ON task_deviations BEGIN SELECT RAISE(ABORT, 'deviation insert failed'); END");
    const failed = await callTool(executor.id, 'complete_step', {
      summary: 'done', deviations: [{ summary: 'Skip flaky test', reason: 'Unrelated to task' }],
    });
    assert.equal(failed.isError, true);
    assert.match(failed.content[0].text, /deviation insert failed/);
    assert.equal(agents.getSession(executor.id).status, 'thinking');
    assert.equal(agents.getSession(executor.id).metadata.step_completed, undefined);
    assert.equal(agents.history(executor.id).filter(event => event.type === 'complete_step').length, 0);
    assert.deepEqual(deviations.listTaskDeviations(task.id), []);
    db.exec('DROP TRIGGER fail_deviation_insert');

    // A failed completion status write must not leave step_completed behind, so the step stays retryable.
    db.exec("CREATE TRIGGER fail_completion_status BEFORE UPDATE OF status ON agent_sessions WHEN NEW.status = 'complete' BEGIN SELECT RAISE(ABORT, 'completion status failed'); END");
    const completionFailed = await callTool(executor.id, 'complete_step', {
      summary: 'done', deviations: [{ summary: 'Retry deviation', reason: 'Must not remain' }],
    });
    assert.equal(completionFailed.isError, true);
    assert.match(completionFailed.content[0].text, /completion status failed/);
    assert.equal(agents.getSession(executor.id).status, 'thinking');
    assert.equal(agents.getSession(executor.id).metadata.step_completed, undefined);
    assert.equal(agents.history(executor.id).filter(event => event.type === 'complete_step').length, 0);
    assert.deepEqual(deviations.listTaskDeviations(task.id), []);
    db.exec('DROP TRIGGER fail_completion_status');

    const saved = await callTool(executor.id, 'complete_step', {
      summary: 'done', deviations: [{ summary: '  Skip flaky test  ', reason: '  Unrelated to task  ' }],
    });
    assert.equal(saved.isError, undefined);
    assert.deepEqual(JSON.parse(saved.content[0].text), { ok: true });
    assert.equal(agents.getSession(executor.id).status, 'complete');
    assert.equal(agents.history(executor.id).filter(event => event.type === 'complete_step').length, 1);
    const journal = deviations.listTaskDeviations(task.id);
    assert.equal(journal.length, 1);
    const [deviation] = journal;
    assert.equal(deviation.taskId, task.id);
    assert.deepEqual(deviation.stepIds, ['p1']);
    assert.equal(deviation.planVersion, 1);
    assert.equal(deviation.source, 'executor');
    assert.equal(deviation.stepSessionId, executor.id);
    assert.equal('orchestratorSessionId' in deviation, false);
    assert.equal(deviation.summary, 'Skip flaky test');
    assert.equal(deviation.reason, 'Unrelated to task');
    assert.equal(deviation.status, 'open');

    // A repeated complete_step reports already_completed and does not duplicate deviations.
    agents.updateSession(executor.id, { status: 'thinking', reason: 'follow-up' });
    const repeated = await callTool(executor.id, 'complete_step', {
      summary: 'done again', deviations: [{ summary: 'Duplicate', reason: 'Must not be saved' }],
    });
    assert.equal(repeated.isError, undefined);
    assert.equal(JSON.parse(repeated.content[0].text).already_completed, true);
    assert.equal(deviations.listTaskDeviations(task.id).length, 1);
    assert.equal(agents.history(executor.id).filter(event => event.type === 'complete_step').length, 1);

    // The existing summary-only call remains compatible.
    const plainTask = createTask({ project_id: project.id, title: 'Plain' });
    const plain = agents.createAgentSession({
      project_id: project.id, task_id: plainTask.id, step_ids: ['p1'],
      agent_id: agent.id, role: 'executor', policy: 'allow-all',
    });
    agents.updateSession(plain.id, { status: 'thinking' });
    const plainResult = await callTool(plain.id, 'complete_step', { summary: 'No deviations' });
    assert.equal(plainResult.isError, undefined);
    assert.deepEqual(JSON.parse(plainResult.content[0].text), { ok: true });
    assert.equal(agents.getSession(plain.id).status, 'complete');
    assert.deepEqual(deviations.listTaskDeviations(plainTask.id), []);

    // get_task_context is available to reviewers and orchestrators and returns only open deviations.
    const [orchestratorDeviation] = deviations.recordTaskDeviations({
      taskId: task.id, stepIds: ['p1'], planVersion: 1, source: 'orchestrator', orchestratorSessionId: 'orchestrator-chat',
      items: [{ summary: 'Skipped check', reason: 'Unrelated to task' }],
    });
    const [closedDeviation] = deviations.recordTaskDeviations({
      taskId: task.id, stepIds: ['p1'], planVersion: 1, source: 'orchestrator', orchestratorSessionId: 'orchestrator-chat',
      items: [{ summary: 'Closed', reason: 'Handled' }],
    });
    deviations.acknowledgeDeviation(task.id, closedDeviation.id);
    for (const role of ['task-reviewer', 'queue-orchestrator'] as const) {
      const chat = agents.createAgentSession({
        project_id: project.id, task_id: task.id, agent_id: agent.id, role, policy: 'read-only',
      });
      agents.updateSession(chat.id, { status: 'thinking' });
      assert.ok(allowed(chat).includes('get_task_context'), role);
      const result = await callTool(chat.id, 'get_task_context', {});
      assert.equal(result.isError, undefined, role);
      const context = JSON.parse(result.content[0].text) as { deviations: { id: string }[] };
      assert.deepEqual(
        context.deviations.map(item => item.id).sort(),
        [deviation.id, orchestratorDeviation.id].sort(),
        role,
      );
    }

    assert.equal(isPlangentToolCall({ kind: 'other', title: '{"summary":"ok"}', rawInput: { summary: 'ok' } }), true);
    const withDeviations = { summary: 'ok', deviations: [{ summary: 'What', reason: 'Why' }] };
    assert.equal(isPlangentToolCall({ kind: 'other', title: JSON.stringify(withDeviations), rawInput: withDeviations }), true);
    assert.equal(isPlangentToolCall({ kind: 'other', title: '{"summary":"ok","command":"rm"}', rawInput: { summary: 'ok', command: 'rm' } }), false);

    assert.equal(idleTimeout({ role: 'queue-orchestrator', metadata: {} }), CHAT_IDLE_MS);
    assert.equal(idleTimeout({ role: 'queue-orchestrator', metadata: { workFinishedAt: 100 } }), COMPLETED_WORK_IDLE_MS);
    assert.equal(COMPLETED_WORK_IDLE_MS, 60_000);

    // A queue-orchestrator chat can switch agents between turns over HTTP.
    const orchestratorChat = agents.createAgentSession({
      project_id: project.id, agent_id: agent.id, role: 'queue-orchestrator', policy: 'read-only',
    });
    agents.updateSession(orchestratorChat.id, { status: 'ready' });
    const app = express();
    app.use(express.json());
    app.use('/api/agent-sessions', agentSessionsRouter);
    const listener = app.listen(0, '127.0.0.1');
    server = listener;
    await once(listener, 'listening');
    const port = (listener.address() as { port: number }).port;
    const response = await fetch(`http://127.0.0.1:${port}/api/agent-sessions/${orchestratorChat.id}/agent`, {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ agent_id: replacement.id }),
    });
    assert.equal(response.status, 200);
    const payload = await response.json() as { session: { agent_id: string; role: string } };
    assert.equal(payload.session.agent_id, replacement.id);
    assert.equal(payload.session.role, 'queue-orchestrator');
    const deadline = Date.now() + 10_000;
    while (!agents.getSession(orchestratorChat.id).metadata.agentCapabilities) {
      assert.ok(Date.now() < deadline, 'switched orchestrator chat should start');
      await new Promise(resolve => setTimeout(resolve, 20));
    }
  } finally {
    await agents.shutdownSessions().catch(() => {});
    if (server) {
      const listener = server;
      listener.closeAllConnections();
      await new Promise<void>(resolve => listener.close(() => resolve()));
    }
    closeDb();
    fs.rmSync(temporary, { recursive: true, force: true });
  }
});
