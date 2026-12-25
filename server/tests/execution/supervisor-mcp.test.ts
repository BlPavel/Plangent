import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import type { OrchestratorSessionStatus } from '../../models';

test('queue supervisor MCP tools route decisions and stay restricted to the orchestrator role', async t => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-supervisor-mcp-'));
  process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');
  const git = (cwd: string, ...args: string[]) => {
    assert.ok(!path.relative(temporary, cwd).startsWith('..'));
    return execFileSync('git', ['-c', 'core.autocrlf=false', ...args], { cwd, encoding: 'utf8', windowsHide: true, stdio: 'pipe' }).trim();
  };
  const { closeDb } = await import('../../infrastructure/db/schema');
  await import('../../core-services');
  const agents = await import('../../core/agents');
  const host = await import('../../core/agents/sessions/host');
  const projects = await import('../../core/projects');
  const tasks = await import('../../core/tasks');
  const preparation = await import('../../core/preparation');
  const execution = await import('../../core/execution');
  const deviations = await import('../../core/execution/deviations');
  const { callTool, allowed } = await import('../../api/mcp/server');
  const { isPlangentToolCall } = await import('../../api/mcp/plangent-tools');
  const { Orchestrator, QueueSupervisor, getOrchestrator } = execution;
  const { createAgentSession, history, addEvent } = agents;
  agents.initSessions();
  execution.initQueues();
  agents.configureSessionHost({ mcp: () => [] });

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
  const plainAgent = await makeAgent('Plain worker');
  const holdAgent = await makeAgent('Holding orchestrator', ['--hold-incident']);

  const project = projects.createProject({
    name: 'Supervisor MCP', repo_path: repo, default_agent_id: plainAgent.id,
    git_settings: { base_branch: 'main', orchestrator_enabled: true, orchestrator_agent_id: holdAgent.id },
  });
  const until = async (check: () => boolean, message = 'timed out') => {
    const deadline = Date.now() + 15_000;
    while (!check()) {
      assert.ok(Date.now() < deadline, message);
      await new Promise(resolve => setTimeout(resolve, 25));
    }
  };
  const orchestrators: InstanceType<typeof Orchestrator>[] = [];
  const stopOrchestrator = async (orch: InstanceType<typeof Orchestrator>) => {
    if (getOrchestrator(orch.queue.taskId) === orch) await orch.stop().catch(() => {});
  };

  const startIncident = async (options: {
    title: string;
    sessions: {
      points?: string[];
      agentId?: string;
      status?: OrchestratorSessionStatus;
      withChat?: boolean;
      chatAgentId?: string;
    }[];
    plan?: string;
  }) => {
    const task = tasks.createTask({ project_id: project.id, title: options.title });
    preparation.createPlan({ task_id: task.id, content: options.plan ?? '- [ ] (p1) Implement\n- [ ] (p2) Later' });
    const queue = execution.replaceStages(execution.getQueue(task.id, project.id), [{
      sessions: options.sessions.map(item => ({ agentId: item.agentId ?? plainAgent.id, points: item.points ?? ['p1'] })),
    }]);
    queue.status = 'running';
    queue.stageIndex = 0;
    const sessions = queue.stages[0].sessions;
    for (let index = 0; index < sessions.length; index++) {
      const session = sessions[index];
      const item = options.sessions[index];
      session.status = item.status ?? 'running';
      session.reason = undefined;
      if (item.withChat) {
        const chat = createAgentSession({
          project_id: project.id, task_id: task.id, step_ids: session.points ?? [],
          agent_id: item.chatAgentId ?? plainAgent.id, role: 'executor', policy: 'allow-all',
        });
        session.sessionId = chat.id;
      }
    }
    execution.saveQueue(queue);
    const orch = new Orchestrator(queue);
    orch.supervisor = new QueueSupervisor(orch);
    orchestrators.push(orch);
    const session = sessions[0];
    await orch.supervisor.handleIncident(session, 'request_help', 'initial problem');
    await until(() => !!orch.queue.orchestratorSessionId);
    const orchestratorChatId = orch.queue.orchestratorSessionId!;
    await until(() => history(orchestratorChatId).some(event => event.type === 'user'));
    await until(() => { try { host.captureTurn(orchestratorChatId); return true; } catch { return false; } });
    return { task, queue, sessions, orch, supervisor: orch.supervisor, session, orchestratorChatId };
  };

  try {
    await t.test('log and deviation tools read the incident and record deviations', async () => {
      const setup = await startIncident({
        title: 'Log and deviation',
        sessions: [{ withChat: true }],
      });
      addEvent(setup.session.sessionId!, 'user', { text: 'Executor message' });

      const logResult = await callTool(setup.orchestratorChatId, 'get_queue_step_log', { session_id: setup.session.id });
      assert.equal(logResult.isError, undefined);
      const log = JSON.parse(logResult.content[0].text) as {
        step: { id: string; status: string };
        trigger: string;
        reason: string;
        events: { type: string; payload: Record<string, unknown> }[];
        deviations: unknown[];
      };
      assert.equal(log.step.id, setup.session.id);
      assert.equal(log.step.status, 'orchestrating');
      assert.equal(log.trigger, 'request_help');
      assert.equal(log.reason, 'initial problem');
      assert.ok(log.events.some(event => event.type === 'user' && event.payload.text === 'Executor message'));
      assert.deepEqual(log.deviations, []);

      const limitedResult = await callTool(setup.orchestratorChatId, 'get_queue_step_log', {
        session_id: setup.session.id, limit: 1,
      });
      assert.equal(limitedResult.isError, undefined);
      assert.ok((JSON.parse(limitedResult.content[0].text) as { events: unknown[] }).events.length <= 1);

      const recordedResult = await callTool(setup.orchestratorChatId, 'record_deviation', {
        session_id: setup.session.id, summary: 'Skip flaky test', reason: 'Unrelated module',
      });
      assert.equal(recordedResult.isError, undefined);
      const recorded = JSON.parse(recordedResult.content[0].text) as {
        id: string; source: string; status: string; summary: string; reason: string;
        stepSessionId: string; orchestratorSessionId: string; stepIds: string[];
      };
      assert.equal(recorded.source, 'orchestrator');
      assert.equal(recorded.status, 'open');
      assert.equal(recorded.summary, 'Skip flaky test');
      assert.equal(recorded.reason, 'Unrelated module');
      assert.equal(recorded.stepSessionId, setup.session.sessionId);
      assert.equal(recorded.orchestratorSessionId, setup.orchestratorChatId);
      assert.deepEqual(recorded.stepIds, ['p1']);
      assert.ok(deviations.listTaskDeviations(setup.task.id).some(item => item.id === recorded.id));

      const refreshedResult = await callTool(setup.orchestratorChatId, 'get_queue_step_log', {
        session_id: setup.session.id, limit: 5,
      });
      const refreshed = JSON.parse(refreshedResult.content[0].text) as { deviations: { id: string }[] };
      assert.ok(refreshed.deviations.some(item => item.id === recorded.id));

      await assert.rejects(
        callTool(setup.orchestratorChatId, 'record_deviation', { session_id: setup.session.id, summary: '   ', reason: 'why' }),
        /Invalid summary/,
      );
      await assert.rejects(
        callTool(setup.orchestratorChatId, 'record_deviation', { session_id: setup.session.id, summary: 'ok', reason: '  ' }),
        /Invalid reason/,
      );
      const invalidLimit = await callTool(setup.orchestratorChatId, 'get_queue_step_log', {
        session_id: setup.session.id, limit: 0,
      });
      assert.equal(invalidLimit.isError, true);
      await stopOrchestrator(setup.orch);
    });

    await t.test('reply_to_step resumes the step and rejects a second terminal action', async () => {
      const setup = await startIncident({
        title: 'Reply action',
        sessions: [{ withChat: true }, { points: ['p2'], status: 'queued' }],
      });
      const replyResult = await callTool(setup.orchestratorChatId, 'reply_to_step', {
        session_id: setup.session.id, message: 'Continue with the verified convention',
      });
      assert.equal(replyResult.isError, undefined);
      assert.deepEqual(JSON.parse(replyResult.content[0].text), { ok: true });
      assert.equal(setup.session.status, 'running');
      assert.equal(setup.session.orchestratorAttempts, 1);
      assert.ok(history(setup.session.sessionId!).some(event => event.type === 'user'
        && event.payload.text === 'Continue with the verified convention'));

      const repeated = await callTool(setup.orchestratorChatId, 'escalate_to_developer', {
        session_id: setup.session.id, summary: 'Too late',
      });
      assert.equal(repeated.isError, true);
      assert.match(repeated.content[0].text, /инцидент/i);
      assert.equal(setup.session.orchestratorAttempts, 1);
      await stopOrchestrator(setup.orch);
    });

    await t.test('complete_queue_step accepts the step once', async () => {
      const setup = await startIncident({
        title: 'Complete action',
        sessions: [{}, { points: ['p2'], status: 'queued' }],
      });
      const result = await callTool(setup.orchestratorChatId, 'complete_queue_step', {
        session_id: setup.session.id, summary: 'Work already done',
      });
      assert.equal(result.isError, undefined);
      assert.deepEqual(JSON.parse(result.content[0].text), { ok: true });
      assert.equal(setup.session.status, 'complete');
      assert.equal(setup.session.orchestratorAttempts, 1);

      const repeated = await callTool(setup.orchestratorChatId, 'complete_queue_step', {
        session_id: setup.session.id, summary: 'Again',
      });
      assert.equal(repeated.isError, true);
      assert.match(repeated.content[0].text, /инцидент/i);
      await stopOrchestrator(setup.orch);
    });

    await t.test('restart_queue_step starts a fresh executor chat', async () => {
      const setup = await startIncident({
        title: 'Restart action',
        sessions: [{ agentId: plainAgent.id }, { points: ['p2'], status: 'queued' }],
      });
      const previousChat = setup.session.sessionId;
      const result = await callTool(setup.orchestratorChatId, 'restart_queue_step', {
        session_id: setup.session.id, reason: 'Transient launch failure',
      });
      assert.equal(result.isError, undefined);
      assert.deepEqual(JSON.parse(result.content[0].text), { ok: true });
      assert.equal(setup.session.status, 'running');
      assert.equal(setup.session.orchestratorAttempts, 1);
      assert.ok(setup.session.sessionId);
      assert.notEqual(setup.session.sessionId, previousChat);
      await stopOrchestrator(setup.orch);
    });

    await t.test('skip_queue_step requires a validated deviation', async () => {
      const setup = await startIncident({
        title: 'Skip action',
        sessions: [{}, { points: ['p2'], status: 'queued' }],
      });
      const missing = await callTool(setup.orchestratorChatId, 'skip_queue_step', {
        session_id: setup.session.id, reason: 'Not needed',
      });
      assert.equal(missing.isError, true);
      assert.match(missing.content[0].text, /deviation/i);
      assert.equal(setup.session.status, 'orchestrating');
      assert.equal(setup.session.orchestratorAttempts ?? 0, 0);

      const empty = await callTool(setup.orchestratorChatId, 'skip_queue_step', {
        session_id: setup.session.id, reason: 'Not needed',
        deviation: { summary: ' ', reason: 'Out of scope' },
      });
      assert.equal(empty.isError, true);
      assert.match(empty.content[0].text, /summary and reason/i);
      assert.equal(setup.session.status, 'orchestrating');
      assert.equal(setup.session.orchestratorAttempts ?? 0, 0);

      const skipped = await callTool(setup.orchestratorChatId, 'skip_queue_step', {
        session_id: setup.session.id, reason: 'Not needed',
        deviation: { summary: 'Skipped step', reason: 'Cleared by the developer' },
      });
      assert.equal(skipped.isError, undefined);
      assert.equal(setup.session.status, 'failed');
      assert.equal(setup.session.reason, 'Not needed');
      assert.equal(setup.session.orchestratorAttempts, 1);
      const saved = deviations.listTaskDeviations(setup.task.id);
      assert.equal(saved.length, 1);
      assert.equal(saved[0].source, 'orchestrator');
      assert.equal(saved[0].summary, 'Skipped step');
      assert.equal(saved[0].reason, 'Cleared by the developer');
      assert.equal(saved[0].status, 'open');

      const repeated = await callTool(setup.orchestratorChatId, 'skip_queue_step', {
        session_id: setup.session.id, reason: 'Again',
        deviation: { summary: 'Again', reason: 'Again' },
      });
      assert.equal(repeated.isError, true);
      assert.match(repeated.content[0].text, /инцидент/i);
      await stopOrchestrator(setup.orch);
    });

    await t.test('escalate_to_developer hands the step to the developer once', async () => {
      const setup = await startIncident({
        title: 'Escalate action',
        sessions: [{}, { points: ['p2'], status: 'queued' }],
      });
      const result = await callTool(setup.orchestratorChatId, 'escalate_to_developer', {
        session_id: setup.session.id, summary: 'Product choice required',
      });
      assert.equal(result.isError, undefined);
      assert.deepEqual(JSON.parse(result.content[0].text), { ok: true });
      assert.equal(setup.session.status, 'waiting_for_developer');
      assert.equal(setup.session.orchestratorAttempts, 1);
      assert.match(setup.session.reason ?? '', /Product choice required/);

      const repeated = await callTool(setup.orchestratorChatId, 'complete_queue_step', {
        session_id: setup.session.id, summary: 'Cannot complete',
      });
      assert.equal(repeated.isError, true);
      assert.match(repeated.content[0].text, /инцидент/i);
      await stopOrchestrator(setup.orch);

      const withOptions = await startIncident({
        title: 'Escalate options',
        sessions: [{}, { points: ['p2'], status: 'queued' }],
      });
      const withOptionsResult = await callTool(withOptions.orchestratorChatId, 'escalate_to_developer', {
        session_id: withOptions.session.id, summary: 'Need decision', options: ['Option A', 'Option B'],
      });
      assert.equal(withOptionsResult.isError, undefined);
      assert.match(withOptions.session.reason ?? '', /- Option A\n- Option B/);
      await stopOrchestrator(withOptions.orch);
    });

    await t.test('executor deviation requests go through the orchestrator and resolve_deviation closes records', async () => {
      const task = tasks.createTask({ project_id: project.id, title: 'Deviation request flow' });
      preparation.createPlan({ task_id: task.id, content: '- [ ] (p1) Implement' });
      const queue = execution.replaceStages(execution.getQueue(task.id, project.id), [{
        sessions: [{ agentId: plainAgent.id, points: ['p1'] }],
      }]);
      queue.status = 'running';
      queue.stageIndex = 0;
      const step = queue.stages[0].sessions[0];
      step.status = 'running';
      const execChat = createAgentSession({
        project_id: project.id, task_id: task.id, step_ids: ['p1'],
        agent_id: plainAgent.id, role: 'executor', policy: 'allow-all',
      });
      step.sessionId = execChat.id;
      execution.saveQueue(queue);
      const orch = new Orchestrator(queue);
      orch.supervisor = new QueueSupervisor(orch);
      orchestrators.push(orch);
      agents.updateSession(execChat.id, { status: 'thinking' });
      await new Promise(resolve => setTimeout(resolve, 50));

      const requested = await callTool(execChat.id, 'request_deviation', { summary: 'Skip flaky test', reason: 'Unrelated module' });
      assert.equal(requested.isError, undefined);
      const requestBody = JSON.parse(requested.content[0].text) as { pending?: boolean };
      assert.equal(requestBody.pending, true);
      assert.equal(step.status, 'orchestrating');
      await until(() => !!orch.queue.orchestratorSessionId);
      const chatId = orch.queue.orchestratorSessionId!;
      await until(() => history(chatId).some(event => event.type === 'user' && String(event.payload.text).includes('Skip flaky test')));
      const logResult = await callTool(chatId, 'get_queue_step_log', { session_id: step.id });
      assert.equal(JSON.parse(logResult.content[0].text).trigger, 'deviation_request');

      const approval = await callTool(chatId, 'reply_to_step', {
        session_id: step.id, message: 'Approved, continue',
        deviation: { summary: 'Skip flaky test', reason: 'Unrelated module' },
      });
      assert.equal(approval.isError, undefined);
      await until(() => deviations.listTaskDeviations(task.id).length === 1);
      const [saved] = deviations.listTaskDeviations(task.id);
      assert.equal(saved.decidedBy, 'orchestrator');
      assert.equal(saved.status, 'open');
      assert.equal(saved.stepSessionId, execChat.id);
      assert.equal(step.status, 'running');

      // A developer disagreement is passed to the executor chat, and the executor reports the outcome.
      deviations.disputeDeviation(task.id, saved.id, 'Redo without the skip');
      const fix = await callTool(chatId, 'send_deviation_fix', { deviation_id: saved.id, message: 'Сделай тест зелёным без пропуска' });
      assert.equal(fix.isError, undefined);
      assert.equal((JSON.parse(fix.content[0].text) as { fixState?: string }).fixState, 'assigned');
      await until(() => history(execChat.id).some(event => event.type === 'user' && String(event.payload.text).includes('Сделай тест зелёным без пропуска')));
      await until(() => ['thinking', 'waiting'].includes(agents.getSession(execChat.id).status));
      const cannotFix = await callTool(execChat.id, 'report_deviation_fix', {
        deviation_id: saved.id, outcome: 'cannot_fix', comment: 'Нужно решение разработчика',
      });
      assert.equal(cannotFix.isError, undefined);
      assert.equal((JSON.parse(cannotFix.content[0].text) as { fixState?: string }).fixState, 'needs_human');

      // Without an active orchestrator the executor records the deviation itself.
      const soloTask = tasks.createTask({ project_id: project.id, title: 'Solo deviation' });
      preparation.createPlan({ task_id: soloTask.id, content: '- [ ] (p1) Implement' });
      const soloChat = createAgentSession({
        project_id: project.id, task_id: soloTask.id, step_ids: ['p1'],
        agent_id: plainAgent.id, role: 'executor', policy: 'allow-all',
      });
      agents.updateSession(soloChat.id, { status: 'thinking' });
      const solo = await callTool(soloChat.id, 'request_deviation', { summary: 'Local choice', reason: 'No orchestrator' });
      assert.equal(solo.isError, undefined);
      const soloBody = JSON.parse(solo.content[0].text) as { recorded?: boolean; deviation?: { decidedBy?: string } };
      assert.equal(soloBody.recorded, true);
      assert.equal(soloBody.deviation?.decidedBy, 'executor');
      assert.equal(deviations.listTaskDeviations(soloTask.id).length, 1);

      const resolved = await callTool(chatId, 'resolve_deviation', { deviation_id: saved.id, reason: 'No longer needed' });
      assert.equal(resolved.isError, undefined);
      const resolvedBody = JSON.parse(resolved.content[0].text) as { status: string; resolvedBy: string; resolution: string };
      assert.equal(resolvedBody.status, 'superseded');
      assert.equal(resolvedBody.resolvedBy, 'orchestrator');
      assert.equal(resolvedBody.resolution, 'No longer needed');
      await stopOrchestrator(orch);
    });

    await t.test('tools are restricted to queue-orchestrator and recognized when optional fields are omitted', async () => {
      const orchestrator = createAgentSession({
        project_id: project.id, agent_id: plainAgent.id, role: 'queue-orchestrator', policy: 'read-only',
      });
      const available = allowed(orchestrator);
      for (const name of [
        'get_task_context', 'get_queue_step_log', 'record_deviation', 'reply_to_step',
        'complete_queue_step', 'restart_queue_step', 'skip_queue_step', 'escalate_to_developer',
      ]) {
        assert.ok(available.includes(name as never), name);
      }
      assert.equal(available.includes('run_command' as never), false);
      assert.equal(available.includes('git_action' as never), false);

      const task = tasks.createTask({ project_id: project.id, title: 'Role check' });
      const calls: [string, Record<string, unknown>][] = [
        ['get_queue_step_log', { session_id: 'step' }],
        ['record_deviation', { session_id: 'step', summary: 'x', reason: 'y' }],
        ['reply_to_step', { session_id: 'step', message: 'm' }],
        ['complete_queue_step', { session_id: 'step', summary: 'ok' }],
        ['restart_queue_step', { session_id: 'step', reason: 'r' }],
        ['skip_queue_step', { session_id: 'step', reason: 'r', deviation: { summary: 'x', reason: 'y' } }],
        ['escalate_to_developer', { session_id: 'step', summary: 'ok' }],
      ];
      for (const role of ['executor', 'errand', 'task-chat', 'task-reviewer'] as const) {
        const other = createAgentSession({
          project_id: project.id, task_id: task.id, agent_id: plainAgent.id, role, policy: 'allow-all',
        });
        agents.updateSession(other.id, { status: 'thinking' });
        for (const [name, args] of calls) {
          await assert.rejects(callTool(other.id, name, args), /Tool not allowed for this role/, `${role} ${name}`);
        }
      }

      const recognized: Record<string, unknown>[] = [
        { session_id: 'step' },
        { session_id: 'step', summary: 'Compromise', reason: 'Why' },
        { session_id: 'step', message: 'Continue' },
        { session_id: 'step', summary: 'Done' },
        { session_id: 'step', reason: 'Restart' },
        { session_id: 'step', reason: 'Skip', deviation: { summary: 'Skipped', reason: 'Why' } },
        { session_id: 'step', summary: 'Need help' },
      ];
      for (const rawInput of recognized) {
        assert.equal(isPlangentToolCall({ kind: 'other', title: JSON.stringify(rawInput), rawInput }), true, JSON.stringify(rawInput));
      }
      const unexpected = { session_id: 'step', summary: 'Done', command: 'rm' };
      assert.equal(isPlangentToolCall({ kind: 'other', title: JSON.stringify(unexpected), rawInput: unexpected }), false);
    });
  } finally {
    for (const orch of orchestrators) await stopOrchestrator(orch);
    for (const projectTask of tasks.listTasks(project.id)) {
      const { stopWatchPlanFile } = await import('../../core/preparation/plan-file');
      stopWatchPlanFile(projectTask.id);
    }
    await agents.shutdownSessions().catch(() => {});
    closeDb();
    fs.rmSync(temporary, { recursive: true, force: true });
  }
});
