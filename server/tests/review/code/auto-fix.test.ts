import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import express from 'express';
import { once } from 'node:events';

test('out-of-queue code review auto-fix cycles, reuse, failures, decisions, stop and errand trigger', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-auto-fix-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const mock = path.resolve('server/tests/support/mock-acp-agent.mjs');
  const { getDb } = await import('../../../infrastructure/db/schema');
  const projects = await import('../../../core-services').then(() => import('../../../core/projects'));
  const tasks = await import('../../../core-services').then(() => import('../../../core/tasks'));
  const agents = await import('../../../core-services').then(() => import('../../../core/agents'));
  const host = await import('../../../core-services').then(() => import('../../../core/agents/sessions/host'));
  const sessions = await import('../../../core-services').then(() => import('../../../core/agents/sessions/sessions'));
  const { createErrand } = await import('../../../core-services').then(() => import('../../../core/work/errands'));
  const { launchCodeReview, addCodeRemark, submitCodeReview } = await import('../../../core-services').then(() => import('../../../core/review/code/agent-review'));
  const taskReview = await import('../../../core-services').then(() => import('../../../core/review/code/task-review'));
  const { createReviewService, reviews } = await import('../../../core-services').then(() => import('../../../core/review/code/reviews'));
  const { getAutoFixState, validateCodeReviewAutoFix } = await import('../../../core-services').then(() => import('../../../core/review/code/auto-fix'));
  const { createReviewStore } = await import('../../../infrastructure/db/repositories/review/code');
  const { createCodeReviewsRouter } = await import('../../../core-services').then(() => import('../../../api/http/routes/code-reviews'));
  const { workRouter } = await import('../../../core-services').then(() => import('../../../api/http/routes/work'));
  const { sessionMcpConfig, mcpRouter } = await import('../../../core-services').then(() => import('../../../api/mcp/server'));
  const queues = await import('../../../core-services').then(() => import('../../../core/execution/queue'));
  const { stopWatchAnalysis } = await import('../../../core-services').then(() => import('../../../core/tasks/task-files'));
  const { stopWatchPlanFile } = await import('../../../core-services').then(() => import('../../../core/preparation/plan-file'));
  sessions.initSessions();
  queues.initQueues();
  host.configureSessionHost({ mcp: sessionMcpConfig });
  const store = createReviewStore();
  const app = express();
  app.use(express.json());
  app.use('/mcp', mcpRouter);
  app.use('/api/projects/:projectId/code-reviews', createCodeReviewsRouter());
  app.use('/api/projects/:projectId', workRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const base = 'http://127.0.0.1:' + (server.address() as { port: number }).port;
  const previousUrl = process.env.PLANGENT_URL;
  process.env.PLANGENT_URL = base;
  t.after(async () => {
    await host.shutdownSessions();
    for (const project of projects.listProjects()) for (const task of tasks.listTasks(project.id)) {
      stopWatchPlanFile(task.id);
      stopWatchAnalysis(task.id);
    }
    server.closeAllConnections();
    await new Promise<void>(resolve => server.close(() => resolve()));
    if (previousUrl === undefined) delete process.env.PLANGENT_URL; else process.env.PLANGENT_URL = previousUrl;
    try { getDb().close(); } catch { /* already closed */ }
    fs.rmSync(root, { recursive: true, force: true });
  });

  const reviewer = await agents.createAgent({ name: 'Auto-fix reviewer', command: process.execPath, acp_command: process.execPath,
    acp_args: [mock, '--hold-task-review'] });
  const fixer = await agents.createAgent({ name: 'Auto-fix fixer', command: process.execPath, acp_command: process.execPath, acp_args: [mock] });
  const holdFixer = await agents.createAgent({ name: 'Auto-fix holding fixer', command: process.execPath, acp_command: process.execPath,
    acp_args: [mock, '--hold-fixer'] });
  const completion = await agents.createAgent({ name: 'Auto-fix completion', command: process.execPath, acp_command: process.execPath, acp_args: [mock] });

  let repoIndex = 0;
  function fixture(label: string) {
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
    const project = projects.createProject({ name: 'Auto-fix ' + label, repo_path: repo });
    return { repo, git, project };
  }
  async function until(check: () => boolean, message = 'timed out', timeout = 15000) {
    const deadline = Date.now() + timeout;
    while (!check()) {
      if (Date.now() > deadline) throw new Error(message);
      await new Promise(resolve => setTimeout(resolve, 20));
    }
  }
  function reviewerSessions(projectId: string, taskId?: string) {
    return sessions.listSessions(projectId).filter(s => s.role === 'task-reviewer' && (!taskId || s.task_id === taskId));
  }
  function fixerSessions(projectId: string) {
    return sessions.listSessions(projectId).filter(s => s.role === 'code-fixer');
  }
  function reviewIdOf(sessionId: string) {
    const session = sessions.getSession(sessionId);
    const roundId = session.metadata.task_review_round;
    if (typeof roundId === 'string') {
      const round = store.getRound(roundId);
      if (round) return round.review_id;
    }
    const fromMeta = session.metadata.code_review_id;
    if (typeof fromMeta === 'string') return fromMeta;
    throw new Error('Review id not found for session ' + sessionId);
  }
  const autoFix = (overrides: Record<string, unknown> = {}) =>
    ({ enabled: true, iterations: 2, target: 'new' as const, agent_id: fixer.id, ...overrides });
  const http = (url: string, method = 'GET', body?: unknown) => fetch(base + url, {
    method, headers: { 'Content-Type': 'application/json' }, ...(body === undefined ? {} : { body: JSON.stringify(body) }),
  });
  async function stopReview(projectId: string, reviewId: string) {
    return http('/api/projects/' + projectId + '/code-reviews/' + reviewId + '/stop', 'POST');
  }

  await t.test('validates auto-fix boundaries', async () => {
    assert.throws(() => validateCodeReviewAutoFix({ enabled: true, iterations: 0, target: 'work' }), /iterations/);
    assert.throws(() => validateCodeReviewAutoFix({ enabled: true, iterations: 11, target: 'work' }), /iterations/);
    assert.throws(() => validateCodeReviewAutoFix({ enabled: true, iterations: 1.5, target: 'work' }), /iterations/);
    assert.throws(() => validateCodeReviewAutoFix({ enabled: true, iterations: 1, target: 'author' }), /target/);
    assert.throws(() => validateCodeReviewAutoFix({ enabled: true, iterations: 1, target: 'work', session_mode: 'other' }), /session_mode/);
    assert.throws(() => validateCodeReviewAutoFix({ enabled: true, iterations: 1, target: 'work', per_iteration: [{ target: 'work' }, { target: 'new' }] }), /per_iteration/);
    assert.throws(() => validateCodeReviewAutoFix({ enabled: true, iterations: 1, target: 'work', agent_id: 'missing-agent' }), /не найден/);
    const normalized = validateCodeReviewAutoFix({ enabled: true, iterations: 2, target: 'new', agent_id: ' ' + fixer.id + ' ' });
    assert.equal(normalized?.agent_id, fixer.id);
    assert.equal(normalized?.iterations, 2);
  });

  await t.test('two iterations stop early when the second reviewer finds nothing', async () => {
    const { project } = fixture('early');
    const first = await launchCodeReview(project.id, { mode: 'worktree', agent_id: reviewer.id, auto_fix: autoFix({ iterations: 2 }) });
    await until(() => sessions.getSession(first.id).status === 'thinking');
    const reviewId = reviewIdOf(first.id);
    await addCodeRemark(sessions.getSession(first.id), { scope: 'general', kind: 'fix', text: 'First finding' });
    await submitCodeReview(sessions.getSession(first.id), 'One finding');
    await host.closeSession(first.id).catch(() => undefined);
    await until(() => reviewerSessions(project.id).some(s => s.id !== first.id && s.status === 'thinking'));
    const second = reviewerSessions(project.id).find(s => s.id !== first.id)!;
    assert.notEqual(second.id, first.id);
    assert.equal(fixerSessions(project.id).length, 1);
    assert.equal(store.listRounds(reviewId).length, 3);
    await submitCodeReview(sessions.getSession(second.id), 'No findings');
    await host.closeSession(second.id).catch(() => undefined);
    await until(() => getAutoFixState(reviewId)?.phase === 'done');
    const state = getAutoFixState(reviewId)!;
    assert.equal(state.phase, 'done'); assert.equal(state.iteration, 2); assert.equal(state.max_iterations, 2);
    assert.equal(reviewerSessions(project.id).length, 2);
    assert.equal(store.listRounds(reviewId).length, 3, 'no fixer round after a clean second review');
    const current = await reviews().current(project.id);
    assert.equal(current.review?.id, reviewId);
    assert.deepEqual(current.auto_fix, state);
  });

  await t.test('one iteration reviews once and fixes once without a control review', async () => {
    const { project } = fixture('single');
    const first = await launchCodeReview(project.id, { mode: 'worktree', agent_id: reviewer.id, auto_fix: autoFix({ iterations: 1 }) });
    await until(() => sessions.getSession(first.id).status === 'thinking');
    const reviewId = reviewIdOf(first.id);
    await addCodeRemark(sessions.getSession(first.id), { scope: 'general', kind: 'fix', text: 'Only finding' });
    await submitCodeReview(sessions.getSession(first.id), 'Finding');
    await host.closeSession(first.id).catch(() => undefined);
    await until(() => getAutoFixState(reviewId)?.phase === 'done');
    assert.equal(getAutoFixState(reviewId)?.iteration, 1);
    assert.equal(reviewerSessions(project.id).length, 1, 'no control review after the last fix');
    assert.equal(store.listRounds(reviewId).length, 2);
    assert.equal(fixerSessions(project.id).length, 1);
  });

  await t.test('a failed reviewer in the batch stops the cycle without starting a fixer', async () => {
    const { project } = fixture('failure');
    const first = await launchCodeReview(project.id, { mode: 'worktree', agent_id: reviewer.id,
      additional_reviewers: [{ agent_id: reviewer.id, skill_id: '' }], auto_fix: autoFix({ iterations: 2 }) });
    await until(() => sessions.getSession(first.id).status === 'thinking');
    const reviewId = reviewIdOf(first.id);
    await submitCodeReview(sessions.getSession(first.id), 'First chunk done');
    await host.closeSession(first.id).catch(() => undefined);
    await until(() => reviewerSessions(project.id).some(s => s.id !== first.id && s.status === 'thinking'));
    const second = reviewerSessions(project.id).find(s => s.id !== first.id)!;
    host.sessionSignals.emit('error-state', second.id, 'Reviewer adapter failed');
    await until(() => getAutoFixState(reviewId)?.phase === 'error');
    assert.equal(getAutoFixState(reviewId)?.phase, 'error');
    assert.equal(fixerSessions(project.id).length, 0);
    assert.equal(store.listRounds(reviewId).length, 2, 'reviewer rounds only, no fixer round');
  });

  await t.test('a cancelled sendRound records no round and rolls back before delivery', async () => {
    const { project } = fixture('cancel-send');
    const current = reviews();
    const draft = await current.addDraft(project.id, { scope: 'general', kind: 'fix', text: 'Cancel this round' });
    const { review, item } = draft;
    const fixerChat = sessions.createSession({ project_id: project.id, agent_id: fixer.id, role: 'code-fixer', policy: 'allow-all' });
    sessions.updateSession(fixerChat.id, { status: 'ready' });
    let deliveries = 0;
    const service = createReviewService(undefined, { sendPrompt: async () => { deliveries += 1; } });
    let checks = 0;
    const abortAt = (limit: number) => () => ++checks >= limit;
    await assert.rejects(service.sendRound(project.id, review.id, fixerChat.id, '', [item.id], { cancelled: () => true }), /остановлена/);
    assert.equal(store.listRounds(review.id).length, 0);
    assert.equal(store.getItem(item.id)?.status, 'draft');
    assert.equal(deliveries, 0);
    checks = 0;
    await assert.rejects(service.sendRound(project.id, review.id, fixerChat.id, '', [item.id], { cancelled: abortAt(3) }), /остановлена/);
    assert.equal(store.listRounds(review.id).length, 0, 'cancellation before snapshot recording leaves no round');
    assert.equal(store.getItem(item.id)?.status, 'draft');
    assert.equal(deliveries, 0);
    checks = 0;
    await assert.rejects(service.sendRound(project.id, review.id, fixerChat.id, '', [item.id], { cancelled: abortAt(5) }), /остановлена/);
    assert.equal(store.listRounds(review.id).length, 0, 'cancellation before delivery rolls the round back');
    assert.equal(store.getItem(item.id)?.status, 'draft');
    assert.equal(store.getItem(item.id)?.round_id, null);
    assert.equal(deliveries, 0);
  });

  for (const mode of ['reuse', 'fresh'] as const) {
    await t.test('target new with session_mode ' + mode + (mode === 'reuse' ? ' reuses' : ' recreates') + ' the fixer chat', async () => {
      const { project } = fixture('mode-' + mode);
      const first = await launchCodeReview(project.id, { mode: 'worktree', agent_id: reviewer.id,
        auto_fix: autoFix({ iterations: 2, session_mode: mode }) });
      await until(() => sessions.getSession(first.id).status === 'thinking');
      const reviewId = reviewIdOf(first.id);
      await addCodeRemark(sessions.getSession(first.id), { scope: 'general', kind: 'fix', text: 'Round one' });
      await submitCodeReview(sessions.getSession(first.id), 'Round one');
      await host.closeSession(first.id).catch(() => undefined);
      await until(() => reviewerSessions(project.id).some(s => s.id !== first.id && s.status === 'thinking'));
      const firstFixerRound = store.listRounds(reviewId).find(round => round.session_id && round.session_id !== first.id)!;
      const firstFixerId = firstFixerRound.session_id!;
      assert.equal(fixerSessions(project.id).length, 1);
      const second = reviewerSessions(project.id).find(s => s.id !== first.id)!;
      await addCodeRemark(sessions.getSession(second.id), { scope: 'general', kind: 'fix', text: 'Round two' });
      await submitCodeReview(sessions.getSession(second.id), 'Round two');
      await host.closeSession(second.id).catch(() => undefined);
      await until(() => getAutoFixState(reviewId)?.phase === 'done');
      const rounds = store.listRounds(reviewId);
      assert.equal(rounds.length, 4);
      const secondFixerRound = rounds.find(round => round.session_id && round.session_id !== first.id && round.session_id !== second.id && round.n > firstFixerRound.n)!;
      assert.ok(secondFixerRound);
      if (mode === 'reuse') {
        assert.equal(secondFixerRound.session_id, firstFixerId);
        assert.equal(fixerSessions(project.id).length, 1);
      } else {
        assert.notEqual(secondFixerRound.session_id, firstFixerId);
        assert.equal(fixerSessions(project.id).length, 2);
      }
    });
  }

  await t.test('changing per-iteration agent config starts a new fixer chat in reuse mode', async () => {
    const { project } = fixture('config-reuse');
    const first = await launchCodeReview(project.id, { mode: 'worktree', agent_id: reviewer.id,
      auto_fix: autoFix({ iterations: 2, session_mode: 'reuse', per_iteration: [
        { target: 'new', agent_id: fixer.id, config: { approval_mode: 'one' } },
        { target: 'new', agent_id: fixer.id, config: { approval_mode: 'two' } },
      ] }) });
    await until(() => sessions.getSession(first.id).status === 'thinking');
    const reviewId = reviewIdOf(first.id);
    await addCodeRemark(sessions.getSession(first.id), { scope: 'general', kind: 'fix', text: 'Round one' });
    await submitCodeReview(sessions.getSession(first.id), 'Round one');
    await host.closeSession(first.id).catch(() => undefined);
    await until(() => reviewerSessions(project.id).some(s => s.id !== first.id && s.status === 'thinking'));
    const second = reviewerSessions(project.id).find(s => s.id !== first.id)!;
    await addCodeRemark(sessions.getSession(second.id), { scope: 'general', kind: 'fix', text: 'Round two' });
    await submitCodeReview(sessions.getSession(second.id), 'Round two');
    await host.closeSession(second.id).catch(() => undefined);
    await until(() => getAutoFixState(reviewId)?.phase === 'done');
    const fixers = fixerSessions(project.id);
    assert.equal(fixers.length, 2);
    const modes = fixers.map(session => {
      const config = session.metadata.preferredConfig as Record<string, string> | undefined;
      return config?.approval_mode ?? '';
    }).sort();
    assert.deepEqual(modes, ['one', 'two']);
  });

  await t.test('a needs_decision card stops the cycle with a summary', async () => {
    const { project } = fixture('decision');
    const first = await launchCodeReview(project.id, { mode: 'worktree', agent_id: reviewer.id,
      auto_fix: autoFix({ iterations: 2, agent_id: holdFixer.id }) });
    await until(() => sessions.getSession(first.id).status === 'thinking');
    const reviewId = reviewIdOf(first.id);
    const finding = await addCodeRemark(sessions.getSession(first.id), { scope: 'general', kind: 'fix', text: 'Disputed change' });
    await submitCodeReview(sessions.getSession(first.id), 'Finding');
    await host.closeSession(first.id).catch(() => undefined);
    await until(() => store.getItem(finding.item.id)?.status === 'sent' && store.listRounds(reviewId).length >= 2);
    const fixerRound = store.listRounds(reviewId).find(round => round.session_id && round.session_id !== first.id)!;
    const fixerId = fixerRound.session_id!;
    await until(() => sessions.getSession(fixerId).status === 'thinking');
    const reply = await reviews().replyItem(sessions.getSession(fixerId), finding.item.id, { kind: 'disagree', text: 'Не согласен с замечанием' });
    assert.equal(reply.status, 'needs_decision');
    host.sessionSignals.emit('turn_end', fixerId);
    await until(() => getAutoFixState(reviewId)?.phase === 'needs_decision');
    const state = getAutoFixState(reviewId)!;
    assert.equal(state.phase, 'needs_decision');
    assert.match(state.reason ?? '', /Не согласен/);
    assert.equal(state.iteration, 1);
    assert.equal(reviewerSessions(project.id).length, 1);
    assert.equal(store.listRounds(reviewId).length, 2);
    await host.closeSession(fixerId).catch(() => undefined);
  });

  await t.test('developer drafts stay out of the automatic fix round', async () => {
    const { project } = fixture('drafts');
    const service = reviews();
    const developer = await service.addDraft(project.id, { scope: 'general', kind: 'fix', text: 'Developer draft' });
    const first = await launchCodeReview(project.id, { mode: 'worktree', agent_id: reviewer.id, auto_fix: autoFix({ iterations: 1 }) });
    await until(() => sessions.getSession(first.id).status === 'thinking');
    const reviewId = developer.review.id;
    const fix = await addCodeRemark(sessions.getSession(first.id), { scope: 'general', kind: 'fix', text: 'Agent fix' });
    const question = await addCodeRemark(sessions.getSession(first.id), { scope: 'general', kind: 'question', text: 'Agent question' });
    await submitCodeReview(sessions.getSession(first.id), 'Two findings');
    await host.closeSession(first.id).catch(() => undefined);
    await until(() => getAutoFixState(reviewId)?.phase === 'done');
    const rounds = store.listRounds(reviewId);
    assert.equal(rounds.length, 2);
    const fixerRound = rounds.find(round => round.session_id && round.session_id !== first.id)!;
    const sentIds = store.listItems(reviewId, fixerRound.id).map(item => item.id).sort();
    assert.deepEqual(sentIds, [fix.item.id, question.item.id].sort());
    assert.ok(!sentIds.includes(developer.item.id));
    assert.equal(store.getItem(developer.item.id)?.status, 'draft');
    assert.equal(store.getItem(developer.item.id)?.round_id, null);
  });

  await t.test('POST stop interrupts an active fixing turn and marks the cycle stopped', async () => {
    const { project } = fixture('stop');
    const first = await launchCodeReview(project.id, { mode: 'worktree', agent_id: reviewer.id,
      auto_fix: autoFix({ iterations: 2, agent_id: holdFixer.id }) });
    await until(() => sessions.getSession(first.id).status === 'thinking');
    const reviewId = reviewIdOf(first.id);
    await addCodeRemark(sessions.getSession(first.id), { scope: 'general', kind: 'fix', text: 'Stop this' });
    await submitCodeReview(sessions.getSession(first.id), 'Finding');
    await host.closeSession(first.id).catch(() => undefined);
    await until(() => store.listRounds(reviewId).length >= 2 && fixerSessions(project.id).some(s => s.status === 'thinking'));
    const response = await stopReview(project.id, reviewId);
    assert.equal(response.status, 200);
    await until(() => getAutoFixState(reviewId)?.phase === 'stopped');
    assert.equal(getAutoFixState(reviewId)?.phase, 'stopped');
    assert.match(getAutoFixState(reviewId)?.reason ?? '', /Остановлено/);
  });

  await t.test('a second HTTP launch while a cycle is active returns 409 for code and task reviews', async () => {
    const { project } = fixture('conflict');
    const start = await http('/api/projects/' + project.id + '/code-reviews/agent/start', 'POST',
      { mode: 'worktree', agent_id: reviewer.id, auto_fix: autoFix({ iterations: 2 }) });
    assert.equal(start.status, 201);
    const started = await start.json() as { id: string };
    await until(() => sessions.getSession(started.id).status === 'thinking');
    const duplicate = await http('/api/projects/' + project.id + '/code-reviews/agent/start', 'POST',
      { mode: 'worktree', agent_id: reviewer.id, auto_fix: autoFix({ iterations: 2 }) });
    assert.equal(duplicate.status, 409);
    const codeReviewId = reviewIdOf(started.id);
    assert.equal((await stopReview(project.id, codeReviewId)).status, 200);
    await until(() => getAutoFixState(codeReviewId)?.phase === 'stopped');

    const task = tasks.createTask({ project_id: project.id, key: 'AUTO-1', description: 'Review conflict' });
    const taskStart = await http('/api/projects/' + project.id + '/tasks/' + task.id + '/review', 'POST',
      { agent_id: reviewer.id, auto_fix: autoFix({ iterations: 2 }) });
    assert.equal(taskStart.status, 201);
    const taskReviewer = await taskStart.json() as { id: string };
    await until(() => sessions.getSession(taskReviewer.id).status === 'thinking');
    const taskDuplicate = await http('/api/projects/' + project.id + '/tasks/' + task.id + '/review', 'POST',
      { agent_id: reviewer.id, auto_fix: autoFix({ iterations: 2 }) });
    assert.equal(taskDuplicate.status, 409);
    const taskReviewId = reviewIdOf(taskReviewer.id);
    assert.equal((await stopReview(project.id, taskReviewId)).status, 200);
    await until(() => getAutoFixState(taskReviewId)?.phase === 'stopped');
  });

  await t.test('a completed errand with review_auto_fix starts its automatic cycle', async () => {
    const { project } = fixture('errand');
    const errand = await createErrand(project.id, {
      text: 'Use the complete_step tool now', agent_id: completion.id, auto_review: true,
      review_agent: { agent_id: reviewer.id }, review_auto_fix: autoFix({ iterations: 1 }), place: 'main',
    });
    await until(() => reviewerSessions(project.id, errand.task.id).length === 1
      && sessions.getSession(reviewerSessions(project.id, errand.task.id)[0].id).status === 'thinking');
    const reviewerSession = reviewerSessions(project.id, errand.task.id)[0];
    const reviewId = reviewIdOf(reviewerSession.id);
    await taskReview.addTaskRemark(sessions.getSession(reviewerSession.id), { scope: 'general', kind: 'fix', text: 'Fix errand' });
    await taskReview.submitTaskReview(sessions.getSession(reviewerSession.id), 'Errand finding');
    await host.closeSession(reviewerSession.id).catch(() => undefined);
    await until(() => getAutoFixState(reviewId)?.phase === 'done');
    const errandFixer = fixerSessions(project.id).find(s => s.task_id === errand.task.id);
    assert.ok(errandFixer, 'code-fixer session was created for the errand');
    assert.equal(getAutoFixState(reviewId)?.iteration, 1);
    assert.equal(store.listRounds(reviewId).length, 2);
  });
});
