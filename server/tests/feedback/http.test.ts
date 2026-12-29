import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { once } from 'node:events';
import type { AddressInfo } from 'node:net';
import express from 'express';
import type {
  CyclePassportEntry,
  FeedbackCard,
  FeedbackCycle,
  FeedbackDashboard,
  FeedbackRun,
  FeedbackSettingsState,
} from '../../models/feedback';

function createMockScript(root: string): string {
  const protocolUrl = pathToFileURL(path.resolve('server/tests/support/mock-acp-protocol.mjs')).href;
  const script = path.join(root, 'feedback-http-mock-agent.mjs');
  fs.writeFileSync(script, [
    `import { connectMockAgent, PROTOCOL_VERSION } from ${JSON.stringify(protocolUrl)};`,
    'const holdExtract = process.argv.includes("--hold-extract");',
    'let cancelled = false;',
    'const wait = ms => new Promise(resolve => setTimeout(resolve, ms));',
    'connectMockAgent({',
    '  onNotification(method) { if (method === "session/cancel") cancelled = true; },',
    '  async onRequest(method, params, client) {',
    '    switch (method) {',
    '      case "initialize":',
    '        return { protocolVersion: PROTOCOL_VERSION, agentCapabilities: { loadSession: true, mcpCapabilities: { http: true } } };',
    '      case "session/new":',
    '        return { sessionId: "feedback-http-mock-session", modes: { currentModeId: "default", availableModes: [{ id: "default", name: "Default" }] } };',
    '      case "session/load": return {};',
    '      case "session/close": return {};',
    '      case "session/set_mode": return {};',
    '      case "session/set_model": return {};',
    '      case "session/set_config_option": return { configOptions: [] };',
    '      case "session/prompt": {',
    '        cancelled = false;',
    '        const text = (params.prompt ?? []).map(block => (block && block.text) || "").join(" ");',
    '        if (holdExtract && text.includes("get_feedback_raw_batch")) {',
    '          while (!cancelled) await wait(20);',
    '          return { stopReason: "cancelled" };',
    '        }',
    '        await client.notify("session/update", { sessionId: "feedback-http-mock-session", update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "done" } } });',
    '        return { stopReason: "end_turn" };',
    '      }',
    '      default:',
    '        throw Object.assign(new Error("Method not found: " + method), { code: -32601 });',
    '    }',
    '  },',
    '});',
    '',
  ].join('\n'));
  return script;
}

