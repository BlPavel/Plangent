import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { once } from 'node:events';
import express from 'express';
import type { OrchestratorQueueSession, OrchestratorSessionStatus, TaskDeviation, TaskQueue } from '../../models';

test('queue orchestrator HTTP endpoints: config, reorchestration and deviation journal', async t => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-orchestrator-http-'));
  process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');
  const { closeDb } = await import('../../infrastructure/db/schema');
  await import('../../core-services');
  const agents = await import('../../core/agents');
  const projects = await import('../../core/projects');
  const tasks = await import('../../core/tasks');
  const preparation = await import('../../core/preparation');
  const execution = await import('../../core/execution');
  const deviations = await import('../../core/execution/deviations');
  const { Orchestrator, getOrchestrator, QueueSupervisor } = execution;
  const { sessionMcpConfig, mcpRouter } = await import('../../api/mcp/server');
  const { orchestratorRouter } = await import('../../api/http/routes/orchestrator');
  const { saveTaskBaseCommit } = await import('../../infrastructure/db/repositories/git/tasks');
  agents.initSessions();
  execution.initQueues();
  agents.configureSessionHost({ mcp: sessionMcpConfig });

  const mockAgentPath = path.resolve('server/tests/support/mock-acp-agent.mjs');
  const orchestratorAgent = await agents.createAgent({
    name: 'Holding orchestrator', command: process.execPath,
    acp_command: process.execPath, acp_args: [mockAgentPath, '--hold-incident'],
  });
  const repo = path.join(temporary, 'repo');
  fs.mkdirSync(repo, { recursive: true });
  const project = projects.createProject({
    name: 'Orchestrator HTTP', repo_path: repo, default_agent_id: orchestratorAgent.id,
    git_settings: { base_branch: 'main', orchestrator_enabled: true, orchestrator_agent_id: orchestratorAgent.id },
  });

  const app = express();
  app.use(express.json());
  app.use('/mcp', mcpRouter);
  app.use('/api/projects/:projectId/tasks/:taskId', orchestratorRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const base = 'http://127.0.0.1:' + (server.address() as { port: number }).port;
  const previousUrl = process.env.PLANGENT_URL;
  process.env.PLANGENT_URL = base;

  const get = (url: string) => fetch(base + url);
  const post = (url: string, data: unknown = {}) => fetch(base + url, {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data),
  });
  const put = (url: string, data: unknown = {}) => fetch(base + url, {
    method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data),
  });
  const taskUrl = (taskId: string, suffix: string, projectId = project.id) =>
    `/api/projects/${projectId}/tasks/${taskId}${suffix}`;
  const makeTask = (title: string, plan = '- [ ] (p1) Implement') => {
    const task = tasks.createTask({ project_id: project.id, title });
    preparation.createPlan({ task_id: task.id, content: plan });
    return task;
  };

  const orchestrators: InstanceType<typeof Orchestrator>[] = [];
  const stopOrchestrator = async (orch: InstanceType<typeof Orchestrator>) => {
    if (getOrchestrator(orch.queue.taskId) === orch) await orch.stop().catch(() => {});
  };
  const createActiveOrchestrator = (options: {
    title: string;
    sessions: {
      status?: OrchestratorSessionStatus;
      kind?: 'steps' | 'review';
      queueMode?: 'execute' | 'review_first';
      points?: string[];
    }[];
    orchestrator?: NonNullable<TaskQueue['orchestrator']>;
  }) => {
    const task = makeTask(options.title);
    const queue = execution.replaceStages(execution.getQueue(task.id, project.id), [{
      sessions: options.sessions.map(item => ({
        agentId: orchestratorAgent.id,
        kind: item.kind ?? 'steps',
        points: item.points ?? ['p1'],
        ...(item.queueMode ? { queueMode: item.queueMode } : {}),
      })),
    }]);
    if (options.orchestrator) queue.orchestrator = options.orchestrator;
    queue.status = 'running';
    queue.stageIndex = 0;
    const sessions: OrchestratorQueueSession[] = queue.stages[0].sessions;
    for (let index = 0; index < sessions.length; index++) {
      sessions[index].status = options.sessions[index].status ?? 'waiting_for_developer';
      sessions[index].reason = undefined;
    }
    execution.saveQueue(queue);
    const orch = new Orchestrator(queue);
    orch.supervisor = new QueueSupervisor(orch);
    orchestrators.push(orch);
    return { task, queue, sessions, orch };
  };

  try {
    await t.test('PUT /queue validates and stores the orchestrator config', async () => {
      const task = makeTask('Queue config');
      const stages = [{ sessions: [{ agentId: orchestratorAgent.id, points: ['p1'] }] }];
      const url = taskUrl(task.id, '/queue');
      const config = { enabled: true, agentId: orchestratorAgent.id, model: 'model-a', reasoningEffort: 'high' };

      const saved = await put(url, { stages, orchestrator: config });
      assert.equal(saved.status, 200);
      assert.deepEqual((await saved.json() as { orchestrator?: unknown }).orchestrator, config);
      assert.deepEqual(execution.getQueue(task.id, project.id).orchestrator, config);
      const fetched = await get(url);
      assert.equal(fetched.status, 200);
      assert.deepEqual((await fetched.json() as { orchestrator?: unknown }).orchestrator, config);

      // Omitting the field keeps the stored settings.
      const preserved = await put(url, { stages });
      assert.equal(preserved.status, 200);
      assert.deepEqual((await preserved.json() as { orchestrator?: unknown }).orchestrator, config);

      // Invalid configurations are rejected without changing the queue.
      for (const invalid of [
        null, [], 'yes',
        { ...config, enabled: 'yes' },
        { agentId: orchestratorAgent.id },
        { ...config, agentId: 'missing-agent' },
        { ...config, agentId: 42 },
        { ...config, model: 42 },
        { ...config, reasoningEffort: 42 },
      ]) {
        const response = await put(url, { stages, orchestrator: invalid });
        assert.equal(response.status, 400, JSON.stringify(invalid));
        assert.ok((await response.json() as { error?: string }).error);
      }
      assert.deepEqual(execution.getQueue(task.id, project.id).orchestrator, config);
      assert.equal((await put(taskUrl(task.id, '/queue', 'wrong-project'), { stages, orchestrator: config })).status, 404);
    });

    await t.test('POST /queue/start validates and stores the orchestrator config', async () => {
      const stages = [{ sessions: [{ agentId: orchestratorAgent.id, points: ['p1'] }] }];
      const invalidTask = makeTask('Start invalid');
      execution.saveQueue(execution.replaceStages(execution.getQueue(invalidTask.id, project.id), stages));
      for (const invalid of [
        { enabled: true, agentId: orchestratorAgent.id, reasoningEffort: 5 },
        { enabled: true, agentId: 'missing-agent' },
        { enabled: 'yes' },
      ]) {
        const response = await post(taskUrl(invalidTask.id, '/queue/start'), { orchestrator: invalid });
        assert.equal(response.status, 400, JSON.stringify(invalid));
        assert.ok((await response.json() as { error?: string }).error);
      }
      assert.equal(getOrchestrator(invalidTask.id), undefined);
      const untouched = execution.getQueue(invalidTask.id, project.id);
      assert.equal(untouched.status, 'idle');
      assert.equal(untouched.orchestrator, undefined);

      const task = makeTask('Start valid', '- [x] (p1) Implement');
      saveTaskBaseCommit(task.id, 'fixture-base-commit', false);
      execution.saveQueue(execution.replaceStages(execution.getQueue(task.id, project.id), stages));
      const config = { enabled: true, agentId: orchestratorAgent.id, model: 'model-b', reasoningEffort: 'medium' };
      const started = await post(taskUrl(task.id, '/queue/start'), { orchestrator: config });
      assert.equal(started.status, 202);
      const body = await started.json() as TaskQueue;
      assert.deepEqual(body.orchestrator, config);
      assert.equal(body.status, 'finished');
      const stored = execution.getQueue(task.id, project.id);
      assert.deepEqual(stored.orchestrator, config);
      assert.equal(stored.status, 'finished');
    });

    await t.test('POST /queue/sessions/:sessionId/orchestrate returns 404, 409, 400 and 200', async () => {
      const missingTask = await post(taskUrl('missing-task', '/queue/sessions/step/orchestrate'));
      assert.equal(missingTask.status, 404);

      const idleTask = makeTask('Orchestrate idle');
      const idle = await post(taskUrl(idleTask.id, '/queue/sessions/step/orchestrate'));
      assert.equal(idle.status, 409);
      assert.match((await idle.json() as { error: string }).error, /не запущена/);

      const invalidSteps = createActiveOrchestrator({
        title: 'Orchestrate statuses',
        sessions: [
          { status: 'running' },
          { status: 'waiting_for_developer', kind: 'review' },
          { status: 'waiting_for_developer', queueMode: 'review_first' },
        ],
        orchestrator: { enabled: true, agentId: orchestratorAgent.id },
      });
      for (const session of invalidSteps.sessions) {
        const response = await post(taskUrl(invalidSteps.task.id, `/queue/sessions/${session.id}/orchestrate`));
        assert.equal(response.status, 409, `${session.kind} ${session.queueMode} ${session.status}`);
      }
      assert.equal((await post(taskUrl(invalidSteps.task.id, '/queue/sessions/missing-session/orchestrate'))).status, 409);

      const disabled = createActiveOrchestrator({
        title: 'Orchestrate disabled',
        sessions: [{ status: 'waiting_for_developer' }],
        orchestrator: { enabled: false, agentId: orchestratorAgent.id },
      });
      const disabledResponse = await post(taskUrl(disabled.task.id, `/queue/sessions/${disabled.sessions[0].id}/orchestrate`));
      assert.equal(disabledResponse.status, 400);
      assert.match((await disabledResponse.json() as { error: string }).error, /выключен/);
      assert.equal(disabled.sessions[0].status, 'waiting_for_developer');

      const missingAgent = createActiveOrchestrator({
        title: 'Orchestrate missing agent',
        sessions: [{ status: 'waiting_for_developer' }],
        orchestrator: { enabled: true, agentId: 'missing-agent' },
      });
      const missingAgentResponse = await post(taskUrl(missingAgent.task.id, `/queue/sessions/${missingAgent.sessions[0].id}/orchestrate`));
      assert.equal(missingAgentResponse.status, 400);
      assert.match((await missingAgentResponse.json() as { error: string }).error, /не найден/);

      const success = createActiveOrchestrator({
        title: 'Orchestrate success',
        sessions: [{ status: 'waiting_for_developer' }],
        orchestrator: { enabled: true, agentId: orchestratorAgent.id },
      });
      const response = await post(taskUrl(success.task.id, `/queue/sessions/${success.sessions[0].id}/orchestrate`));
      assert.equal(response.status, 200);
      const body = await response.json() as TaskQueue;
      assert.equal(body.taskId, success.task.id);
      assert.equal(body.stages[0].sessions[0].status, 'orchestrating');
      assert.equal(success.sessions[0].status, 'orchestrating');
      await stopOrchestrator(success.orch);
      for (const item of [invalidSteps, disabled, missingAgent]) await stopOrchestrator(item.orch);
    });

    await t.test('deviation endpoints list, filter, acknowledge and acknowledge stale', async () => {
      const task = makeTask('Deviation HTTP');
      const deviationsPath = taskUrl(task.id, '/deviations');
      const record = (title: string, planVersion: number | null = 1) => deviations.recordTaskDeviations({
        taskId: task.id, stepIds: ['p1'], planVersion, source: 'orchestrator',
        items: [{ summary: title, reason: 'Reason' }],
      })[0];
      const first = record('Open one');
      const second = record('Open two');

      const allResponse = await get(deviationsPath);
      assert.equal(allResponse.status, 200);
      assert.deepEqual((await allResponse.json() as TaskDeviation[]).map(item => item.id).sort(), [first.id, second.id].sort());
      const openResponse = await get(deviationsPath + '?status=open');
      assert.equal(openResponse.status, 200);
      assert.deepEqual((await openResponse.json() as TaskDeviation[]).map(item => item.id).sort(), [first.id, second.id].sort());
      const acknowledgedResponse = await get(deviationsPath + '?status=acknowledged');
      assert.equal(acknowledgedResponse.status, 200);
      assert.deepEqual(await acknowledgedResponse.json(), []);
      assert.equal((await get(deviationsPath + '?status=superseded')).status, 200);
      for (const query of ['?status=bad', '?status=', '?status=open&status=acknowledged']) {
        const response = await get(deviationsPath + query);
        assert.equal(response.status, 400, query);
      }
      assert.equal((await get(taskUrl('missing-task', '/deviations'))).status, 404);
      assert.equal((await get(taskUrl(task.id, '/deviations', 'wrong-project'))).status, 404);

      const acknowledged = await post(`${deviationsPath}/${first.id}/acknowledge`);
      assert.equal(acknowledged.status, 200);
      const acknowledgedBody = await acknowledged.json() as TaskDeviation;
      assert.equal(acknowledgedBody.id, first.id);
      assert.equal(acknowledgedBody.status, 'acknowledged');
      assert.equal((await post(`${deviationsPath}/missing-deviation/acknowledge`)).status, 404);
      const otherTask = makeTask('Other deviation task');
      const otherDeviation = deviations.recordTaskDeviations({
        taskId: otherTask.id, stepIds: ['p1'], planVersion: 1, source: 'executor',
        items: [{ summary: 'Other', reason: 'Other' }],
      })[0];
      assert.equal((await post(`${deviationsPath}/${otherDeviation.id}/acknowledge`)).status, 404);
      assert.equal((await post(taskUrl(task.id, `/deviations/${first.id}/acknowledge`, 'wrong-project'))).status, 404);

      const staleTask = makeTask('Stale HTTP');
      const stalePath = taskUrl(staleTask.id, '/deviations');
      const addStale = (planVersion: number | null) => deviations.recordTaskDeviations({
        taskId: staleTask.id, stepIds: ['p1'], planVersion, source: 'executor',
        items: [{ summary: 'Plan ' + planVersion, reason: 'Reason' }],
      })[0];
      const oldOne = addStale(1);
      const oldTwo = addStale(1);
      const current = addStale(2);
      const noVersion = addStale(null);
      for (const invalidBody of [{ beforePlanVersion: 'two' }, { beforePlanVersion: -1 }, []]) {
        const response = await post(`${stalePath}/acknowledge-stale`, invalidBody);
        assert.equal(response.status, 400, JSON.stringify(invalidBody));
      }
      assert.equal((await post(taskUrl('missing-task', '/deviations/acknowledge-stale'))).status, 404);
      const explicitStale = await post(`${stalePath}/acknowledge-stale`, { beforePlanVersion: 2 });
      assert.equal(explicitStale.status, 200);
      assert.deepEqual(await explicitStale.json(), { updated: 2 });
      const statuses = new Map(deviations.listTaskDeviations(staleTask.id).map(item => [item.id, item.status]));
      assert.equal(statuses.get(oldOne.id), 'acknowledged');
      assert.equal(statuses.get(oldTwo.id), 'acknowledged');
      assert.equal(statuses.get(current.id), 'open');
      assert.equal(statuses.get(noVersion.id), 'open');

      // Without an explicit version the latest plan version is used.
      preparation.createPlan({ task_id: staleTask.id, content: '- [ ] (p1) Implement' });
      const oldBeforeLatest = addStale(1);
      const latestStale = await post(`${stalePath}/acknowledge-stale`);
      assert.equal(latestStale.status, 200);
      assert.deepEqual(await latestStale.json(), { updated: 1 });
      assert.equal(deviations.listTaskDeviations(staleTask.id).find(item => item.id === oldBeforeLatest.id)?.status, 'acknowledged');
      assert.equal(deviations.listTaskDeviations(staleTask.id).find(item => item.id === current.id)?.status, 'open');
    });

    await t.test('deviation dispute, thread notes and orchestrator chat endpoints', async () => {
      const task = makeTask('Deviation workflow HTTP');
      const deviationsPath = taskUrl(task.id, '/deviations');
      const [deviation] = deviations.recordTaskDeviations({
        taskId: task.id, stepIds: ['p1'], planVersion: 1, source: 'executor',
        items: [{ summary: 'Workaround', reason: 'Temporary' }],
      });
      assert.equal((await get(deviationsPath + '?status=disputed')).status, 200);
      for (const invalid of [{ comment: 42 }, { comment: 'x'.repeat(4001) }]) {
        assert.equal((await post(`${deviationsPath}/${deviation.id}/dispute`, invalid)).status, 400);
      }
      const disputedResponse = await post(`${deviationsPath}/${deviation.id}/dispute`, { comment: 'Переделай без обходного пути' });
      assert.equal(disputedResponse.status, 200);
      const disputed = await disputedResponse.json() as TaskDeviation;
      assert.equal(disputed.status, 'disputed');
      assert.equal(disputed.fixState, 'requested');
      assert.equal(disputed.disputeComment, 'Переделай без обходного пути');
      assert.equal(disputed.decidedBy, 'executor');
      assert.equal(disputed.humanDecision, undefined);

      for (const invalid of [{}, { text: '   ' }, { text: 42 }]) {
        assert.equal((await post(`${deviationsPath}/${deviation.id}/messages`, invalid)).status, 400);
      }
      const messageResponse = await post(`${deviationsPath}/${deviation.id}/messages`, { text: 'Почему так вышло?' });
      assert.equal(messageResponse.status, 200);
      const withMessage = await messageResponse.json() as TaskDeviation;
      assert.equal(withMessage.messages?.length, 1);
      assert.equal(withMessage.messages?.[0].text, 'Почему так вышло?');
      assert.equal(withMessage.messages?.[0].author, 'developer');
      assert.equal((await post(`${deviationsPath}/missing/dispute`, { comment: 'x' })).status, 404);
      assert.equal((await post(`${deviationsPath}/missing/messages`, { text: 'x' })).status, 404);
      assert.equal((await post(taskUrl(task.id, `/deviations/${deviation.id}/dispute`, 'wrong-project'), {})).status, 404);
      assert.equal((await post(taskUrl(task.id, `/deviations/${deviation.id}/messages`, 'wrong-project'), { text: 'x' })).status, 404);

      // A running unfinished queue can open or create its orchestrator chat; a disabled orchestrator is refused.
      const running = createActiveOrchestrator({ title: 'Orchestrator chat HTTP', sessions: [{ status: 'running', points: ['p1'] }] });
      const chatResponse = await post(taskUrl(running.task.id, '/queue/orchestrator-chat'));
      assert.equal(chatResponse.status, 200);
      const { sessionId } = await chatResponse.json() as { sessionId: string };
      assert.ok(sessionId);
      assert.equal(execution.getQueue(running.task.id, project.id).orchestratorSessionId, sessionId);
      const second = await post(taskUrl(running.task.id, '/queue/orchestrator-chat'));
      assert.equal(second.status, 200);
      assert.deepEqual(await second.json(), { sessionId });
      const disabled = createActiveOrchestrator({
        title: 'Orchestrator disabled HTTP', sessions: [{ status: 'running', points: ['p1'] }],
        orchestrator: { enabled: false, agentId: orchestratorAgent.id },
      });
      assert.equal((await post(taskUrl(disabled.task.id, '/queue/orchestrator-chat'))).status, 409);
      await stopOrchestrator(running.orch);
      await stopOrchestrator(disabled.orch);
    });
  } finally {
    for (const orch of orchestrators) await stopOrchestrator(orch);
    await agents.shutdownSessions().catch(() => {});
    server.closeAllConnections();
    await new Promise<void>(resolve => server.close(() => resolve()));
    if (previousUrl === undefined) delete process.env.PLANGENT_URL; else process.env.PLANGENT_URL = previousUrl;
    closeDb();
    fs.rmSync(temporary, { recursive: true, force: true });
  }
});
