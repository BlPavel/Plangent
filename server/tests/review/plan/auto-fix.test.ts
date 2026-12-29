import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import express from 'express';
import { once } from 'node:events';

test('preparation auto-review triggers once and auto-fix delivers accepted cards', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-plan-auto-fix-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const mock = path.resolve('server/tests/support/mock-acp-agent.mjs');
  const { getDb } = await import('../../../infrastructure/db/schema');
  const projects = await import('../../../core-services').then(() => import('../../../core/projects'));
  const tasks = await import('../../../core-services').then(() => import('../../../core/tasks'));
  const agents = await import('../../../core-services').then(() => import('../../../core/agents'));
  const sessions = await import('../../../core-services').then(() => import('../../../core/agents/sessions/sessions'));
  const host = await import('../../../core-services').then(() => import('../../../core/agents/sessions/host'));
  const { launchTaskAgent } = await import('../../../core-services').then(() => import('../../../core/preparation/launch'));
  const { createPlan } = await import('../../../core-services').then(() => import('../../../core/preparation/plans'));
  const { getLatestPlan } = await import('../../../core-services').then(() => import('../../../core/preparation/plans'));
  const { stopWatchPlanFile } = await import('../../../core-services').then(() => import('../../../core/preparation/plan-file'));
  const { planReviews } = await import('../../../core-services').then(() => import('../../../core/review/plan/index'));
  const { launch, reviewerOutput, stopReviewer } = await import('../../../core-services').then(() => import('../../../core/review/plan/reviewer'));
  const { validatePlanReviewAutoFix, hasActivePlanReviewAutoFix } = await import('../../../core-services').then(() => import('../../../core/review/plan/auto-fix'));
  const { mcpRouter, sessionMcpConfig } = await import('../../../core-services').then(() => import('../../../api/mcp/server'));
  const { agentSessionsRouter } = await import('../../../api/http/routes/agent-sessions');
  const queues = await import('../../../core-services').then(() => import('../../../core/execution/queue'));
  sessions.initSessions();
  queues.initQueues();
  host.configureSessionHost({ mcp: sessionMcpConfig });
  const app = express();
  app.use(express.json());
  app.use('/mcp', mcpRouter);
  app.use('/api/agent-sessions', agentSessionsRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const base = 'http://127.0.0.1:' + (server.address() as { port: number }).port;
  const previousUrl = process.env.PLANGENT_URL;
  process.env.PLANGENT_URL = base;

  t.after(async () => {
    await host.shutdownSessions().catch(() => {});
    for (const project of projects.listProjects()) {
      for (const task of tasks.listTasks(project.id)) stopWatchPlanFile(task.id);
    }
    server.closeAllConnections();
    await new Promise<void>(resolve => server.close(() => resolve()));
    if (previousUrl === undefined) delete process.env.PLANGENT_URL; else process.env.PLANGENT_URL = previousUrl;
    try { getDb().close(); } catch { /* already closed */ }
    fs.rmSync(root, { recursive: true, force: true });
  });

  const authorAgent = await agents.createAgent({
    name: 'Preparation author', command: process.execPath, acp_command: process.execPath,
    acp_args: [mock, '--mock-preparation-author'],
  });
  const authorHoldAgent = await agents.createAgent({
    name: 'Preparing author holding fixer turns', command: process.execPath, acp_command: process.execPath,
    acp_args: [mock, '--mock-preparation-author', '--hold-plan-fixer'],
  });
  const reviewerAgent = await agents.createAgent({
    name: 'Preparation reviewer', command: process.execPath, acp_command: process.execPath,
    acp_args: [mock, '--mock-plan-review'],
  });
  const emptyReviewerAgent = await agents.createAgent({
    name: 'Empty preparation reviewer', command: process.execPath, acp_command: process.execPath,
    acp_args: [mock, '--mock-plan-review', '--mock-plan-review-empty'],
  });
  const fallbackAgent = await agents.createAgent({
    name: 'Fallback fixer', command: process.execPath, acp_command: process.execPath, acp_args: [mock],
  });

  let index = 0;
  function fixture(label: string, owner = authorAgent.id) {
    const repo = path.join(root, 'repo-' + (++index) + '-' + label);
    fs.mkdirSync(repo, { recursive: true });
    const project = projects.createProject({ name: 'Auto review ' + label, repo_path: repo, default_agent_id: owner });
    const task = tasks.createTask({ project_id: project.id, key: 'AUTO-' + index });
    return { project, task };
  }
  async function until<T>(check: () => T | undefined | false | null, message = 'timed out', timeout = 15000): Promise<T> {
    const deadline = Date.now() + timeout;
    for (;;) {
      try { const value = await check(); if (value) return value; } catch { /* retry */ }
      if (Date.now() > deadline) throw new Error(message);
      await new Promise(resolve => setTimeout(resolve, 20));
    }
  }
  const activeStatus = (status: string) => ['starting', 'thinking', 'waiting'].includes(status);
  async function waitIdle(id: string) {
    await until(() => !activeStatus(sessions.getSession(id).status), 'session did not become idle: ' + id);
  }
  async function sendPrompt(id: string, text: string) {
    const response = await fetch(base + '/api/agent-sessions/' + id + '/prompt', {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ text }),
    });
    assert.equal(response.status, 200);
  }
  const byTask = (projectId: string, taskId: string, role: string) =>
    sessions.listSessions(projectId).filter(session => session.task_id === taskId && session.role === role);

  await t.test('validates preparation auto-review and auto-fix boundaries', async () => {
    const { project, task } = fixture('validate');
    await assert.rejects(launchTaskAgent(project.id, task.id, {
      purpose: 'execute', agent_id: authorAgent.id, auto_review: { enabled: true },
    }), /auto_review/);
    await assert.rejects(launchTaskAgent(project.id, task.id, {
      purpose: 'plan', agent_id: authorAgent.id, auto_review: { enabled: true, auto_fix: { enabled: true, target: 'bad' as never } },
    }), /target/);
    await assert.rejects(launchTaskAgent(project.id, task.id, {
      purpose: 'plan', agent_id: authorAgent.id, auto_review: { enabled: 'yes' as never },
    }), /enabled/);
    assert.throws(() => validatePlanReviewAutoFix({ enabled: true, target: 'author', agent_id: 'missing-agent' }), /не найден/);
    assert.throws(() => validatePlanReviewAutoFix({ enabled: true, target: 'author', session_id: '' }), /session_id/);
    assert.equal(validatePlanReviewAutoFix({ enabled: true, target: 'new', agent_id: ' ' + fallbackAgent.id + ' ' })?.agent_id, fallbackAgent.id);
  });

  await t.test('clarifying turns keep the trigger; submit_plan reviews once and fixes in the author chat', async () => {
    const { project, task } = fixture('plan-flow');
    await projects.updateProject(project.id, {
      git_settings: { review_agent_id: reviewerAgent.id, review_agent_model: 'review-model' },
    });
    const launched = await launchTaskAgent(project.id, task.id, {
      purpose: 'plan', agent_id: authorAgent.id,
      auto_review: { enabled: true, auto_fix: { enabled: true, target: 'author' } },
    });
    const authorId = launched.session_id;
    await waitIdle(authorId);
    assert.equal(planReviews().list(project.id, task.id, 'plan').length, 0);
    assert.equal(sessions.getSession(authorId).metadata.auto_review_triggered, undefined);
    assert.equal((sessions.getSession(authorId).metadata.auto_review as { enabled?: boolean }).enabled, true);

    await sendPrompt(authorId, 'clarify-only');
    await waitIdle(authorId);
    assert.equal(planReviews().list(project.id, task.id, 'plan').length, 0);
    assert.equal(sessions.getSession(authorId).metadata.auto_review_triggered, undefined);

    await sendPrompt(authorId, 'mock-save-plan');
    const review = await until(() => planReviews().list(project.id, task.id, 'plan')[0], 'review was not launched');
    const detail = await until(() => {
      const current = planReviews().detail(project.id, task.id, review.id);
      return current.review.status === 'completed' && current.remarks.length === 1
        && current.remarks[0].status === 'sent'
        && !hasActivePlanReviewAutoFix(task.id, 'plan')
        && sessions.getSession(authorId).metadata.plan_review_auto_fix_recipient_session_id === undefined
        ? current : undefined;
    }, 'auto-fix did not deliver');
    assert.equal(detail.remarks[0].kind, 'risk');
    assert.equal(detail.remarks[0].planner_session_id, authorId);
    assert.equal(byTask(project.id, task.id, 'planner').length, 1);
    const reviewers = byTask(project.id, task.id, 'plan-reviewer');
    assert.equal(reviewers.length, 1);
    assert.equal(reviewers[0].agent_id, reviewerAgent.id);
    assert.equal(reviewers[0].model, 'review-model');
    assert.ok(reviewers[0].metadata.plan_review_auto_fix);
    assert.equal(sessions.getSession(authorId).metadata.auto_review_triggered, true);
    assert.equal(sessions.getSession(authorId).metadata.document_saved_in_turn, false);

    await sendPrompt(authorId, 'clarify-after-review');
    await waitIdle(authorId);
    assert.equal(planReviews().list(project.id, task.id, 'plan').length, 1);
  });

  await t.test('a save in a cancelled or failed turn resets the in-turn flag and launches nothing', async () => {
    const cancelled = fixture('cancelled');
    await projects.updateProject(cancelled.project.id, { git_settings: { review_agent_id: reviewerAgent.id } });
    const held = await launchTaskAgent(cancelled.project.id, cancelled.task.id, {
      purpose: 'plan', agent_id: authorAgent.id,
      auto_review: { enabled: true, auto_fix: { enabled: true, target: 'author' } },
    });
    await waitIdle(held.session_id);
    await sendPrompt(held.session_id, 'mock-save-plan-and-hold');
    await until(() => getLatestPlan(cancelled.task.id)?.content.includes('First task')
      && sessions.getSession(held.session_id).status === 'thinking', 'author did not hold after saving');
    const response = await fetch(base + '/api/agent-sessions/' + held.session_id + '/cancel', {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}',
    });
    assert.equal(response.status, 200);
    await waitIdle(held.session_id);
    await until(() => sessions.getSession(held.session_id).metadata.document_saved_in_turn === false, 'cancelled turn kept the saved flag');
    assert.equal(sessions.getSession(held.session_id).metadata.document_saved_in_turn, false);
    assert.notEqual(sessions.getSession(held.session_id).metadata.auto_review_triggered, true);
    assert.equal(planReviews().list(cancelled.project.id, cancelled.task.id, 'plan').length, 0);
    await sendPrompt(held.session_id, 'clarify-after-cancel');
    await waitIdle(held.session_id);
    assert.equal(planReviews().list(cancelled.project.id, cancelled.task.id, 'plan').length, 0);

    const failed = fixture('failed');
    await projects.updateProject(failed.project.id, { git_settings: { review_agent_id: reviewerAgent.id } });
    const broken = await launchTaskAgent(failed.project.id, failed.task.id, {
      purpose: 'plan', agent_id: authorAgent.id,
      auto_review: { enabled: true, auto_fix: { enabled: true, target: 'author' } },
    });
    await waitIdle(broken.session_id);
    await sendPrompt(broken.session_id, 'mock-save-plan-and-fail');
    await until(() => sessions.getSession(broken.session_id).status === 'error', 'author did not fail');
    await until(() => sessions.getSession(broken.session_id).metadata.document_saved_in_turn === false, 'failed turn kept the saved flag');
    assert.notEqual(sessions.getSession(broken.session_id).metadata.auto_review_triggered, true);
    assert.equal(planReviews().list(failed.project.id, failed.task.id, 'plan').length, 0);
  });

  for (const target of ['architecture', 'qa'] as const) {
    await t.test('a ' + target + ' suggestion card is auto-accepted and delivered to the author chat', async () => {
      const { project, task } = fixture('material-' + target);
      await projects.updateProject(project.id, { git_settings: { review_agent_id: reviewerAgent.id } });
      const launched = await launchTaskAgent(project.id, task.id, {
        purpose: target, agent_id: authorAgent.id,
        auto_review: { enabled: true, auto_fix: { enabled: true, target: 'author' } },
      });
      const authorId = launched.session_id;
      await waitIdle(authorId);
      await sendPrompt(authorId, 'mock-save-material');
      const review = await until(() => planReviews().list(project.id, task.id, target)[0], target + ' review was not launched');
      const detail = await until(() => {
        const current = planReviews().detail(project.id, task.id, review.id);
        return current.review.status === 'completed' && current.remarks.length === 1
          && current.remarks[0].status === 'sent'
          && !hasActivePlanReviewAutoFix(task.id, target)
          && sessions.getSession(authorId).metadata.plan_review_auto_fix_recipient_session_id === undefined
          ? current : undefined;
      }, target + ' auto-fix did not deliver');
      assert.equal(detail.remarks[0].kind, 'suggestion');
      assert.equal(detail.remarks[0].planner_session_id, authorId);
      assert.equal(byTask(project.id, task.id, 'material-author').length, 1);
    });
  }

  await t.test('an unavailable author chat falls back to a new chat through fixer settings', async () => {
    const { project, task } = fixture('fallback');
    await projects.updateProject(project.id, {
      git_settings: { review_agent_id: reviewerAgent.id, fixer_agent_id: fallbackAgent.id },
    });
    const gate = path.join(root, 'fallback-review.gate');
    const gatedReviewer = await agents.createAgent({
      name: 'Gated preparation reviewer', command: process.execPath, acp_command: process.execPath,
      acp_args: [mock, '--mock-plan-review', '--mock-plan-review-gate=' + gate],
    });
    await projects.updateProject(project.id, { git_settings: { review_agent_id: gatedReviewer.id, fixer_agent_id: fallbackAgent.id } });
    const launched = await launchTaskAgent(project.id, task.id, {
      purpose: 'plan', agent_id: authorAgent.id,
      auto_review: { enabled: true, auto_fix: { enabled: true, target: 'author' } },
    });
    const authorId = launched.session_id;
    await waitIdle(authorId);
    await sendPrompt(authorId, 'mock-save-plan');
    const review = await until(() => planReviews().list(project.id, task.id, 'plan')[0], 'review not launched');
    await until(() => planReviews().detail(project.id, task.id, review.id).remarks.length === 1, 'card not created before gate');
    sessions.updateSession(authorId, { status: 'thinking' });
    fs.writeFileSync(gate, 'open');
    const detail = await until(() => {
      const current = planReviews().detail(project.id, task.id, review.id);
      return current.remarks[0]?.status === 'sent' && current.remarks[0]?.planner_session_id
        ? current : undefined;
    }, 'fallback delivery did not happen');
    const recipientId = detail.remarks[0].planner_session_id!;
    assert.notEqual(recipientId, authorId);
    const recipient = sessions.getSession(recipientId);
    assert.equal(recipient.role, 'planner');
    assert.equal(recipient.agent_id, fallbackAgent.id);
    assert.equal(detail.remarks[0].status, 'sent');
  });

  await t.test('stopReviewer before deliver prevents sending cards', async () => {
    const { project, task } = fixture('stop-before');
    await projects.updateProject(project.id, { git_settings: { review_agent_id: reviewerAgent.id } });
    createPlan({ task_id: task.id, content: '- [ ] (p1) Only step' });
    const gate = path.join(root, 'stop-before.gate');
    const gatedReviewer = await agents.createAgent({
      name: 'Gated stop reviewer', command: process.execPath, acp_command: process.execPath,
      acp_args: [mock, '--mock-plan-review', '--mock-plan-review-gate=' + gate],
    });
    const opened = await launch(project.id, task.id, {
      agent_id: gatedReviewer.id, target: 'plan',
      auto_fix: { enabled: true, target: 'author' },
    });
    const reviewerId = opened.session_id;
    await until(() => planReviews().detail(project.id, task.id, opened.review.id).remarks.length === 1, 'review card not created');
    await stopReviewer(sessions.getSession(reviewerId));
    assert.equal(sessions.getSession(reviewerId).metadata.review_stopped, true);
    reviewerOutput(sessions.getSession(reviewerId), 'overview', { overview: 'Late finish', coverage: [] });
    await new Promise(resolve => setTimeout(resolve, 100));
    const detail = planReviews().detail(project.id, task.id, opened.review.id);
    assert.equal(detail.review.status, 'completed');
    assert.equal(detail.remarks[0].status, 'open');
    assert.equal(byTask(project.id, task.id, 'planner').length, 0);
  });

  await t.test('stopReviewer after deliver cancels the active recipient turn and blocks a second auto-fix', async () => {
    const { project, task } = fixture('stop-after', authorHoldAgent.id);
    await projects.updateProject(project.id, { git_settings: { review_agent_id: reviewerAgent.id } });
    const launched = await launchTaskAgent(project.id, task.id, {
      purpose: 'plan', agent_id: authorHoldAgent.id,
      auto_review: { enabled: true, auto_fix: { enabled: true, target: 'author' } },
    });
    const authorId = launched.session_id;
    await waitIdle(authorId);
    await sendPrompt(authorId, 'mock-save-plan');
    const review = await until(() => planReviews().list(project.id, task.id, 'plan')[0], 'review not launched');
    await until(() => planReviews().detail(project.id, task.id, review.id).remarks[0]?.status === 'sent'
      && hasActivePlanReviewAutoFix(task.id, 'plan')
      && sessions.getSession(authorId).metadata.plan_review_auto_fix_recipient_session_id === authorId
      && sessions.getSession(authorId).status === 'thinking', 'recipient auto-fix turn did not start');
    const reviewer = byTask(project.id, task.id, 'plan-reviewer')[0];
    await assert.rejects(launch(project.id, task.id, {
      agent_id: reviewerAgent.id, target: 'plan',
      auto_fix: { enabled: true, target: 'new', agent_id: fallbackAgent.id },
    }), /Автоисправление/);
    await stopReviewer(sessions.getSession(reviewer.id));
    await until(() => !hasActivePlanReviewAutoFix(task.id, 'plan'), 'auto-fix run did not stop');
    const stoppedAuthor = sessions.getSession(authorId);
    assert.equal(stoppedAuthor.metadata.plan_review_auto_fix_recipient_session_id, undefined);
    assert.equal(sessions.getSession(reviewer.id).metadata.plan_review_auto_fix_recipient_session_id, undefined);
    assert.equal(sessions.getSession(reviewer.id).metadata.review_stopped, true);
    assert.match(stoppedAuthor.reason, /Остановлено/);
  });

  await t.test('zero findings finishes without calling delivery', async () => {
    const { project, task } = fixture('empty');
    await projects.updateProject(project.id, { git_settings: { review_agent_id: emptyReviewerAgent.id } });
    const launched = await launchTaskAgent(project.id, task.id, {
      purpose: 'plan', agent_id: authorAgent.id,
      auto_review: { enabled: true, auto_fix: { enabled: true, target: 'author' } },
    });
    const authorId = launched.session_id;
    await waitIdle(authorId);
    await sendPrompt(authorId, 'mock-save-plan');
    const review = await until(() => planReviews().list(project.id, task.id, 'plan')[0], 'review not launched');
    await until(() => planReviews().detail(project.id, task.id, review.id).review.status === 'completed', 'review not completed');
    await new Promise(resolve => setTimeout(resolve, 150));
    const detail = planReviews().detail(project.id, task.id, review.id);
    assert.equal(detail.remarks.length, 0);
    assert.equal(sessions.getSession(authorId).metadata.plan_review_batch, undefined);
    assert.equal(byTask(project.id, task.id, 'planner').length, 1);
  });
});