test('feedback HTTP API: routes, validation, runs cancellation and cycle lifecycle', async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-feedback-http-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  for (const name of ['group', 'project', 'project2']) {
    fs.mkdirSync(path.join(root, name), { recursive: true });
  }
  const mockScript = createMockScript(root);

  const { getDb } = await import('../../infrastructure/db/schema');
  await import('../../core-services');
  const { createProject } = await import('../../core/projects');
  const agents = await import('../../core/agents');
  const host = await import('../../core/agents/sessions/host');
  const sessions = await import('../../core/agents/sessions/sessions');
  const feedbackRepo = await import('../../infrastructure/db/repositories/feedback');
  const { feedbackRouter } = await import('../../api/http/routes/feedback');

  sessions.initSessions();
  host.configureSessionHost({ mcp: () => [] });

  const group = createProject({ kind: 'group', name: 'HTTP Feedback Group', repo_path: path.join(root, 'group') });
  const plainAgent = await agents.createAgent({
    name: 'Feedback HTTP Plain Mock',
    command: process.execPath,
    acp_command: process.execPath,
    acp_args: [mockScript],
    model: 'plain-model',
    reasoning_effort: 'medium',
  });
  const holdAgent = await agents.createAgent({
    name: 'Feedback HTTP Hold Mock',
    command: process.execPath,
    acp_command: process.execPath,
    acp_args: [mockScript, '--hold-extract'],
    model: 'hold-model',
  });
  const project = createProject({
    name: 'HTTP Feedback Project',
    repo_path: path.join(root, 'project'),
    group_id: group.id,
    default_agent_id: plainAgent.id,
  });
  const project2 = createProject({
    name: 'HTTP Feedback Cycles',
    repo_path: path.join(root, 'project2'),
    default_agent_id: plainAgent.id,
  });

  const app = express();
  app.use(express.json());
  app.use('/api/feedback', feedbackRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const port = (server.address() as AddressInfo).port;
  const base = `http://127.0.0.1:${port}/api/feedback`;

  function request(method: string, pathname: string, body?: unknown): Promise<Response> {
    return fetch(base + pathname, {
      method,
      headers: body === undefined ? undefined : { 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  }

  async function json<T>(response: Response, expectedStatus: number): Promise<T> {
    const text = await response.text();
    assert.equal(response.status, expectedStatus, text);
    return (text ? JSON.parse(text) : undefined) as T;
  }

  async function until(check: () => boolean, label: string): Promise<void> {
    const deadline = Date.now() + 15_000;
    while (!check()) {
      if (Date.now() > deadline) throw new Error('Timed out: ' + label);
      await new Promise(resolve => setTimeout(resolve, 20));
    }
  }

  let rawCounter = 0;
  function addRaw(projectId: string, groupId: string | null = null): string {
    const id = `http-raw-${++rawCounter}`;
    feedbackRepo.insertRawFeedback({
      id,
      project_id: projectId,
      group_id: groupId,
      stage: 'implementation',
      source: 'developer',
      origin_ref: `origin:${id}`,
      developer_text: 'Please fix this',
      agent_context: 'Agent context',
    });
    return id;
  }

  try {
    await t.test('dashboard, cards and runs validate scope and return JSON for 200/400/404', async () => {
      const dashboard = await json<FeedbackDashboard>(
        await request('GET', `/dashboard?scope=project&scopeId=${project.id}`),
        200,
      );
      assert.equal(dashboard.scope, 'project');
      assert.equal(dashboard.scope_id, project.id);
      assert.equal(dashboard.active_cycle.status, 'active');
      assert.equal(dashboard.active_cycle.cycle_number, 1);
      assert.equal(dashboard.unprocessed_raw_count, 0);

      await json(await request('GET', `/dashboard?scope=bad&scopeId=${project.id}`), 400);
      await json(await request('GET', '/dashboard?scope=project'), 400);
      await json(await request('GET', '/dashboard?scope=project&scopeId=missing'), 404);
      await json(await request('GET', `/dashboard?scope=project&scopeId=${project.id}&baselineCycleId=missing`), 404);
      await json(await request('GET', `/dashboard?scope=group&scopeId=${project.id}`), 400);

      const cards = await json<FeedbackCard[]>(
        await request('GET', `/cards?scope=project&scopeId=${project.id}`),
        200,
      );
      assert.deepEqual(cards, []);
      await json(await request('GET', `/cards?scope=project&scopeId=${project.id}&stage=bogus`), 400);
      await json(await request('GET', `/cards?scope=bad&scopeId=${project.id}`), 400);
      await json(await request('GET', '/cards?scope=project&scopeId=missing'), 404);

      const runs = await json<FeedbackRun[]>(
        await request('GET', `/runs?scope=project&scopeId=${project.id}`),
        200,
      );
      assert.deepEqual(runs, []);
      await json(await request('GET', `/runs?scope=bad&scopeId=${project.id}`), 400);
      await json(await request('GET', '/runs?scope=project&scopeId=missing'), 404);
    });

    await t.test('settings endpoints inherit, save and reset overrides', async () => {
      const globalInitial = await json<FeedbackSettingsState>(
        await request('GET', '/settings?scope=global'),
        200,
      );
      assert.deepEqual(globalInitial.own, {});
      assert.equal(globalInitial.values.capture_enabled, true);
      assert.equal(globalInitial.values.min_sample_tasks, 5);
      assert.equal(globalInitial.values.raw_buffer_days, 7);
      assert.equal(globalInitial.sources.min_sample_tasks, 'default');

      await json(await request('GET', '/settings?scope=bad'), 400);
      await json(await request('GET', '/settings?scope=project'), 400);
      await json(await request('GET', '/settings?scope=project&scopeId=missing'), 404);

      const projectInitial = await json<FeedbackSettingsState>(
        await request('GET', `/settings?scope=project&scopeId=${project.id}`),
        200,
      );
      assert.equal(projectInitial.sources.extractor_agent, 'default');

      const globalSaved = await json<FeedbackSettingsState>(
        await request('PUT', '/settings', { scope: 'global', settings: { min_sample_tasks: 7 } }),
        200,
      );
      assert.equal(globalSaved.own.min_sample_tasks, 7);

      const projectSaved = await json<FeedbackSettingsState>(
        await request('PUT', '/settings', {
          scope: 'project',
          scopeId: project.id,
          settings: {
            min_sample_tasks: 3,
            extractor_agent: { agent_id: plainAgent.id, model: 'extract-model', effort: 'high' },
          },
        }),
        200,
      );
      assert.equal(projectSaved.own.min_sample_tasks, 3);
      assert.deepEqual(projectSaved.own.extractor_agent, {
        agent_id: plainAgent.id,
        model: 'extract-model',
        effort: 'high',
      });
      assert.equal(projectSaved.values.min_sample_tasks, 3);
      assert.equal(projectSaved.sources.min_sample_tasks, 'own');

      const projectRead = await json<FeedbackSettingsState>(
        await request('GET', `/settings?scope=project&scopeId=${project.id}`),
        200,
      );
      assert.equal(projectRead.values.min_sample_tasks, 3);

      const projectReset = await json<FeedbackSettingsState>(
        await request('PUT', '/settings', {
          scope: 'project',
          scopeId: project.id,
          reset: ['min_sample_tasks', 'extractor_agent'],
        }),
        200,
      );
      assert.deepEqual(projectReset.own, {});
      assert.equal(projectReset.values.min_sample_tasks, 7);
      assert.equal(projectReset.sources.min_sample_tasks, 'global');
      assert.equal(projectReset.values.extractor_agent, null);
      assert.equal(projectReset.sources.extractor_agent, 'default');

      await json(await request('PUT', '/settings', { scope: 'global', settings: { min_sample_tasks: 0 } }), 400);
      await json(await request('PUT', '/settings', { scope: 'global', reset: ['unknown'] }), 400);
      await json(await request('PUT', '/settings', { scope: 'global', settings: 'bad' }), 400);
      await json(await request('PUT', '/settings', []), 400);
      await json(await request('PUT', '/settings', { scope: 'project', scopeId: 'missing', settings: {} }), 404);
      await json(await request('PUT', '/settings', { scope: 'bad', settings: {} }), 400);

      await json(await request('PUT', '/settings', { scope: 'global', reset: ['min_sample_tasks'] }), 200);
    });

    await t.test('runs start immediately as running, report 409 while active, cancel and validate input', async () => {
      addRaw(project.id, group.id);
      const started = await json<FeedbackRun>(
        await request('POST', '/runs', {
          scope: 'project',
          scopeId: project.id,
          kind: 'extract',
          extractor: { agent_id: holdAgent.id },
        }),
        200,
      );
      assert.equal(started.status, 'running');
      assert.ok(started.id);
      assert.ok(started.cycle_id);

      await until(() => Boolean(feedbackRepo.getFeedbackRun(started.id)?.extract_session_id), 'extract session saved');
      const extractSessionId = feedbackRepo.getFeedbackRun(started.id)!.extract_session_id!;
      await until(() => agents.sessionTurnActive(extractSessionId), 'extract turn active');
      const running = await json<FeedbackRun[]>(
        await request('GET', `/runs?scope=project&scopeId=${project.id}`),
        200,
      );
      assert.ok(running.some(run => run.id === started.id && run.status === 'running'));
      const cycleRuns = await json<FeedbackRun[]>(
        await request('GET', `/runs?scope=project&scopeId=${project.id}&cycleId=${started.cycle_id}`),
        200,
      );
      assert.ok(cycleRuns.some(run => run.id === started.id));

      await json(await request('POST', '/runs', {
        scope: 'project',
        scopeId: project.id,
        kind: 'analyze',
      }), 409);
      await json(await request('POST', '/runs', {
        scope: 'project',
        scopeId: project.id,
        kind: 'bad-kind',
      }), 400);
      await json(await request('POST', '/runs', {
        scope: 'project',
        scopeId: 'missing',
        kind: 'extract',
      }), 404);
      await json(await request('POST', '/runs', []), 400);
      await json(await request('POST', '/runs/missing/cancel'), 404);

      const cancelled = await json<FeedbackRun>(
        await request('POST', `/runs/${started.id}/cancel`),
        200,
      );
      assert.equal(cancelled.status, 'cancelled');
      assert.ok(cancelled.extract_session_id);
      assert.ok(cancelled.finished_at);
      await until(
        () => !agents.sessionTurnActive(cancelled.extract_session_id!),
        'extract turn ended after HTTP cancel',
      );
      const afterCancel = feedbackRepo.getFeedbackRun(started.id)!;
      assert.equal(afterCancel.status, 'cancelled');
    });

    await t.test('cycle passport and close endpoints return 200/400/404/409', async () => {
      const dashboard = await json<FeedbackDashboard>(
        await request('GET', `/dashboard?scope=project&scopeId=${project2.id}`),
        200,
      );
      const cycleId = dashboard.active_cycle.id;

      const manualEntry = {
        source: 'manual' as const,
        target_kind: 'external' as const,
        target_ref: 'lint',
        summary: 'Add linter rule',
        target_categories: ['code-style'],
      };
      const updated = await json<FeedbackCycle>(
        await request('PUT', `/cycles/${cycleId}/passport`, { passport: [manualEntry] }),
        200,
      );
      assert.equal(updated.passport.length, 1);
      assert.ok(updated.passport[0].id);
      assert.ok(updated.passport[0].created_at);
      assert.equal(updated.passport[0].target_ref, 'lint');

      await json(await request('PUT', `/cycles/${cycleId}/passport`, { passport: 'nope' }), 400);
      await json(await request('PUT', `/cycles/${cycleId}/passport`, {
        passport: [{ source: 'bogus' }],
      }), 400);
      await json(await request('PUT', `/cycles/${cycleId}/passport`, {}), 400);
      await json(await request('PUT', '/cycles/missing/passport', { passport: [] }), 404);

      addRaw(project2.id);
      const run = await json<FeedbackRun>(
        await request('POST', '/runs', {
          scope: 'project',
          scopeId: project2.id,
          kind: 'extract',
          extractor: { agent_id: holdAgent.id },
        }),
        200,
      );
      assert.equal(run.status, 'running');
      await until(() => Boolean(feedbackRepo.getFeedbackRun(run.id)?.extract_session_id), 'cycle run session saved');
      const runSessionId = feedbackRepo.getFeedbackRun(run.id)!.extract_session_id!;
      await until(() => agents.sessionTurnActive(runSessionId), 'cycle run turn active');
      await json(await request('POST', `/cycles/${cycleId}/close`, {}), 409);
      const cancelledRun = await json<FeedbackRun>(
        await request('POST', `/runs/${run.id}/cancel`),
        200,
      );
      assert.equal(cancelledRun.status, 'cancelled');
      await until(() => !agents.sessionTurnActive(runSessionId), 'cycle run turn ended');
      await until(() => feedbackRepo.getFeedbackRun(run.id)?.status === 'cancelled', 'run cancelled');

      await json(await request('POST', `/cycles/${cycleId}/close`, { passport: 'nope' }), 400);

      const closedEntry = {
        source: 'manual' as const,
        target_kind: 'external' as const,
        target_ref: 'ci-check',
        summary: 'Add CI check',
        target_categories: ['missing-tests'],
      };
      const closed = await json<{ closed_cycle: FeedbackCycle; next_cycle: FeedbackCycle }>(
        await request('POST', `/cycles/${cycleId}/close`, { passport: [closedEntry] }),
        200,
      );
      assert.equal(closed.closed_cycle.status, 'closed');
      assert.ok(closed.closed_cycle.closed_at);
      assert.equal(closed.closed_cycle.passport.length, 1);
      assert.equal(closed.closed_cycle.passport[0].target_ref, 'ci-check');
      assert.equal(closed.next_cycle.status, 'active');
      assert.equal(closed.next_cycle.cycle_number, 2);

      await json(await request('PUT', `/cycles/${cycleId}/passport`, { passport: [] }), 409);
      await json(await request('POST', `/cycles/${cycleId}/close`, {}), 409);
      await json(await request('POST', '/cycles/missing/close', {}), 404);
      await json(await request('POST', `/cycles/${closed.next_cycle.id}/close`, {
        passport: [{ source: 'bogus' }],
      }), 400);

      const compared = await json<FeedbackDashboard>(
        await request('GET', `/dashboard?scope=project&scopeId=${project2.id}&baselineCycleId=${cycleId}`),
        200,
      );
      assert.equal(compared.comparison?.baseline_cycle_id, cycleId);
      assert.equal(compared.comparable_cycles.some(cycle => cycle.id === cycleId), true);
    });
  } finally {
    await new Promise<void>((resolve, reject) => {
      server.close(error => error ? reject(error) : resolve());
    });
    await host.shutdownSessions().catch(() => {});
    try {
      getDb().close();
    } catch {
      /* already closed */
    }
    fs.rmSync(root, { recursive: true, force: true });
  }
});
