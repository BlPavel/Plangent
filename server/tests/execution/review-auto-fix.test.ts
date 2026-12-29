import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import express from 'express';
import { once } from 'node:events';

test('queue review auto-fix: iterations, policy, invariants, incidents, pause/stop and opt-out', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-queue-review-auto-fix-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const mock = path.resolve('server/tests/support/mock-acp-agent.mjs');
  await import('../../core-services');
  const { getDb } = await import('../../infrastructure/db/schema');
  const projects = await import('../../core/projects');
  const tasks = await import('../../core/tasks');
  const agents = await import('../../core/agents');
  const host = await import('../../core/agents/sessions/host');
  const execution = await import('../../core/execution');
  const { moduleDependencies } = await import('../../core/execution/dependencies');
  const taskReview = await import('../../core/review/code/task-review');
  const { reviews } = await import('../../core/review/code/reviews');
  const { createReviewStore } = await import('../../infrastructure/db/repositories/review/code');
  const { sessionMcpConfig, mcpRouter } = await import('../../api/mcp/server');
  const { orchestratorRouter } = await import('../../api/http/routes/orchestrator');
  agents.initSessions();
  execution.initQueues();
  host.configureSessionHost({ mcp: sessionMcpConfig });

  const app = express();
  app.use(express.json());
  app.use('/mcp', mcpRouter);
  app.use('/api/projects/:projectId/tasks/:taskId', orchestratorRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const previousUrl = process.env.PLANGENT_URL;
  process.env.PLANGENT_URL = 'http://127.0.0.1:' + (server.address() as { port: number }).port;
  const orchestrators: InstanceType<typeof execution.Orchestrator>[] = [];

  t.after(async () => {
    for (const orch of orchestrators) {
      if (execution.getOrchestrator(orch.queue.taskId) === orch) await orch.stop().catch(() => {});
    }
    for (const project of projects.listProjects()) {
      for (const session of agents.listSessions(project.id)) {
        if (session.status !== 'complete' && session.status !== 'error') await host.closeSession(session.id).catch(() => {});
      }
    }
    await agents.shutdownSessions().catch(() => {});
    server.closeAllConnections();
    await new Promise<void>(resolve => server.close(() => resolve()));
    if (previousUrl === undefined) delete process.env.PLANGENT_URL; else process.env.PLANGENT_URL = previousUrl;
    try { getDb().close(); } catch { /* already closed */ }
    fs.rmSync(root, { recursive: true, force: true });
  });

  const reviewer = await agents.createAgent({ name: 'Queue reviewer', command: process.execPath, acp_command: process.execPath,
    acp_args: [mock, '--hold-task-review'] });
  const fixer = await agents.createAgent({ name: 'Queue fixer', command: process.execPath, acp_command: process.execPath, acp_args: [mock] });
  const holdFixer = await agents.createAgent({ name: 'Queue holding fixer', command: process.execPath, acp_command: process.execPath,
    acp_args: [mock, '--hold-fixer'] });
  const store = createReviewStore();

  let repoIndex = 0;
  function fixture(label: string, settings: Record<string, unknown> = {}) {
    const repo = path.join(root, 'repo-' + (++repoIndex) + '-' + label);
    fs.mkdirSync(repo, { recursive: true });
    const git = (...args: string[]) => execFileSync('git', ['-c', 'core.autocrlf=false', ...args],
      { cwd: repo, encoding: 'utf8', windowsHide: true, stdio: 'pipe' }).trim();
    git('init', '-b', 'main');
    git('config', 'user.name', 'Test');
    git('config', 'user.email', 'test@example.invalid');
    fs.writeFileSync(path.join(repo, 'code.ts'), 'base\n');
    git('add', '.'); git('commit', '-m', 'Base');
    fs.writeFileSync(path.join(repo, 'code.ts'), 'changed\n');
    const project = projects.createProject({ name: 'Queue auto-fix ' + label, repo_path: repo, git_settings: settings as never });
    return { repo, git, project };
  }
  async function until(check: () => boolean, message = 'timed out', timeout = 20000) {
    const deadline = Date.now() + timeout;
    while (!check()) {
      if (Date.now() > deadline) throw new Error(message);
      await new Promise(resolve => setTimeout(resolve, 25));
    }
  }
  const reviewerSessions = (projectId: string, taskId: string) =>
    agents.listSessions(projectId).filter(session => session.role === 'task-reviewer' && session.task_id === taskId);
  const fixerSessions = (projectId: string, taskId: string) =>
    agents.listSessions(projectId).filter(session => session.role === 'task-chat' && session.task_id === taskId && session.metadata.queue_step === true);
  function reviewIdOf(sessionId: string) {
    const session = agents.getSession(sessionId);
    const roundId = session.metadata.task_review_round;
    if (typeof roundId === 'string') {
      const round = store.getRound(roundId);
      if (round) return round.review_id;
    }
    const fromMeta = session.metadata.code_review_id;
    if (typeof fromMeta === 'string') return fromMeta;
    throw new Error('Review id not found for session ' + sessionId);
  }
  let taskIndex = 0;
  async function startReviewQueue(projectId: string, options: {
    label: string;
    reviewAutoFix?: Record<string, unknown>;
    orchestrator?: { enabled: boolean; agentId?: string };
  }) {
    const task = tasks.createTask({ project_id: projectId, key: 'QAF-' + (++taskIndex), title: options.label });
    const queue = execution.replaceStages(execution.getQueue(task.id, projectId), [{
      sessions: [{ kind: 'review', agentId: reviewer.id }],
      ...(options.reviewAutoFix ? { reviewAutoFix: options.reviewAutoFix } : {}),
    }] as never);
    if (options.orchestrator) queue.orchestrator = options.orchestrator;
    execution.saveQueue(queue);
    const orch = new execution.Orchestrator(execution.getQueue(task.id, projectId));
    orchestrators.push(orch);
    await orch.start();
    return { task, orch };
  }
  async function startStagesQueue(projectId: string, stages: unknown[], label: string) {
    const task = tasks.createTask({ project_id: projectId, key: 'QAF-' + (++taskIndex), title: label });
    const queue = execution.replaceStages(execution.getQueue(task.id, projectId), stages as never);
    execution.saveQueue(queue);
    const orch = new execution.Orchestrator(execution.getQueue(task.id, projectId));
    orchestrators.push(orch);
    await orch.start();
    return { task, orch };
  }
  async function waitReviewer(projectId: string, taskId: string, exceptId?: string) {
    let found: ReturnType<typeof agents.listSessions>[number] | undefined;
    try {
      await until(() => {
        found = reviewerSessions(projectId, taskId).find(session => session.id !== exceptId
          && ['starting', 'thinking', 'waiting'].includes(session.status)
          && typeof session.metadata.task_review_round === 'string');
        return !!found;
      }, 'reviewer did not start');
    } catch {
      const sessions = reviewerSessions(projectId, taskId).map(session => ({
        id: session.id, status: session.status, reason: session.reason,
        round: session.metadata.task_review_round, events: agents.history(session.id).map(event => event.type),
      }));
      throw new Error('reviewer did not start: ' + JSON.stringify(sessions));
    }
    return found!;
  }
  async function addFinding(sessionId: string, text: string) {
    return taskReview.addTaskRemark(agents.getSession(sessionId), { scope: 'general', kind: 'fix', text });
  }
  async function submitReview(sessionId: string, summary: string, close = true) {
    await taskReview.submitTaskReview(agents.getSession(sessionId), summary);
    if (close) await host.closeSession(sessionId).catch(() => {});
  }
  function releaseFixer(sessionId: string) {
    agents.updateSession(sessionId, { status: 'complete' });
    host.sessionSignals.emit('turn_end', sessionId);
  }
  const autoFix = (overrides: Record<string, unknown> = {}) =>
    ({ enabled: true, iterations: 2, target: 'new', agent_id: fixer.id, ...overrides });
  const allQueueSessions = (orch: InstanceType<typeof execution.Orchestrator>) =>
    [...orch.queue.stages, ...(orch.queue.history ?? []).flatMap(run => run.stages)].flatMap(stage => stage.sessions);

  await t.test('two iterations add review_fix, rerun review with the same review id and stop early on no findings', async () => {
    const { project } = fixture('early');
    const { task, orch } = await startReviewQueue(project.id, {
      label: 'Early stop', reviewAutoFix: autoFix({ iterations: 2 }),
    });
    const first = await waitReviewer(project.id, task.id);
    const reviewId = reviewIdOf(first.id);
    const firstRange = agents.getSession(first.id).metadata.task_review_range as { mode: string; ref?: string };
    await addFinding(first.id, 'First finding');
    await submitReview(first.id, 'One finding');
    await until(() => !!orch.sessions().find(session => session.kind === 'review_fix' && session.reviewIteration === 1), 'review_fix step was not added');
    const fixStep = orch.sessions().find(session => session.kind === 'review_fix')!;
    assert.equal(fixStep.reviewId, reviewId);
    assert.equal(fixStep.reviewItemIds?.length, 1);
    const second = await waitReviewer(project.id, task.id, first.id);
    assert.equal(reviewIdOf(second.id), reviewId);
    assert.deepEqual(agents.getSession(second.id).metadata.task_review_range, firstRange);
    const secondStep = orch.sessions().find(session => session.kind === 'review' && session.sessionId === second.id)!;
    assert.equal(secondStep.reviewIteration, 2);
    assert.equal(secondStep.reviewId, reviewId);
    assert.equal(store.listRounds(reviewId).length, 3);
    await submitReview(second.id, 'No findings');
    await until(() => orch.queue.status === 'finished', 'queue did not finish after clean second review');
    assert.equal(reviewerSessions(project.id, task.id).length, 2);
    assert.equal(fixerSessions(project.id, task.id).length, 1);
    assert.equal(store.listRounds(reviewId).length, 3, 'no fixer round after a clean second review');
  });

  await t.test('one iteration reviews once and fixes once without a control review', async () => {
    const { project } = fixture('single');
    const { task, orch } = await startReviewQueue(project.id, {
      label: 'One iteration', reviewAutoFix: autoFix({ iterations: 1 }),
    });
    const first = await waitReviewer(project.id, task.id);
    const reviewId = reviewIdOf(first.id);
    await addFinding(first.id, 'Only finding');
    await submitReview(first.id, 'Finding');
    await until(() => orch.queue.status === 'finished', 'queue did not finish after one iteration');
    assert.equal(reviewerSessions(project.id, task.id).length, 1);
    assert.equal(fixerSessions(project.id, task.id).length, 1);
    assert.equal(store.listRounds(reviewId).length, 2);
    assert.equal(orch.queue.history?.[0]?.stages.some(stage => stage.sessions.some(session => session.kind === 'review_fix')), true);
  });

  await t.test('an empty diff after the fix finishes the cycle without a second review', async () => {
    const { project, repo } = fixture('empty-diff');
    const { task, orch } = await startReviewQueue(project.id, {
      label: 'Empty diff', reviewAutoFix: autoFix({ iterations: 2, agent_id: holdFixer.id }),
    });
    const first = await waitReviewer(project.id, task.id);
    await addFinding(first.id, 'Finding to fix');
    await submitReview(first.id, 'Finding');
    let fixStep: typeof orch.queue.stages[number]['sessions'][number] | undefined;
    await until(() => {
      fixStep = orch.sessions().find(session => session.kind === 'review_fix' && !!session.sessionId);
      return !!fixStep && agents.getSession(fixStep.sessionId!).status === 'thinking';
    }, 'holding fixer did not start');
    fs.writeFileSync(path.join(repo, 'code.ts'), 'base\n');
    releaseFixer(fixStep!.sessionId!);
    await until(() => orch.queue.status === 'finished', 'queue did not finish on an empty diff');
    assert.equal(reviewerSessions(project.id, task.id).length, 1);
    assert.equal(fixerSessions(project.id, task.id).length, 1);
    assert.equal(store.listRounds(reviewIdOf(first.id)).length, 2);
  });

  await t.test('per-iteration, reviewAutoFix and fixer_agent_policy permissions follow the priority order', async () => {
    const first = fixture('policy-chain', { fixer_agent_policy: 'ask' });
    const chain = await startReviewQueue(first.project.id, {
      label: 'Policy chain',
      reviewAutoFix: autoFix({
        iterations: 2,
        per_iteration: [
          { target: 'new', agent_id: fixer.id },
          { target: 'new', agent_id: fixer.id, policy: 'allow-all' },
        ],
      }),
    });
    const firstReviewer = await waitReviewer(first.project.id, chain.task.id);
    await addFinding(firstReviewer.id, 'First round');
    await submitReview(firstReviewer.id, 'First round');
    const secondReviewer = await waitReviewer(first.project.id, chain.task.id, firstReviewer.id);
    const firstFix = allQueueSessions(chain.orch).find(session => session.kind === 'review_fix' && session.reviewIteration === 1)!;
    assert.equal(firstFix.permissionPolicy, 'ask');
    assert.equal(agents.getSession(firstFix.sessionId!).policy, 'ask');
    await addFinding(secondReviewer.id, 'Second round');
    await submitReview(secondReviewer.id, 'Second round');
    await until(() => chain.orch.queue.status === 'finished', 'policy chain queue did not finish');
    const secondFix = allQueueSessions(chain.orch).find(session => session.kind === 'review_fix' && session.reviewIteration === 2)!;
    assert.equal(secondFix.permissionPolicy, 'allow-all');
    assert.equal(agents.getSession(secondFix.sessionId!).policy, 'allow-all');

    const second = fixture('policy-config', { fixer_agent_policy: 'ask' });
    const configured = await startReviewQueue(second.project.id, {
      label: 'Policy config',
      reviewAutoFix: autoFix({ iterations: 1, policy: 'allow-edits' }),
    });
    const reviewer2 = await waitReviewer(second.project.id, configured.task.id);
    await addFinding(reviewer2.id, 'Configured policy');
    await submitReview(reviewer2.id, 'Configured policy');
    await until(() => configured.orch.queue.status === 'finished', 'configured policy queue did not finish');
    const fix = allQueueSessions(configured.orch).find(session => session.kind === 'review_fix')!;
    assert.equal(fix.permissionPolicy, 'allow-edits');
    assert.equal(agents.getSession(fix.sessionId!).policy, 'allow-edits');
  });

  await t.test('an external branch change before review_fix fails the cycle without starting a fixer', async () => {
    const { project, git } = fixture('branch-change');
    const { task, orch } = await startReviewQueue(project.id, {
      label: 'Branch change', reviewAutoFix: autoFix({ iterations: 2 }),
    });
    const first = await waitReviewer(project.id, task.id);
    await addFinding(first.id, 'Finding before external change');
    git('checkout', '-b', 'external-switch');
    await submitReview(first.id, 'Finding');
    await until(() => orch.queue.status === 'failed', 'queue did not fail on changed branch');
    assert.match(orch.queue.reason ?? '', /Ветка или HEAD|Ревью/);
    assert.equal(orch.sessions().some(session => session.kind === 'review_fix'), false);
    assert.equal(fixerSessions(project.id, task.id).length, 0);
  });

  await t.test('a closed review before the next review iteration fails the cycle without launching it', async () => {
    const { project } = fixture('closed-review');
    const { task, orch } = await startReviewQueue(project.id, {
      label: 'Closed review', reviewAutoFix: autoFix({ iterations: 2, agent_id: holdFixer.id }),
    });
    const first = await waitReviewer(project.id, task.id);
    const reviewId = reviewIdOf(first.id);
    await addFinding(first.id, 'Finding before closing');
    await submitReview(first.id, 'Finding');
    let fixStep: typeof orch.queue.stages[number]['sessions'][number] | undefined;
    await until(() => {
      fixStep = orch.sessions().find(session => session.kind === 'review_fix' && !!session.sessionId);
      return !!fixStep && agents.getSession(fixStep.sessionId!).status === 'thinking';
    }, 'holding fixer did not start');
    store.updateReview(reviewId, { status: 'closed' });
    releaseFixer(fixStep!.sessionId!);
    await until(() => orch.queue.status === 'failed', 'queue did not fail on closed review');
    assert.match(orch.queue.reason ?? '', /Ревью закрыто/);
    await until(() => reviewerSessions(project.id, task.id).length === 1, 'a second reviewer should not be launched');
    assert.equal(store.listRounds(reviewId).length, 2);
  });

  await t.test('needs_decision asks the queue orchestrator when enabled, otherwise waits for the developer', async () => {
    const enabled = fixture('decision-orchestrator');
    const queued = await startReviewQueue(enabled.project.id, {
      label: 'Decision orchestrator',
      reviewAutoFix: autoFix({ iterations: 2, agent_id: holdFixer.id }),
      orchestrator: { enabled: true, agentId: fixer.id },
    });
    const first = await waitReviewer(enabled.project.id, queued.task.id);
    const firstFinding = await addFinding(first.id, 'Disputed change');
    await submitReview(first.id, 'Finding');
    let fixStep: typeof queued.orch.queue.stages[number]['sessions'][number] | undefined;
    await until(() => {
      fixStep = queued.orch.sessions().find(session => session.kind === 'review_fix' && !!session.sessionId);
      return !!fixStep && agents.getSession(fixStep.sessionId!).status === 'thinking';
    }, 'holding fixer did not start for orchestrator test');
    const incidents: { sessionId: string; trigger: string; reason: string }[] = [];
    queued.orch.supervisor.handleIncident = async (session, trigger, reason) => {
      incidents.push({ sessionId: session.id, trigger, reason });
    };
    await reviews().replyItem(agents.getSession(fixStep!.sessionId!), firstFinding.item.id, { kind: 'disagree', text: 'Не согласен с замечанием' });
    releaseFixer(fixStep!.sessionId!);
    await until(() => incidents.length > 0, 'orchestrator incident was not requested');
    assert.equal(incidents[0].sessionId, fixStep!.id);
    assert.equal(incidents[0].trigger, 'review_needs_decision');
    assert.match(incidents[0].reason, /Не согласен с замечанием/);
    assert.equal(reviewerSessions(enabled.project.id, queued.task.id).length, 1);

    const disabled = fixture('decision-developer');
    const waiting = await startReviewQueue(disabled.project.id, {
      label: 'Decision developer',
      reviewAutoFix: autoFix({ iterations: 2, agent_id: holdFixer.id }),
      orchestrator: { enabled: false },
    });
    const reviewer2 = await waitReviewer(disabled.project.id, waiting.task.id);
    const finding2 = await addFinding(reviewer2.id, 'Disputed with no orchestrator');
    await submitReview(reviewer2.id, 'Finding');
    let fixStep2: typeof waiting.orch.queue.stages[number]['sessions'][number] | undefined;
    await until(() => {
      fixStep2 = waiting.orch.sessions().find(session => session.kind === 'review_fix' && !!session.sessionId);
      return !!fixStep2 && agents.getSession(fixStep2.sessionId!).status === 'thinking';
    }, 'holding fixer did not start for developer test');
    await reviews().replyItem(agents.getSession(fixStep2!.sessionId!), finding2.item.id, { kind: 'disagree', text: 'Нужно решение разработчика' });
    releaseFixer(fixStep2!.sessionId!);
    await until(() => fixStep2!.status === 'waiting_for_developer', 'review_fix step did not wait for the developer');
    assert.match(fixStep2!.reason ?? '', /Нужно решение разработчика/);
    assert.equal(reviewerSessions(disabled.project.id, waiting.task.id).length, 1);
  });

  await t.test('pause and stop interrupt the cycle', async () => {
    const pausedFixture = fixture('pause');
    const paused = await startReviewQueue(pausedFixture.project.id, {
      label: 'Pause cycle', reviewAutoFix: autoFix({ iterations: 2 }),
    });
    const reviewer1 = await waitReviewer(pausedFixture.project.id, paused.task.id);
    paused.orch.requestPause(true);
    await addFinding(reviewer1.id, 'Finding before pause');
    await submitReview(reviewer1.id, 'Finding');
    await until(() => paused.orch.queue.status === 'paused', 'queue did not pause before review_fix');
    const queuedFix = paused.orch.sessions().find(session => session.kind === 'review_fix')!;
    assert.equal(queuedFix.status, 'queued');
    assert.equal(queuedFix.sessionId, undefined);
    assert.equal(fixerSessions(pausedFixture.project.id, paused.task.id).length, 0);
    const reloaded = execution.getQueue(paused.task.id, pausedFixture.project.id);
    const reloadedFix = reloaded.stages.flatMap(stage => stage.sessions).find(session => session.kind === 'review_fix')!;
    assert.equal(reloadedFix.reviewIteration, 1);
    assert.equal(reloadedFix.reviewItemIds?.length, 1);
    assert.equal(reloaded.stages[0].reviewAutoFix?.enabled, true);
    await paused.orch.stop();
    assert.equal(paused.orch.queue.status, 'stopped');
    assert.equal(queuedFix.status, 'stopped');

    const stoppedFixture = fixture('stop');
    const stopped = await startReviewQueue(stoppedFixture.project.id, {
      label: 'Stop cycle', reviewAutoFix: autoFix({ iterations: 2, agent_id: holdFixer.id }),
    });
    const reviewer2 = await waitReviewer(stoppedFixture.project.id, stopped.task.id);
    await addFinding(reviewer2.id, 'Finding before stop');
    await submitReview(reviewer2.id, 'Finding');
    let fixStep: typeof stopped.orch.queue.stages[number]['sessions'][number] | undefined;
    await until(() => {
      fixStep = stopped.orch.sessions().find(session => session.kind === 'review_fix' && !!session.sessionId);
      return !!fixStep && agents.getSession(fixStep.sessionId!).status === 'thinking';
    }, 'holding fixer did not start for stop test');
    await stopped.orch.stop();
    assert.equal(stopped.orch.queue.status, 'stopped');
    assert.equal(fixStep!.status, 'stopped');
    await until(() => agents.getSession(fixStep!.sessionId!).status !== 'thinking', 'stopped fixer chat kept thinking');
    assert.equal(reviewerSessions(stoppedFixture.project.id, stopped.task.id).length, 1);
  });

  await t.test('planned stages after an auto-fix review run after the cycle, not instead of it', async () => {
    const clean = fixture('multi-clean');
    const cleanRun = await startStagesQueue(clean.project.id, [
      { sessions: [{ kind: 'review', agentId: reviewer.id }], reviewAutoFix: autoFix({ iterations: 1 }) },
      { sessions: [{ kind: 'review', agentId: reviewer.id }] },
    ], 'Clean multi-stage');
    const cleanFirst = await waitReviewer(clean.project.id, cleanRun.task.id);
    await submitReview(cleanFirst.id, 'No findings');
    const cleanSecond = await waitReviewer(clean.project.id, cleanRun.task.id, cleanFirst.id);
    assert.equal(cleanRun.orch.queue.status, 'running');
    assert.equal(reviewerSessions(clean.project.id, cleanRun.task.id).length, 2);
    await submitReview(cleanSecond.id, 'No findings');
    await until(() => cleanRun.orch.queue.status === 'finished', 'clean multi-stage queue did not finish');

    const fixed = fixture('multi-fix');
    const fixedRun = await startStagesQueue(fixed.project.id, [
      { sessions: [{ kind: 'review', agentId: reviewer.id }], reviewAutoFix: autoFix({ iterations: 1, agent_id: holdFixer.id }) },
      { sessions: [{ kind: 'review', agentId: reviewer.id }] },
    ], 'Fixed multi-stage');
    const fixedFirst = await waitReviewer(fixed.project.id, fixedRun.task.id);
    await addFinding(fixedFirst.id, 'Fix before the planned stage');
    await submitReview(fixedFirst.id, 'Finding');
    let fixStep: typeof fixedRun.orch.queue.stages[number]['sessions'][number] | undefined;
    await until(() => {
      fixStep = fixedRun.orch.sessions().find(session => session.kind === 'review_fix' && !!session.sessionId);
      return !!fixStep && agents.getSession(fixStep.sessionId!).status === 'thinking';
    }, 'holding fixer did not start for multi-stage queue');
    assert.equal(reviewerSessions(fixed.project.id, fixedRun.task.id).length, 1, 'the planned stage waits for the auto-fix cycle');
    assert.equal(fixedRun.orch.queue.stages[1].sessions.some(session => session.kind === 'review_fix'), true, 'the fix stage is inserted right after the reviewed stage');
    releaseFixer(fixStep!.sessionId!);
    const fixedSecond = await waitReviewer(fixed.project.id, fixedRun.task.id, fixedFirst.id);
    assert.equal(fixedRun.orch.queue.status, 'running');
    await submitReview(fixedSecond.id, 'No findings');
    await until(() => fixedRun.orch.queue.status === 'finished', 'fixed multi-stage queue did not finish');
  });

  await t.test('restarting after stop on review_fix keeps the source stage from history for the next iteration', async () => {
    const { project } = fixture('restart-source');
    const { task, orch } = await startReviewQueue(project.id, {
      label: 'Restart source', reviewAutoFix: autoFix({ iterations: 2, agent_id: holdFixer.id }),
    });
    const first = await waitReviewer(project.id, task.id);
    const reviewId = reviewIdOf(first.id);
    await addFinding(first.id, 'Finding before restart');
    orch.requestPause(true);
    await submitReview(first.id, 'Finding');
    await until(() => orch.queue.status === 'paused' && !!orch.sessions().find(session => session.kind === 'review_fix'), 'queue did not pause before review_fix');
    assert.equal(orch.sessions().find(session => session.kind === 'review_fix')!.sessionId, undefined);
    await orch.stop();
    assert.equal(orch.queue.status, 'stopped');
    const restarted = new execution.Orchestrator(execution.getQueue(task.id, project.id));
    orchestrators.push(restarted);
    await restarted.start();
    const reloaded = execution.getQueue(task.id, project.id);
    assert.equal(reloaded.history?.[0]?.stages.some(stage => stage.sessions.some(session => session.kind === 'review')), true, 'the source stage moved to history');
    let redo: typeof restarted.queue.stages[number]['sessions'][number] | undefined;
    await until(() => {
      redo = restarted.sessions().find(session => session.kind === 'review_fix' && !!session.sessionId);
      return !!redo && agents.getSession(redo.sessionId!).status === 'thinking';
    }, 'fixer did not restart');
    releaseFixer(redo!.sessionId!);
    const second = await waitReviewer(project.id, task.id, first.id);
    assert.equal(reviewIdOf(second.id), reviewId);
    const secondStep = restarted.sessions().find(session => session.kind === 'review' && session.sessionId === second.id)!;
    assert.equal(secondStep.reviewIteration, 2);
    assert.equal(secondStep.reviewId, reviewId);
    await submitReview(second.id, 'No findings');
    await until(() => restarted.queue.status === 'finished', 'restarted queue did not finish');
  });

  await t.test('stopping during the fixer invariant check creates no chat and sends no round', async () => {
    const { project } = fixture('stop-in-check');
    const { task, orch } = await startReviewQueue(project.id, {
      label: 'Stop in check', reviewAutoFix: autoFix({ iterations: 2 }),
    });
    const first = await waitReviewer(project.id, task.id);
    const original = moduleDependencies.review;
    let calls = 0, enteredResolve!: () => void, releaseResolve!: () => void;
    const entered = new Promise<void>(resolve => { enteredResolve = resolve; });
    const gate = new Promise<void>(resolve => { releaseResolve = resolve; });
    moduleDependencies.review = {
      ...original,
      assertReviewInvariants: async input => {
        calls += 1;
        if (calls === 2) { enteredResolve(); await gate; }
        return original.assertReviewInvariants(input);
      },
    };
    try {
      await addFinding(first.id, 'Finding before stop in check');
      const submitting = submitReview(first.id, 'Finding');
      await entered;
      const fixStep = orch.sessions().find(session => session.kind === 'review_fix')!;
      assert.equal(fixStep.status, 'running');
      await orch.stop();
      assert.equal(fixStep.status, 'stopped');
      releaseResolve();
      await submitting;
      await new Promise(resolve => setTimeout(resolve, 60));
      assert.equal(fixStep.status, 'stopped');
      assert.equal(fixStep.sessionId, undefined);
      assert.equal(fixerSessions(project.id, task.id).length, 0);
      assert.equal(store.listRounds(reviewIdOf(first.id)).length, 1, 'no fixer round was sent');
    } finally {
      moduleDependencies.review = original;
    }
  });

  await t.test('review stage without enabled reviewAutoFix keeps the previous behavior', async () => {
    const { project } = fixture('disabled');
    const { task, orch } = await startReviewQueue(project.id, {
      label: 'Disabled auto-fix', reviewAutoFix: autoFix({ enabled: false, iterations: 2 }),
    });
    const first = await waitReviewer(project.id, task.id);
    await addFinding(first.id, 'Finding with auto-fix disabled');
    await submitReview(first.id, 'Finding');
    await until(() => orch.queue.status === 'finished', 'queue did not finish with disabled auto-fix');
    assert.equal(orch.sessions().some(session => session.kind === 'review_fix'), false);
    assert.equal(fixerSessions(project.id, task.id).length, 0);
    assert.equal(reviewerSessions(project.id, task.id).length, 1);
    assert.equal(store.listRounds(reviewIdOf(first.id)).length, 1);
  });

  await t.test('invalid reviewAutoFix in a queue stage is rejected with 400', () => {
    const { project } = fixture('validation');
    const task = tasks.createTask({ project_id: project.id, key: 'QAF-VALID', title: 'Validation' });
    assert.throws(() => execution.replaceStages(execution.getQueue(task.id, project.id), [{
      sessions: [{ kind: 'review', agentId: reviewer.id }],
      reviewAutoFix: { enabled: true, iterations: 0, target: 'new' },
    }] as never), (error: unknown) => error instanceof Error && (error as { status?: number }).status === 400);
  });
});
