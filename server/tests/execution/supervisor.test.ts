import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import express from 'express';
import type { OrchestratorSessionStatus, TaskQueue } from '../../models';
import { DomainError } from '../../models/domain-error';

test('queue supervisor: incidents, orchestration chat, decisions and fail-fast', async t => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-supervisor-'));
  process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');
  const git = (cwd: string, ...args: string[]) => {
    assert.ok(!path.relative(temporary, cwd).startsWith('..'));
    return execFileSync('git', ['-c', 'core.autocrlf=false', ...args], { cwd, encoding: 'utf8', windowsHide: true, stdio: 'pipe' }).trim();
  };
  const { getDb, closeDb } = await import('../../infrastructure/db/schema');
  await import('../../core-services');
  const agents = await import('../../core/agents');
  const host = await import('../../core/agents/sessions/host');
  const projects = await import('../../core/projects');
  const tasks = await import('../../core/tasks');
  const preparation = await import('../../core/preparation');
  const execution = await import('../../core/execution');
  const deviations = await import('../../core/execution/deviations');
  const { Orchestrator, getOrchestrator, QueueSupervisor } = execution;
  const { createAgentSession, getSession, listSessions, history, updateSession, addEvent } = agents;
  const { sessionMcpConfig, mcpRouter } = await import('../../api/mcp/server');
  const { onBroadcast } = await import('../../core/shared/events');
  agents.initSessions();
  execution.initQueues();
  agents.configureSessionHost({ mcp: sessionMcpConfig });

  const app = express();
  app.use(express.json());
  app.use('/mcp', mcpRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const port = (server.address() as { port: number }).port;
  const base = 'http://127.0.0.1:' + port;
  const previousUrl = process.env.PLANGENT_URL;
  process.env.PLANGENT_URL = base;
  const broadcastEvents: { type: string; taskId?: string; [key: string]: unknown }[] = [];
  const stopBroadcast = onBroadcast(event => { broadcastEvents.push(event as { type: string; taskId?: string; [key: string]: unknown }); });

  const repo = path.join(temporary, 'repo');
  fs.mkdirSync(repo);
  git(repo, 'init', '-b', 'main');
  git(repo, 'config', 'user.name', 'Test');
  git(repo, 'config', 'user.email', 'test@example.invalid');
  fs.writeFileSync(path.join(repo, 'code.txt'), 'base\n');
  git(repo, 'add', '.');
  git(repo, 'commit', '-m', 'Fixture');

  const mockAgentPath = path.resolve('server/tests/support/mock-acp-agent.mjs');
  const makeAgent = async (name: string, args: string[] = []) => await agents.createAgent({
    name, command: process.execPath, acp_command: process.execPath, acp_args: [mockAgentPath, ...args],
  });
  const plainAgent = await makeAgent('Plain executor');
  const deviationAgent = await makeAgent('Deviation executor', ['--complete-with-deviation']);
  const noReportAgent = await makeAgent('No report executor', ['--inspect-workspace']);
  const requestHelpAgent = await makeAgent('Request help executor', ['--request-help']);
  const failAgent = await makeAgent('Fail prompt', ['--fail-prompt']);
  const holdIncidentAgent = await makeAgent('Holding orchestrator', ['--hold-incident']);

  const project = projects.createProject({
    name: 'Supervisor', repo_path: repo, default_agent_id: plainAgent.id,
    git_settings: { base_branch: 'main', orchestrator_enabled: true, orchestrator_agent_id: holdIncidentAgent.id },
  });
  const configureOrchestrator = async (patch: { enabled?: boolean; agentId?: string; model?: string; effort?: string } = {}) => {
    const current = projects.getProject(project.id)!.git_settings ?? {};
    await projects.updateProject(project.id, {
      git_settings: {
        ...current,
        orchestrator_enabled: patch.enabled ?? true,
        orchestrator_agent_id: patch.agentId ?? holdIncidentAgent.id,
        orchestrator_agent_model: patch.model ?? '',
        orchestrator_agent_effort: patch.effort ?? '',
      },
    });
  };
  const until = async (check: () => boolean, message = 'timed out') => {
    const deadline = Date.now() + 15_000;
    while (!check()) {
      assert.ok(Date.now() < deadline, message);
      await new Promise(resolve => setTimeout(resolve, 25));
    }
  };
  const untilTurn = (chatId: string) => until(() => {
    try { host.captureTurn(chatId); return true; } catch { return false; }
  }, 'orchestrator turn did not start');
  const orchestratorChats = (taskId: string) => listSessions(project.id).filter(session => session.task_id === taskId && session.role === 'queue-orchestrator');
  const stopOrchestrator = async (orch: InstanceType<typeof Orchestrator>) => {
    if (getOrchestrator(orch.queue.taskId) === orch) await orch.stop().catch(() => {});
  };

  const startQueue = async (options: {
    title: string;
    agentId?: string;
    plan?: string;
    sessions?: { agentId: string; points?: string[]; queueMode?: 'execute' | 'review_first' }[];
    orchestrator?: NonNullable<TaskQueue['orchestrator']>;
  }) => {
    const task = tasks.createTask({ project_id: project.id, title: options.title });
    preparation.createPlan({ task_id: task.id, content: options.plan ?? '- [ ] (p1) Implement' });
    const inputs = options.sessions ?? [{ agentId: options.agentId ?? plainAgent.id, points: ['p1'] }];
    const queue = execution.replaceStages(execution.getQueue(task.id, project.id), [{
      sessions: inputs.map(item => ({
        agentId: item.agentId,
        points: item.points ?? ['p1'],
        ...(item.queueMode ? { queueMode: item.queueMode } : {}),
      })),
    }]);
    if (options.orchestrator) queue.orchestrator = options.orchestrator;
    execution.saveQueue(queue);
    const orch = new Orchestrator(execution.getQueue(task.id, project.id));
    await orch.start();
    return { task, orch, queue: orch.queue };
  };

  const directTask = async (options: {
    title: string;
    plan?: string;
    sessions: {
      agentId: string;
      points?: string[];
      kind?: 'steps' | 'review';
      queueMode?: 'execute' | 'review_first';
      status?: OrchestratorSessionStatus;
      withChat?: boolean;
      chatAgentId?: string;
    }[];
    orchestrator?: NonNullable<TaskQueue['orchestrator']>;
  }) => {
    const task = tasks.createTask({ project_id: project.id, title: options.title });
    preparation.createPlan({ task_id: task.id, content: options.plan ?? '- [ ] (p1) Implement' });
    const queue = execution.replaceStages(execution.getQueue(task.id, project.id), [{
      sessions: options.sessions.map(item => ({
        agentId: item.agentId,
        ...(item.kind ? { kind: item.kind } : {}),
        ...(item.kind === 'review' ? {} : { points: item.points ?? ['p1'] }),
        ...(item.queueMode ? { queueMode: item.queueMode } : {}),
      })),
    }]);
    if (options.orchestrator) queue.orchestrator = options.orchestrator;
    queue.status = 'running';
    queue.stageIndex = 0;
    const queueSessions = queue.stages[0].sessions;
    for (let index = 0; index < queueSessions.length; index++) {
      const session = queueSessions[index];
      const optionsSession = options.sessions[index];
      session.status = optionsSession.status ?? 'running';
      session.reason = undefined;
      if (optionsSession.withChat) {
        const chat = createAgentSession({
          project_id: project.id, task_id: task.id,
          step_ids: session.points ?? [],
          agent_id: optionsSession.chatAgentId ?? optionsSession.agentId,
          role: 'executor', policy: 'allow-all',
        });
        session.sessionId = chat.id;
      }
    }
    execution.saveQueue(queue);
    const orch = new Orchestrator(queue);
    orch.supervisor = new QueueSupervisor(orch);
    return { task, queue, sessions: queueSessions, orch, supervisor: orch.supervisor };
  };

  try {
    await t.test('normal steps keep the orchestrator asleep, executor deviations are counted and old ones are superseded', async () => {
      await configureOrchestrator();
      // A regular step auto-completes through complete_step without deviations.
      const regular = tasks.createTask({ project_id: project.id, title: 'Regular step' });
      preparation.createPlan({ task_id: regular.id, content: '- [ ] (p1) Implement' });
      const [oldDeviation] = deviations.recordTaskDeviations({
        taskId: regular.id, stepIds: ['p1'], planVersion: 1, source: 'orchestrator',
        items: [{ summary: 'Old compromise', reason: 'No longer needed' }],
      });
      const queue = execution.replaceStages(execution.getQueue(regular.id, project.id), [{ sessions: [{ points: ['p1'], agentId: plainAgent.id }] }]);
      execution.saveQueue(queue);
      const regularOrch = new Orchestrator(execution.getQueue(regular.id, project.id));
      await regularOrch.start();
      await until(() => regularOrch.queue.status === 'finished', 'regular queue should finish');
      assert.equal(orchestratorChats(regular.id).length, 0);
      assert.equal(regularOrch.queue.orchestratorSessionId, undefined);
      assert.equal(deviations.listTaskDeviations(regular.id).find(item => item.id === oldDeviation.id)?.status, 'superseded');
      const regularFinished = broadcastEvents.filter(event => event.type === 'queue_finished' && event.taskId === regular.id).at(-1);
      assert.equal(regularFinished?.deviations, 0);

      // Executor-only deviations do not wake the orchestrator but are counted at the finish.
      const executorRun = await startQueue({ title: 'Executor deviation', agentId: deviationAgent.id });
      await until(() => executorRun.orch.queue.status === 'finished', 'executor deviation queue should finish');
      assert.equal(orchestratorChats(executorRun.task.id).length, 0);
      const saved = deviations.listTaskDeviations(executorRun.task.id);
      assert.equal(saved.length, 1);
      assert.equal(saved[0].source, 'executor');
      assert.equal(saved[0].status, 'open');
      assert.equal(saved[0].stepSessionId, executorRun.orch.runStepSessionIds[0]);
      const executorFinished = broadcastEvents.filter(event => event.type === 'queue_finished' && event.taskId === executorRun.task.id).at(-1);
      assert.equal(executorFinished?.deviations, 1);
    });

    await t.test('only running steps of kind steps are intercepted; review and review_first keep their flow', async () => {
      await configureOrchestrator();

      // request_help followed by turn_end stays in orchestrating.
      const helpRun = await startQueue({ title: 'Help incident', agentId: requestHelpAgent.id });
      const helpSession = helpRun.orch.sessions()[0];
      const helpExecutor = listSessions(project.id).find(session => session.task_id === helpRun.task.id && session.role === 'executor')!;
      assert.equal(helpExecutor.metadata.queue_step, true);
      await until(() => helpSession.status === 'orchestrating');
      await until(() => history(helpExecutor.id).some(event => event.type === 'turn_end'));
      await new Promise(resolve => setTimeout(resolve, 80));
      assert.equal(helpSession.status, 'orchestrating');
      assert.equal(helpSession.reason, undefined);
      const helpOrchChatId = helpRun.orch.queue.orchestratorSessionId!;
      assert.ok(helpOrchChatId);
      const helpOrchChat = getSession(helpOrchChatId);
      assert.equal(helpOrchChat.role, 'queue-orchestrator');
      assert.equal(helpOrchChat.policy, 'read-only');
      assert.equal(helpOrchChat.task_id, helpRun.task.id);
      await until(() => history(helpOrchChatId).some(event => event.type === 'user'));
      assert.ok(!execution.blockedQueues().some(queue => queue.taskId === helpRun.task.id), 'orchestrating step is not blocked');
      await stopOrchestrator(helpRun.orch);
      assert.equal(helpRun.orch.queue.status, 'stopped');
      assert.equal(typeof getSession(helpOrchChatId).metadata.workFinishedAt, 'number');
      assert.equal(helpRun.orch.queue.orchestratorSessionId, helpOrchChatId);

      // turn_end without complete_step is intercepted too.
      const noReportRun = await startQueue({ title: 'No report incident', agentId: noReportAgent.id });
      const noReportSession = noReportRun.orch.sessions()[0];
      await until(() => noReportSession.status === 'orchestrating');
      await new Promise(resolve => setTimeout(resolve, 80));
      assert.equal(noReportSession.status, 'orchestrating');
      await stopOrchestrator(noReportRun.orch);

      // error-state is intercepted as an orchestrator incident.
      const errorRun = await startQueue({ title: 'Error incident', agentId: failAgent.id });
      const errorSession = errorRun.orch.sessions()[0];
      await until(() => errorSession.status === 'orchestrating');
      await stopOrchestrator(errorRun.orch);

      // Review steps are never intercepted.
      const reviewTask = tasks.createTask({ project_id: project.id, title: 'Review step' });
      preparation.createPlan({ task_id: reviewTask.id, content: '- [ ] (p1) Implement' });
      const reviewQueue = execution.replaceStages(execution.getQueue(reviewTask.id, project.id), [{
        sessions: [{ kind: 'review', agentId: holdIncidentAgent.id, points: ['p1'] }],
      }]);
      const reviewSession = reviewQueue.stages[0].sessions[0];
      reviewSession.status = 'running';
      const reviewChat = createAgentSession({
        project_id: project.id, task_id: reviewTask.id, agent_id: holdIncidentAgent.id, role: 'task-reviewer', policy: 'read-only',
      });
      updateSession(reviewChat.id, { status: 'waiting', reason: 'Review question' });
      reviewSession.sessionId = reviewChat.id;
      execution.saveQueue(reviewQueue);
      const reviewOrch = new Orchestrator(reviewQueue);
      reviewOrch.supervisor = new QueueSupervisor(reviewOrch);
      await reviewOrch.onChatTurnEnd(reviewChat.id);
      assert.equal(reviewSession.status, 'waiting_for_developer');
      assert.equal(orchestratorChats(reviewTask.id).length, 0);
      await stopOrchestrator(reviewOrch);

      // review_first preflight goes to ready_for_execution without an orchestrator chat.
      const reviewFirstRun = await startQueue({
        title: 'Review first', agentId: noReportAgent.id,
        sessions: [{ agentId: noReportAgent.id, points: ['p1'], queueMode: 'review_first' }],
      });
      const reviewFirstSession = reviewFirstRun.orch.sessions()[0];
      await until(() => reviewFirstSession.status === 'ready_for_execution');
      assert.equal(reviewFirstRun.orch.queue.orchestratorSessionId, undefined);
      assert.equal(orchestratorChats(reviewFirstRun.task.id).length, 0);
      await stopOrchestrator(reviewFirstRun.orch);
    });

    await t.test('the queue orchestrator config maps reasoningEffort to effort and builds the briefing', async () => {
      await configureOrchestrator({ enabled: false, agentId: plainAgent.id });
      const { task, sessions, orch, supervisor } = await directTask({
        title: 'Orchestrator config',
        sessions: [{ agentId: holdIncidentAgent.id, withChat: true, chatAgentId: noReportAgent.id }],
        orchestrator: { enabled: true, agentId: holdIncidentAgent.id, reasoningEffort: 'high' },
      });
      const session = sessions[0];
      addEvent(session.sessionId!, 'user', { text: 'Step message' });
      deviations.recordTaskDeviations({
        taskId: task.id, stepIds: ['p1'], planVersion: 1, source: 'executor',
        stepSessionId: session.sessionId, items: [{ summary: 'Open compromise', reason: 'Accepted earlier' }],
      });
      await supervisor.handleIncident(session, 'request_help', 'why it stopped');
      await until(() => !!orch.queue.orchestratorSessionId);
      const orchestratorChatId = orch.queue.orchestratorSessionId!;
      const chat = getSession(orchestratorChatId);
      assert.equal(chat.agent_id, holdIncidentAgent.id);
      assert.equal(chat.metadata.reasoningEffort, 'high');
      assert.equal(chat.policy, 'read-only');
      assert.match(String(chat.metadata.briefing), /read-only orchestrator/);
      assert.match(String(chat.metadata.briefing), /Open compromise/);
      assert.equal(execution.getQueue(task.id, project.id).orchestratorSessionId, orchestratorChatId);

      await until(() => history(orchestratorChatId).filter(event => event.type === 'user').length === 1);
      await untilTurn(orchestratorChatId);
      const recorded = supervisor.recordIncidentDeviation(orchestratorChatId, session.id, {
        summary: 'Compromise accepted', reason: 'Minor local adaptation',
      });
      assert.equal(recorded.source, 'orchestrator');
      assert.equal(recorded.orchestratorSessionId, orchestratorChatId);
      assert.equal(recorded.stepSessionId, session.sessionId);
      assert.deepEqual(recorded.stepIds, ['p1']);
      assert.equal(recorded.status, 'open');
      const log = supervisor.getStepLog(orchestratorChatId, session.id, 10);
      assert.equal(log.step.id, session.id);
      assert.equal(log.step.status, 'orchestrating');
      assert.equal(log.trigger, 'request_help');
      assert.equal(log.reason, 'why it stopped');
      assert.ok(log.events.some(event => event.type === 'user' && event.payload.text === 'Step message'));
      assert.ok(log.deviations.some(item => item.id === recorded.id));
      assert.throws(() => supervisor.getStepLog(orchestratorChatId, 'missing-step'), DomainError);
      await stopOrchestrator(orch);
    });

    await t.test('parallel incidents serialize through one chat and blockedQueues ignores orchestrating', async () => {
      await configureOrchestrator();
      const run = await startQueue({
        title: 'Parallel incidents', plan: '- [ ] (p1) First\n- [ ] (p2) Second',
        sessions: [{ agentId: requestHelpAgent.id, points: ['p1'] }, { agentId: requestHelpAgent.id, points: ['p2'] }],
      });
      const sessions = run.orch.sessions();
      await until(() => sessions.every(session => session.status === 'orchestrating'));
      await until(() => !!run.orch.queue.orchestratorSessionId);
      const chatId = run.orch.queue.orchestratorSessionId!;
      await until(() => history(chatId).filter(event => event.type === 'user').length >= 1);
      await new Promise(resolve => setTimeout(resolve, 150));
      assert.equal(orchestratorChats(run.task.id).length, 1);
      assert.equal(history(chatId).filter(event => event.type === 'user').length, 1, 'second incident waits in the FIFO queue');
      assert.ok(!execution.blockedQueues().some(queue => queue.taskId === run.task.id));
      await stopOrchestrator(run.orch);
    });

    await t.test('immediate repeated incidents see the incremented saved attempts and stop at the limit', async () => {
      await configureOrchestrator();
      const { task, sessions, orch, supervisor } = await directTask({
        title: 'Attempt limit',
        sessions: [{ agentId: requestHelpAgent.id, withChat: true, chatAgentId: requestHelpAgent.id }],
      });
      const session = sessions[0];
      await supervisor.handleIncident(session, 'request_help', 'initial');
      await until(() => !!orch.queue.orchestratorSessionId);
      const chatId = orch.queue.orchestratorSessionId!;
      await until(() => history(chatId).filter(event => event.type === 'user').length === 1);
      await untilTurn(chatId);

      for (let attempt = 1; attempt <= 3; attempt++) {
        await untilTurn(chatId);
        await supervisor.applyDecision(chatId, session.id, { kind: 'reply', message: `Continue ${attempt}` });
        if (attempt < 3) {
          await until(() => session.status === 'orchestrating', 'the repeated incident should be accepted');
          const stored = execution.getQueue(task.id, project.id).stages[0].sessions[0];
          assert.equal(stored.orchestratorAttempts, attempt);
          assert.equal(stored.status, 'orchestrating');
          await host.cancelSession(chatId);
          await until(() => history(chatId).filter(event => event.type === 'user').length === attempt + 1, 'next incident prompt should be sent');
        } else {
          await until(() => session.status === 'waiting_for_developer', 'fourth incident should wait for the developer');
        }
      }
      assert.equal(session.orchestratorAttempts, 3);
      assert.equal(session.status, 'waiting_for_developer');
      const stored = execution.getQueue(task.id, project.id).stages[0].sessions[0];
      assert.equal(stored.orchestratorAttempts, 3);
      assert.equal(history(chatId).filter(event => event.type === 'user').length, 3, 'no fourth orchestrator prompt');
      await stopOrchestrator(orch);

      // Restart also sees the saved attempt before launching the new executor chat.
      const restart = await directTask({
        title: 'Attempt after restart',
        sessions: [{ agentId: requestHelpAgent.id, withChat: true, chatAgentId: requestHelpAgent.id }],
      });
      const restartSession = restart.sessions[0];
      const oldChatId = restartSession.sessionId;
      await restart.supervisor.handleIncident(restartSession, 'request_help', 'initial');
      await until(() => !!restart.orch.queue.orchestratorSessionId);
      const restartOrchChat = restart.orch.queue.orchestratorSessionId!;
      await until(() => history(restartOrchChat).filter(event => event.type === 'user').length === 1);
      await untilTurn(restartOrchChat);
      await restart.supervisor.applyDecision(restartOrchChat, restartSession.id, { kind: 'restart', reason: 'start over' });
      await until(() => restartSession.status === 'orchestrating' && restartSession.sessionId !== oldChatId);
      assert.equal(restartSession.orchestratorAttempts, 1);
      assert.equal(execution.getQueue(restart.task.id, project.id).stages[0].sessions[0].orchestratorAttempts, 1);
      await stopOrchestrator(restart.orch);
    });

    await t.test('concurrent decisions, cancellation and apply failures neither double-apply nor hang', async () => {
      await configureOrchestrator();

      // Concurrent terminal decisions: only the first one is applied.
      const concurrent = await directTask({
        title: 'Concurrent decision',
        sessions: [{ agentId: holdIncidentAgent.id }],
      });
      const concurrentSession = concurrent.sessions[0];
      await concurrent.supervisor.handleIncident(concurrentSession, 'request_help', 'choose');
      await until(() => !!concurrent.orch.queue.orchestratorSessionId);
      const concurrentChat = concurrent.orch.queue.orchestratorSessionId!;
      await until(() => history(concurrentChat).filter(event => event.type === 'user').length === 1);
      await untilTurn(concurrentChat);
      const results = await Promise.allSettled([
        concurrent.supervisor.applyDecision(concurrentChat, concurrentSession.id, {
          kind: 'escalate', summary: 'Developer required', options: ['Option A', 'Option B'],
        }),
        concurrent.supervisor.applyDecision(concurrentChat, concurrentSession.id, { kind: 'complete', summary: 'Too late' }),
      ]);
      assert.equal(results[0].status, 'fulfilled');
      assert.equal(results[1].status, 'rejected');
      assert.equal(concurrentSession.status, 'waiting_for_developer');
      assert.match(concurrentSession.reason ?? '', /Developer required/);
      assert.match(concurrentSession.reason ?? '', /Option A/);
      assert.equal(concurrentSession.orchestratorAttempts, 1);
      assert.equal(execution.getQueue(concurrent.task.id, project.id).stages[0].sessions[0].orchestratorAttempts, 1);
      await stopOrchestrator(concurrent.orch);

      // Cancelling a queued incident removes it; cancelling an active incident rejects applyDecision.
      const cancel = await directTask({
        title: 'Cancel incidents', plan: '- [ ] (p1) First\n- [ ] (p2) Second',
        sessions: [{ agentId: holdIncidentAgent.id, points: ['p1'] }, { agentId: holdIncidentAgent.id, points: ['p2'] }],
      });
      const [firstSession, secondSession] = cancel.sessions;
      await cancel.supervisor.handleIncident(firstSession, 'request_help', 'first');
      await cancel.supervisor.handleIncident(secondSession, 'request_help', 'second');
      await until(() => !!cancel.orch.queue.orchestratorSessionId);
      const cancelChat = cancel.orch.queue.orchestratorSessionId!;
      await until(() => history(cancelChat).filter(event => event.type === 'user').length === 1);
      await untilTurn(cancelChat);
      cancel.supervisor.cancelStepIncident(secondSession.id);
      await cancel.supervisor.applyDecision(cancelChat, firstSession.id, { kind: 'escalate', summary: 'First escalated' });
      assert.equal(firstSession.status, 'waiting_for_developer');
      await host.cancelSession(cancelChat);
      await new Promise(resolve => setTimeout(resolve, 150));
      assert.equal(history(cancelChat).filter(event => event.type === 'user').length, 1, 'cancelled queued incident was not processed');
      assert.equal(secondSession.orchestratorAttempts ?? 0, 0);
      await stopOrchestrator(cancel.orch);

      const activeCancel = await directTask({
        title: 'Cancel active incident',
        sessions: [{ agentId: holdIncidentAgent.id }],
      });
      const activeSession = activeCancel.sessions[0];
      await activeCancel.supervisor.handleIncident(activeSession, 'request_help', 'cancel me');
      await until(() => !!activeCancel.orch.queue.orchestratorSessionId);
      const activeCancelChat = activeCancel.orch.queue.orchestratorSessionId!;
      await until(() => history(activeCancelChat).filter(event => event.type === 'user').length === 1);
      await untilTurn(activeCancelChat);
      activeCancel.supervisor.cancelStepIncident(activeSession.id);
      await assert.rejects(
        () => activeCancel.supervisor.applyDecision(activeCancelChat, activeSession.id, { kind: 'escalate', summary: 'Too late' }),
        DomainError,
      );
      assert.equal(activeSession.orchestratorAttempts ?? 0, 0);
      assert.notEqual(activeSession.status, 'waiting_for_developer');
      await stopOrchestrator(activeCancel.orch);

      // A failure while applying the decision moves the step to waiting_for_developer.
      const failedApply = await directTask({
        title: 'Apply failure',
        sessions: [{ agentId: holdIncidentAgent.id }],
      });
      const failedSession = failedApply.sessions[0];
      await failedApply.supervisor.handleIncident(failedSession, 'request_help', 'reply failure');
      await until(() => !!failedApply.orch.queue.orchestratorSessionId);
      const failedApplyChat = failedApply.orch.queue.orchestratorSessionId!;
      await until(() => history(failedApplyChat).filter(event => event.type === 'user').length === 1);
      await untilTurn(failedApplyChat);
      await assert.rejects(
        () => failedApply.supervisor.applyDecision(failedApplyChat, failedSession.id, { kind: 'reply', message: 'continue' }),
        /активного чата/,
      );
      assert.equal(failedSession.status, 'waiting_for_developer');
      assert.match(failedSession.reason ?? '', /Ошибка оркестратора/);
      assert.match(failedSession.reason ?? '', /активного чата/);
      assert.equal(failedSession.orchestratorAttempts, 1);
      await stopOrchestrator(failedApply.orch);
    });

    await t.test('a developer turn in the orchestrator chat handles the escalation and records human decisions', async () => {
      await configureOrchestrator();
      const { task, sessions, orch, supervisor } = await directTask({
        title: 'Developer turn',
        sessions: [{ agentId: holdIncidentAgent.id }],
      });
      const session = sessions[0];
      await supervisor.handleIncident(session, 'request_help', 'initial');
      await until(() => !!orch.queue.orchestratorSessionId);
      const chatId = orch.queue.orchestratorSessionId!;
      await until(() => history(chatId).filter(event => event.type === 'user').length === 1);
      await untilTurn(chatId);
      await supervisor.applyDecision(chatId, session.id, { kind: 'escalate', summary: 'Send to developer', options: ['Allow', 'Rework'] });
      assert.equal(session.status, 'waiting_for_developer');
      assert.match(session.reason ?? '', /Allow/);
      assert.ok(broadcastEvents.some(event => event.type === 'orchestrator_waiting' && event.taskId === task.id && event.orchestratorSessionId === chatId));
      await host.cancelSession(chatId);
      await until(() => getSession(chatId).status === 'waiting', 'orchestrator chat waits for the developer');

      // A developer note wakes the orchestrator as part of the waiting escalation; ending without a tool keeps it waiting.
      await host.sendPrompt(chatId, [{ type: 'text', text: 'Developer note' }]);
      await until(() => history(chatId).filter(event => event.type === 'user').length === 2);
      await until(() => history(chatId).filter(event => event.type === 'turn_end').length >= 2);
      await until(() => getSession(chatId).status === 'waiting', 'orchestrator chat waits for the developer after a note');
      assert.equal(session.status, 'waiting_for_developer');
      assert.doesNotMatch(session.reason ?? '', /Ошибка оркестратора/);

      // The developer's next turn can apply a terminal decision and approve a deviation as a human decision.
      await host.sendPrompt(chatId, [{ type: 'text', text: 'Allow this local deviation' }]);
      await until(() => history(chatId).filter(event => event.type === 'user').length === 3);
      await until(() => (supervisor as unknown as { activeIncident?: { trigger?: string } }).activeIncident?.trigger === 'developer_reply');
      await supervisor.applyDecision(chatId, session.id, {
        kind: 'complete', summary: 'Accepted after developer decision',
        deviation: { summary: 'Local deviation', reason: 'Developer allowed it' },
      });
      await until(() => session.status === 'complete');
      const [recorded] = deviations.listTaskDeviations(task.id);
      assert.equal(recorded.decidedBy, 'developer');
      assert.equal(recorded.humanDecision, true);
      await stopOrchestrator(orch);
    });

    await t.test('orchestrator failures fail fast across the current and queued incidents without counting attempts', async () => {
      await configureOrchestrator({ agentId: plainAgent.id });
      const turnEnd = await directTask({
        title: 'Turn end without decision', plan: '- [ ] (p1) First\n- [ ] (p2) Second',
        sessions: [{ agentId: holdIncidentAgent.id, points: ['p1'] }, { agentId: holdIncidentAgent.id, points: ['p2'] }],
      });
      const [turnFirst, turnSecond] = turnEnd.sessions;
      await Promise.all([
        turnEnd.supervisor.handleIncident(turnFirst, 'request_help', 'first'),
        turnEnd.supervisor.handleIncident(turnSecond, 'request_help', 'second'),
      ]);
      await until(() => turnFirst.status === 'waiting_for_developer' && turnSecond.status === 'waiting_for_developer');
      assert.match(turnFirst.reason ?? '', /Ошибка оркестратора/);
      assert.match(turnSecond.reason ?? '', /Ошибка оркестратора/);
      assert.equal(turnFirst.orchestratorAttempts ?? 0, 0);
      assert.equal(turnSecond.orchestratorAttempts ?? 0, 0);
      const stored = execution.getQueue(turnEnd.task.id, project.id).stages[0].sessions;
      assert.equal(stored[0].orchestratorAttempts ?? 0, 0);
      assert.equal(stored[1].orchestratorAttempts ?? 0, 0);
      assert.equal(orchestratorChats(turnEnd.task.id).length, 1);
      await stopOrchestrator(turnEnd.orch);

      await configureOrchestrator({ agentId: failAgent.id });
      const errorRun = await directTask({
        title: 'Orchestrator error',
        sessions: [{ agentId: holdIncidentAgent.id }],
      });
      const errorSession = errorRun.sessions[0];
      await errorRun.supervisor.handleIncident(errorSession, 'request_help', 'fail');
      await until(() => errorSession.status === 'waiting_for_developer');
      assert.match(errorSession.reason ?? '', /Ошибка оркестратора/);
      assert.match(errorSession.reason ?? '', /Mock prompt failure/);
      assert.equal(errorSession.orchestratorAttempts ?? 0, 0);
      await stopOrchestrator(errorRun.orch);
    });

    await t.test('a new start keeps the unfinished run orchestrator chat and initQueues stops orchestrating steps', async () => {
      await configureOrchestrator();
      const task = tasks.createTask({ project_id: project.id, title: 'Kept orchestrator chat' });
      preparation.createPlan({ task_id: task.id, content: '- [ ] (p1) Implement' });
      const queue = execution.replaceStages(execution.getQueue(task.id, project.id), [{
        sessions: [{ points: ['p1'], agentId: requestHelpAgent.id }],
      }]);
      execution.saveQueue(queue);
      const first = new Orchestrator(execution.getQueue(task.id, project.id));
      await first.start();
      await until(() => !!first.queue.orchestratorSessionId);
      const oldChatId = first.queue.orchestratorSessionId!;
      await until(() => history(oldChatId).some(event => event.type === 'user'));
      await first.stop();
      const stopped = execution.getQueue(task.id, project.id);
      assert.equal(stopped.status, 'stopped');
      assert.equal(stopped.orchestratorSessionId, oldChatId);
      assert.equal(typeof getSession(oldChatId).metadata.workFinishedAt, 'number');

      const second = new Orchestrator(stopped);
      await second.start();
      assert.equal(second.queue.orchestratorSessionId, oldChatId, 'unfinished work keeps its orchestrator chat across stop and start');
      assert.notEqual(second.queue.history?.[0]?.orchestratorSessionId, oldChatId);
      await second.stop();

      const restartTask = tasks.createTask({ project_id: project.id, title: 'Restart cleanup' });
      const restartQueue = execution.replaceStages(execution.getQueue(restartTask.id, project.id), [{
        sessions: [{ points: ['p1'], agentId: holdIncidentAgent.id }],
      }]);
      const restartSession = restartQueue.stages[0].sessions[0];
      restartSession.status = 'orchestrating';
      const orchestratorChat = createAgentSession({
        project_id: project.id, task_id: restartTask.id, agent_id: holdIncidentAgent.id, role: 'queue-orchestrator', policy: 'read-only',
      });
      updateSession(orchestratorChat.id, { status: 'thinking', reason: '' });
      restartQueue.status = 'running';
      restartQueue.orchestratorSessionId = orchestratorChat.id;
      execution.saveQueue(restartQueue);
      execution.initQueues();
      const afterRestart = execution.getQueue(restartTask.id, project.id);
      assert.equal(afterRestart.status, 'stopped');
      assert.match(afterRestart.reason ?? '', /перезапущено/);
      assert.equal(afterRestart.stages[0].sessions[0].status, 'stopped');
      assert.equal(getSession(orchestratorChat.id).status, 'ready');
      assert.match(getSession(orchestratorChat.id).reason, /перезапущено/);
    });

    await t.test('finish disposes the supervisor and marks the orchestrator chat finished', async () => {
      await configureOrchestrator();
      const { task, sessions, orch, supervisor } = await directTask({
        title: 'Finish dispose',
        sessions: [{ agentId: holdIncidentAgent.id }],
      });
      const session = sessions[0];
      await supervisor.handleIncident(session, 'request_help', 'finish me');
      await until(() => !!orch.queue.orchestratorSessionId);
      const chatId = orch.queue.orchestratorSessionId!;
      await until(() => history(chatId).filter(event => event.type === 'user').length === 1);
      await untilTurn(chatId);
      await supervisor.applyDecision(chatId, session.id, { kind: 'complete', summary: 'Orchestrator accepted the step' });
      await until(() => orch.queue.status === 'finished');
      assert.equal(getOrchestrator(task.id), undefined);
      assert.equal(typeof getSession(chatId).metadata.workFinishedAt, 'number');
      assert.equal(orch.queue.orchestratorSessionId, undefined);
      assert.equal(orch.queue.history?.[0].orchestratorSessionId, chatId);
      const finished = broadcastEvents.filter(event => event.type === 'queue_finished' && event.taskId === task.id).at(-1);
      assert.equal(finished?.deviations, 0);
      assert.equal(session.status, 'complete');
    });
  } finally {
    stopBroadcast();
    for (const projectTask of tasks.listTasks(project.id)) {
      const { stopWatchPlanFile } = await import('../../core/preparation/plan-file');
      stopWatchPlanFile(projectTask.id);
    }
    await agents.shutdownSessions().catch(() => {});
    server.closeAllConnections();
    await new Promise<void>(resolve => server.close(() => resolve()));
    if (previousUrl === undefined) delete process.env.PLANGENT_URL; else process.env.PLANGENT_URL = previousUrl;
    closeDb();
    fs.rmSync(temporary, { recursive: true, force: true });
  }
});
