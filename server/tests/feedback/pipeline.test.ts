import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import type { FeedbackRun, StartFeedbackRunInput } from '../../models/feedback';

function createMockScript(root: string): string {
  const protocolUrl = pathToFileURL(path.resolve('server/tests/support/mock-acp-protocol.mjs')).href;
  const script = path.join(root, 'feedback-mock-agent.mjs');
  fs.writeFileSync(script, [
    `import { connectMockAgent, PROTOCOL_VERSION } from ${JSON.stringify(protocolUrl)};`,
    'const holdExtract = process.argv.includes("--hold-extract");',
    'const holdAnalyze = process.argv.includes("--hold-analyze");',
    'let cancelled = false;',
    'const wait = ms => new Promise(resolve => setTimeout(resolve, ms));',
    'connectMockAgent({',
    '  onNotification(method) { if (method === "session/cancel") cancelled = true; },',
    '  async onRequest(method, params, client) {',
    '    switch (method) {',
    '      case "initialize":',
    '        return { protocolVersion: PROTOCOL_VERSION, agentCapabilities: { loadSession: true, mcpCapabilities: { http: true } } };',
    '      case "session/new":',
    '        return { sessionId: "feedback-mock-session", modes: { currentModeId: "default", availableModes: [{ id: "default", name: "Default" }] } };',
    '      case "session/load": return {};',
    '      case "session/close": return {};',
    '      case "session/set_mode": return {};',
    '      case "session/set_model": return {};',
    '      case "session/set_config_option": return { configOptions: [] };',
    '      case "session/prompt": {',
    '        cancelled = false;',
    '        const text = (params.prompt ?? []).map(block => (block && block.text) || "").join(" ");',
    '        const isExtract = text.includes("get_feedback_raw_batch");',
    '        const isAnalyze = text.includes("get_feedback_digest");',
    '        if ((holdExtract && isExtract) || (holdAnalyze && isAnalyze)) {',
    '          while (!cancelled) await wait(20);',
    '          return { stopReason: "cancelled" };',
    '        }',
    '        const reply = isExtract ? "extract done" : isAnalyze ? "analyze done" : "done";',
    '        await client.notify("session/update", { sessionId: "feedback-mock-session", update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: reply } } });',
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

test('feedback pipeline: runs, cancellation, extraction modes, conflicts and recovery', async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-feedback-pipeline-'));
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
  const feedback = await import('../../core/feedback');
  const feedbackRepo = await import('../../infrastructure/db/repositories/feedback');
  const { DomainError } = await import('../../models/domain-error');

  sessions.initSessions();
  host.configureSessionHost({ mcp: () => [] });

  const group = createProject({ kind: 'group', name: 'Pipeline Group', repo_path: path.join(root, 'group') });
  const plainAgent = await agents.createAgent({
    name: 'Feedback Plain Mock',
    command: process.execPath,
    acp_command: process.execPath,
    acp_args: [mockScript],
    model: 'plain-model',
    reasoning_effort: 'medium',
  });
  const holdExtractAgent = await agents.createAgent({
    name: 'Feedback Hold Extract Mock',
    command: process.execPath,
    acp_command: process.execPath,
    acp_args: [mockScript, '--hold-extract'],
  });
  const holdAnalyzeAgent = await agents.createAgent({
    name: 'Feedback Hold Analyze Mock',
    command: process.execPath,
    acp_command: process.execPath,
    acp_args: [mockScript, '--hold-analyze'],
  });
  const project = createProject({
    name: 'Pipeline Project',
    repo_path: path.join(root, 'project'),
    group_id: group.id,
    default_agent_id: plainAgent.id,
  });
  const project2 = createProject({
    name: 'Pipeline Project 2',
    repo_path: path.join(root, 'project2'),
    default_agent_id: plainAgent.id,
  });

  function addRaw(name: string, projectId: string, groupId: string | null = null): string {
    const id = `raw-${name}-${Math.random().toString(36).slice(2)}`;
    feedbackRepo.insertRawFeedback({
      id,
      project_id: projectId,
      group_id: groupId,
      task_id: null,
      stage: 'implementation',
      source: 'developer',
      agent_id: 'agent-1',
      model: 'model-1',
      origin_ref: `origin:${id}`,
      developer_text: 'Please fix this',
      agent_context: 'Agent context',
    });
    return id;
  }

  async function until(check: () => boolean, label: string): Promise<void> {
    const deadline = Date.now() + 15_000;
    while (!check()) {
      if (Date.now() > deadline) throw new Error('Timed out: ' + label);
      await new Promise(resolve => setTimeout(resolve, 20));
    }
  }

  async function waitRun(runId: string, status: FeedbackRun['status'], label?: string): Promise<FeedbackRun> {
    await until(() => feedbackRepo.getFeedbackRun(runId)?.status === status, label ?? status);
    return feedbackRepo.getFeedbackRun(runId)!;
  }

  function start(input: StartFeedbackRunInput): Promise<FeedbackRun> {
    return feedback.startFeedbackRun(input);
  }

  try {
    await t.test('start returns running immediately, saves extract_session_id and cancel keeps counters', async () => {
      feedback.saveFeedbackSettings('project', project.id, {
        settings: {
          extractor_agent: { agent_id: holdExtractAgent.id, model: 'extract-model', effort: 'high' },
          analyzer_agent: { agent_id: holdAnalyzeAgent.id },
        },
      });
      const rawCard = addRaw('hold-card', project.id, group.id);
      const rawNoise = addRaw('hold-noise', project.id, group.id);

      const started = await start({ scope: 'project', scopeId: project.id, kind: 'extract' });
      assert.equal(started.status, 'running');
      assert.ok(started.id);
      assert.equal(started.cycle_id, feedback.ensureActiveCycle('project', project.id).id);

      await until(() => Boolean(feedbackRepo.getFeedbackRun(started.id)?.extract_session_id), 'extract session saved');
      const withSession = feedbackRepo.getFeedbackRun(started.id)!;
      assert.equal(withSession.status, 'running');
      assert.ok(withSession.extract_session_id);
      assert.equal(withSession.analyze_session_id, null);
      const extractSession = sessions.getSession(withSession.extract_session_id!);
      assert.equal(extractSession.role, 'feedback-extractor');
      assert.equal(extractSession.policy, 'read-only');
      assert.equal(extractSession.model, 'extract-model');
      assert.equal(extractSession.metadata.feedback_scope, 'project');
      assert.equal(extractSession.metadata.feedback_scope_id, project.id);
      assert.equal(extractSession.metadata.feedback_cycle_id, started.cycle_id);
      assert.equal(extractSession.metadata.feedback_run_id, started.id);
      assert.equal(extractSession.metadata.reasoningEffort, 'high');
      assert.match(String(extractSession.metadata.briefing), /get_feedback_raw_batch/);

      const extracted = feedback.submitExtractionForSession(extractSession, {
        cards: [{
          raw_id: rawCard,
          category: 'code-style',
          severity: 'major',
          what_wrong: 'Wrong spacing',
          expected: 'Follow style',
        }],
        noise_raw_ids: [rawNoise],
      });
      assert.deepEqual(extracted, { created: 1, noise: 1, remaining: 0 });
      const counted = feedbackRepo.getFeedbackRun(started.id)!;
      assert.equal(counted.raw_processed, 2);
      assert.equal(counted.cards_created, 1);
      assert.equal(counted.noise_filtered, 1);

      const cancelled = await feedback.cancelFeedbackRun(started.id);
      assert.equal(cancelled.status, 'cancelled');
      assert.equal(cancelled.extract_session_id, withSession.extract_session_id);
      assert.equal(cancelled.analyze_session_id, null);
      assert.equal(cancelled.raw_processed, 2);
      assert.equal(cancelled.cards_created, 1);
      assert.equal(cancelled.noise_filtered, 1);
      assert.ok(cancelled.finished_at);

      await until(() => !agents.sessionTurnActive(withSession.extract_session_id!), 'cancelled extractor turn ended');
      await new Promise(resolve => setTimeout(resolve, 50));
      const afterCancel = feedbackRepo.getFeedbackRun(started.id)!;
      assert.equal(afterCancel.status, 'cancelled');
      assert.equal(afterCancel.extract_session_id, withSession.extract_session_id);
      assert.equal(feedback.listRuns('project', project.id, started.cycle_id).some(run => run.id === started.id), true);
      assert.equal(feedbackRepo.listFeedbackCards({ scope: 'project', scopeId: project.id, cycleId: started.cycle_id }).length, 1);
    });

    await t.test('all three run kinds complete with resolved agent settings or project default', async () => {
      feedback.saveFeedbackSettings('project', project.id, { reset: ['extractor_agent', 'analyzer_agent'] });
      addRaw('plain-extract', project.id, group.id);

      const extract = await start({ scope: 'project', scopeId: project.id, kind: 'extract' });
      assert.equal(extract.status, 'running');
      const completedExtract = await waitRun(extract.id, 'completed', 'extract completed');
      assert.ok(completedExtract.extract_session_id);
      assert.equal(completedExtract.analyze_session_id, null);
      const extractSession = sessions.getSession(completedExtract.extract_session_id!);
      assert.equal(extractSession.agent_id, plainAgent.id);
      assert.equal(extractSession.model, 'plain-model');
      assert.equal(extractSession.metadata.reasoningEffort, 'medium');
      assert.ok(sessions.history(extractSession.id).some(event => event.type === 'assistant' && /extract done/.test(String(event.payload.text ?? ''))));

      const analyze = await start({ scope: 'project', scopeId: project2.id, kind: 'analyze' });
      const completedAnalyze = await waitRun(analyze.id, 'completed', 'analyze completed');
      assert.equal(completedAnalyze.extract_session_id, null);
      assert.ok(completedAnalyze.analyze_session_id);
      const analyzeSession = sessions.getSession(completedAnalyze.analyze_session_id!);
      assert.equal(analyzeSession.role, 'feedback-analyzer');
      assert.equal(analyzeSession.policy, 'read-only');
      assert.equal(analyzeSession.metadata.feedback_scope, 'project');
      assert.equal(analyzeSession.metadata.feedback_scope_id, project2.id);
      assert.equal(analyzeSession.metadata.feedback_cycle_id, analyze.cycle_id);
      assert.equal(analyzeSession.metadata.feedback_run_id, analyze.id);
      assert.match(String(analyzeSession.metadata.briefing), /get_feedback_digest/);
      assert.ok(sessions.history(analyzeSession.id).some(event => event.type === 'assistant' && /analyze done/.test(String(event.payload.text ?? ''))));

      addRaw('plain-both', project2.id);
      const both = await start({ scope: 'project', scopeId: project2.id, kind: 'extract_and_analyze' });
      const completedBoth = await waitRun(both.id, 'completed', 'extract_and_analyze completed');
      assert.ok(completedBoth.extract_session_id);
      assert.ok(completedBoth.analyze_session_id);
      assert.notEqual(completedBoth.extract_session_id, completedBoth.analyze_session_id);
      assert.equal(sessions.getSession(completedBoth.extract_session_id!).role, 'feedback-extractor');
      assert.equal(sessions.getSession(completedBoth.analyze_session_id!).role, 'feedback-analyzer');

      // Explicit input selection overrides the project default and carries model/effort overrides.
      const overridden = await start({
        scope: 'group',
        scopeId: group.id,
        kind: 'analyze',
        analyzer: { agent_id: plainAgent.id, model: 'input-model', effort: 'low' },
      });
      const completedOverride = await waitRun(overridden.id, 'completed', 'override analyze completed');
      const overrideSession = sessions.getSession(completedOverride.analyze_session_id!);
      assert.equal(overrideSession.model, 'input-model');
      assert.equal(overrideSession.metadata.reasoningEffort, 'low');
      assert.equal(overrideSession.metadata.feedback_scope, 'group');
      assert.equal(overrideSession.metadata.feedback_scope_id, group.id);
      assert.match(String(overrideSession.metadata.briefing), new RegExp(project.name));
    });

    await t.test('parallel runs in one scope and closing an active cycle during a run return 409', async () => {
      feedback.saveFeedbackSettings('project', project.id, {
        settings: {
          extractor_agent: { agent_id: holdExtractAgent.id },
          analyzer_agent: { agent_id: holdAnalyzeAgent.id },
        },
      });
      addRaw('conflict', project.id, group.id);
      const first = await start({ scope: 'project', scopeId: project.id, kind: 'extract' });
      await assert.rejects(
        () => start({ scope: 'project', scopeId: project.id, kind: 'analyze' }),
        (error: unknown) => error instanceof DomainError && error.status === 409,
      );
      const activeCycle = feedback.ensureActiveCycle('project', project.id);
      assert.throws(
        () => feedback.closeCycle(activeCycle.id),
        (error: unknown) => error instanceof DomainError && error.status === 409,
      );
      await feedback.cancelFeedbackRun(first.id);
      await waitRun(first.id, 'cancelled', 'conflict run cancelled');

      // Two concurrent starts in the same scope serialize: exactly one starts and the other gets 409.
      addRaw('parallel', project.id, group.id);
      const results = await Promise.allSettled([
        start({ scope: 'project', scopeId: project.id, kind: 'extract' }),
        start({ scope: 'project', scopeId: project.id, kind: 'extract' }),
      ]);
      const fulfilled = results.filter(result => result.status === 'fulfilled') as PromiseFulfilledResult<FeedbackRun>[];
      const rejected = results.filter(result => result.status === 'rejected') as PromiseRejectedResult[];
      assert.equal(fulfilled.length, 1);
      assert.equal(rejected.length, 1);
      assert.ok(rejected[0].reason instanceof DomainError && rejected[0].reason.status === 409);
      await feedback.cancelFeedbackRun(fulfilled[0].value.id);
      await waitRun(fulfilled[0].value.id, 'cancelled', 'parallel run cancelled');

      // Closing a cycle and starting after it opens the next cycle cleanly.
      const closed = feedback.closeCycle(feedback.ensureActiveCycle('project', project.id).id);
      assert.equal(closed.next_cycle.status, 'active');
      const next = await start({ scope: 'project', scopeId: project.id, kind: 'analyze' });
      assert.equal(next.cycle_id, closed.next_cycle.id);
      await feedback.cancelFeedbackRun(next.id);
    });

    await t.test('overlapping project and group extraction runs never duplicate cards', async () => {
      feedback.saveFeedbackSettings('project', project.id, {
        settings: { extractor_agent: { agent_id: holdExtractAgent.id } },
      });
      feedback.saveFeedbackSettings('group', group.id, {
        settings: { extractor_agent: { agent_id: holdExtractAgent.id } },
      });
      const rawId = addRaw('overlap', project.id, group.id);
      const projectRun = await start({ scope: 'project', scopeId: project.id, kind: 'extract' });
      const groupRun = await start({ scope: 'group', scopeId: group.id, kind: 'extract' });
      assert.equal(projectRun.status, 'running');
      assert.equal(groupRun.status, 'running');
      const groupCardsBefore = feedbackRepo.listFeedbackCards({
        scope: 'group',
        scopeId: group.id,
        cycleId: groupRun.cycle_id,
      }).length;

      await until(() => Boolean(feedbackRepo.getFeedbackRun(projectRun.id)?.extract_session_id), 'project extract session');
      await until(() => Boolean(feedbackRepo.getFeedbackRun(groupRun.id)?.extract_session_id), 'group extract session');
      const projectSession = sessions.getSession(feedbackRepo.getFeedbackRun(projectRun.id)!.extract_session_id!);
      const groupSession = sessions.getSession(feedbackRepo.getFeedbackRun(groupRun.id)!.extract_session_id!);
      const submission = {
        cards: [{
          raw_id: rawId,
          category: 'api-contract',
          severity: 'blocker',
          what_wrong: 'Contract mismatch',
          expected: 'Match the contract',
        }],
        noise_raw_ids: [],
      };
      const previousRawBufferDays = feedback.getFeedbackSettings('global').values.raw_buffer_days;
      feedback.saveFeedbackSettings('global', undefined, { settings: { raw_buffer_days: 0 } });
      try {
        const projectBatch = feedback.getRawBatchForSession(projectSession, 50);
        const groupBatch = feedback.getRawBatchForSession(groupSession, 50);
        assert.ok(projectBatch.items.some(item => item.id === rawId));
        assert.ok(groupBatch.items.some(item => item.id === rawId));
        const first = feedback.submitExtractionForSession(projectSession, submission);
        feedback.runRetentionCleanup();
        assert.equal(feedbackRepo.getRawFeedback(rawId), null);
        // The second extractor can still confirm its previously issued id after cleanup.
        const second = feedback.submitExtractionForSession(groupSession, submission);
        assert.equal(first.created, 1);
        assert.equal(second.created, 0);
      } finally {
        feedback.saveFeedbackSettings('global', undefined, { settings: { raw_buffer_days: previousRawBufferDays } });
      }

      const projectCards = feedbackRepo.listFeedbackCards({
        scope: 'project',
        scopeId: project.id,
        cycleId: projectRun.cycle_id,
      });
      const groupCards = feedbackRepo.listFeedbackCards({
        scope: 'group',
        scopeId: group.id,
        cycleId: groupRun.cycle_id,
      });
      assert.equal(projectCards.length, 1);
      assert.equal(groupCards.length, groupCardsBefore + 1);
      assert.equal(projectCards[0].id, groupCards.at(-1)?.id);
      const projectAfter = feedbackRepo.getFeedbackRun(projectRun.id)!;
      const groupAfter = feedbackRepo.getFeedbackRun(groupRun.id)!;
      assert.equal(projectAfter.cards_created + groupAfter.cards_created, 1);

      await feedback.cancelFeedbackRun(projectRun.id);
      await feedback.cancelFeedbackRun(groupRun.id);
      await waitRun(projectRun.id, 'cancelled', 'project overlap run cancelled');
      await waitRun(groupRun.id, 'cancelled', 'group overlap run cancelled');
      await until(() => !agents.sessionTurnActive(projectSession.id) && !agents.sessionTurnActive(groupSession.id), 'overlap sessions stopped');
    });

    await t.test('recoverInterruptedFeedbackRuns fails stuck runs while keeping committed batches', async () => {
      feedback.saveFeedbackSettings('project', project.id, { reset: ['extractor_agent', 'analyzer_agent'] });
      feedback.saveFeedbackSettings('group', group.id, { reset: ['extractor_agent', 'analyzer_agent'] });
      const cycle = feedback.ensureActiveCycle('project', project.id);
      const rawId = addRaw('recover', project.id, group.id);
      const stuck = feedbackRepo.createRunForActiveCycle({
        id: 'stuck-run',
        scope: 'project',
        scope_id: project.id,
        cycle_id: cycle.id,
        kind: 'extract',
      });
      feedbackRepo.updateFeedbackRun(stuck.id, { extract_session_id: 'old-session' });
      const fakeSession = {
        project_id: project.id,
        metadata: {
          feedback_scope: 'project',
          feedback_scope_id: project.id,
          feedback_run_id: stuck.id,
        },
      };
      const extracted = feedback.submitExtractionForSession(fakeSession, {
        cards: [{
          raw_id: rawId,
          category: 'missing-tests',
          severity: 'major',
          what_wrong: 'No tests',
          expected: 'Add tests',
        }],
        noise_raw_ids: [],
      });
      assert.equal(extracted.created, 1);

      const recovered = feedback.recoverInterruptedFeedbackRuns();
      assert.ok(recovered >= 1);
      const failed = feedbackRepo.getFeedbackRun(stuck.id)!;
      assert.equal(failed.status, 'failed');
      assert.equal(failed.error, 'Прервано из-за перезапуска сервера');
      assert.equal(failed.extract_session_id, 'old-session');
      assert.equal(failed.raw_processed, 1);
      assert.equal(failed.cards_created, 1);
      assert.ok(failed.finished_at);

      // The scope is unblocked for a new run.
      const next = await start({ scope: 'project', scopeId: project.id, kind: 'extract' });
      assert.equal(next.status, 'running');
      await waitRun(next.id, 'completed', 'run after recovery completed');
    });
  } finally {
    await host.shutdownSessions().catch(() => {});
    try {
      getDb().close();
    } catch {
      /* already closed */
    }
    fs.rmSync(root, { recursive: true, force: true });
  }
});
