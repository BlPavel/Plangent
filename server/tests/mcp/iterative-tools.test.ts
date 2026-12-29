import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { AgentSession, IterativeIteration, IterativeRun } from '@contracts';
import snapshot from '../../api/mcp/roles.snapshot.json';
import { allowed } from '../../api/mcp/server';
import { tools } from '../../api/mcp/tools';
import { DomainError } from '../../models/domain-error';

const ITERATIVE_TOOLS = [
  'iterative_get_state',
  'iterative_save_recon',
  'iterative_dispatch_iteration',
  'iterative_record_decision',
  'iterative_finish_run',
  'iterative_reply_executor',
  'iterative_escalate_developer',
  'iterative_report_iteration',
  'iterative_request_help',
  'iterative_publish_report',
] as const;

const ROLE_TOOLS: Record<string, string[]> = {
  'iterative-orchestrator': [
    'iterative_get_state',
    'iterative_save_recon',
    'iterative_dispatch_iteration',
    'iterative_record_decision',
    'iterative_finish_run',
    'iterative_reply_executor',
    'iterative_escalate_developer',
  ],
  'iterative-executor': ['iterative_report_iteration', 'iterative_request_help'],
  'iterative-consolidator': ['iterative_report_iteration', 'iterative_publish_report'],
};

const TOOL_ROLES: Record<(typeof ITERATIVE_TOOLS)[number], string[]> = {
  iterative_get_state: ['iterative-orchestrator'],
  iterative_save_recon: ['iterative-orchestrator'],
  iterative_dispatch_iteration: ['iterative-orchestrator'],
  iterative_record_decision: ['iterative-orchestrator'],
  iterative_finish_run: ['iterative-orchestrator'],
  iterative_reply_executor: ['iterative-orchestrator'],
  iterative_escalate_developer: ['iterative-orchestrator'],
  iterative_report_iteration: ['iterative-executor', 'iterative-consolidator'],
  iterative_request_help: ['iterative-executor'],
  iterative_publish_report: ['iterative-consolidator'],
};

test('iterative MCP tools: role matrix, argument validation and phase conflicts', async t => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-iterative-mcp-'));
  process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');
  const repo = path.join(temporary, 'repo');
  fs.mkdirSync(repo, { recursive: true });
  await import('../../core-services');
  const { closeDb } = await import('../../infrastructure/db/schema');
  const agents = await import('../../core/agents');
  const projects = await import('../../core/projects');
  const tasks = await import('../../core/tasks');
  const repository = await import('../../infrastructure/db/repositories/execution/iterative');
  const { callTool } = await import('../../api/mcp/server');
  agents.initSessions();

  const agent = await agents.createAgent({
    name: 'Iterative MCP agent',
    command: process.execPath,
    acp_command: process.execPath,
    acp_args: [],
  });
  const project = projects.createProject({ name: 'Iterative MCP', repo_path: repo, default_agent_id: agent.id });
  let runSeq = 0;

  function makeRun(patch: Partial<IterativeRun> = {}): IterativeRun {
    const index = ++runSeq;
    const task = tasks.createTask({ project_id: project.id, title: `Iterative MCP fixture ${index}` });
    const now = new Date().toISOString();
    const run: IterativeRun = {
      id: `iterative-mcp-run-${index}`,
      taskId: task.id,
      projectId: project.id,
      goal: `ITERATIVE_MCP_GOAL_${index}`,
      outputMode: 'code',
      constraints: 'ITERATIVE_MCP_CONSTRAINTS',
      extractedConstraints: '',
      checkCommands: [],
      baselineChecks: [],
      maxIterations: 5,
      maxFixAttempts: 2,
      maxNoProgress: 3,
      pauseAfterRecon: false,
      status: 'running',
      phase: 'reconnaissance',
      currentIteration: 0,
      noProgressCount: 0,
      pauseRequested: false,
      orchestratorSessionId: null,
      baseCommit: 'a'.repeat(40),
      activeCheckpointSha: null,
      finalSummary: null,
      stopReason: null,
      finalReviewSessionId: null,
      finalReviewSummary: null,
      directions: [],
      iterations: [],
      findings: [],
      checkedAreas: [],
      createdAt: now,
      updatedAt: now,
      ...patch,
    };
    repository.createIterativeRun(run);
    return repository.getIterativeRun(run.id)!;
  }

  function makeSession(taskId: string, role: AgentSession['role'], metadata: Record<string, unknown> = {}, policy: AgentSession['policy'] = role === 'iterative-orchestrator' ? 'read-only' : 'allow-all'): AgentSession {
    const session = agents.createAgentSession({
      project_id: project.id,
      task_id: taskId,
      agent_id: agent.id,
      role,
      policy,
      metadata,
    });
    agents.updateSession(session.id, { status: 'thinking' });
    return agents.getSession(session.id);
  }

  function makeOrchestrator(run: IterativeRun, metadata: Record<string, unknown> = {}): AgentSession {
    return makeSession(run.taskId, 'iterative-orchestrator', { iterative_run_id: run.id, ...metadata });
  }

  function makeExecutor(run: IterativeRun, iterationPatch: Partial<IterativeIteration> = {}, metadata: Record<string, unknown> = {}): { session: AgentSession; iteration: IterativeIteration } {
    const now = new Date().toISOString();
    const iteration: IterativeIteration = {
      id: `${run.id}-iteration-${run.iterations.length + 1}`,
      number: run.iterations.length + 1,
      kind: 'execute',
      directionId: null,
      focus: 'FOCUS',
      strategy: 'stacking',
      baseSha: run.baseCommit ?? null,
      resultSha: null,
      altRef: null,
      sessionId: null,
      status: 'running',
      fixAttempts: 0,
      checks: [],
      coveredIndex: [],
      sanityWarnings: [],
      createdAt: now,
      finishedAt: null,
      ...iterationPatch,
    };
    repository.insertIterativeIteration(run.id, iteration);
    const session = makeSession(run.taskId, 'iterative-executor', {
      iterative_run_id: run.id,
      iterative_iteration_id: iteration.id,
      ...metadata,
    });
    const updatedIteration = { ...iteration, sessionId: session.id };
    repository.updateIterativeIteration(run.id, updatedIteration);
    return { session, iteration: updatedIteration };
  }

  try {
    await t.test('role matrix: only iterative roles get the iterative tools and never git_action', () => {
      for (const name of ITERATIVE_TOOLS) {
        assert.ok(name in tools, name);
        assert.deepEqual(Object.keys(tools[name].roles), TOOL_ROLES[name], name);
        assert.equal('git_action' in tools[name].roles, false, name);
      }
      for (const [role, expected] of Object.entries(ROLE_TOOLS)) {
        assert.deepEqual(snapshot[role as keyof typeof snapshot], expected, role);
        const session = {
          role,
          policy: role === 'iterative-orchestrator' ? 'read-only' : 'allow-all',
          metadata: {},
        } as unknown as AgentSession;
        assert.deepEqual(allowed(session), expected, role);
        assert.equal(allowed(session).includes('git_action'), false, role);
        for (const name of ITERATIVE_TOOLS) {
          assert.equal(allowed(session).includes(name), expected.includes(name), `${role} ${name}`);
        }
      }
      for (const [role, expected] of Object.entries(snapshot)) {
        if (role in ROLE_TOOLS) continue;
        for (const name of ITERATIVE_TOOLS) {
          assert.equal(expected.includes(name), false, `${role} must not get ${name}`);
          assert.equal(name in tools[name].roles && role in tools[name].roles, false, `${role} ${name}`);
        }
      }
    });

    await t.test('role restrictions are enforced by callTool', async () => {
      const run = makeRun({ phase: 'reconnaissance' });
      const orchestrator = makeOrchestrator(run);
      const executor = makeExecutor(run);
      for (const [name, target] of [
        ['iterative_get_state', executor.session],
        ['iterative_dispatch_iteration', makeSession(run.taskId, 'iterative-consolidator')],
        ['iterative_report_iteration', orchestrator],
        ['iterative_publish_report', executor.session],
        ['iterative_request_help', makeSession(run.taskId, 'iterative-consolidator')],
        ['iterative_get_state', makeSession(run.taskId, 'queue-orchestrator', {}, 'read-only')],
        ['iterative_report_iteration', makeSession(run.taskId, 'executor')],
      ] as const) {
        await assert.rejects(callTool(target.id, name, {}), /Tool not allowed for this role/, name);
      }
    });

    await t.test('iterative_get_state returns compact state for the owning orchestrator', async () => {
      const run = makeRun();
      const orchestrator = makeOrchestrator(run);
      const result = await callTool(orchestrator.id, 'iterative_get_state', {});
      assert.equal(result.isError, undefined);
      const state = JSON.parse(result.content[0].text) as Record<string, unknown>;
      assert.equal(state.runId, run.id);
      assert.equal(state.goal, run.goal);
      assert.equal(state.phase, 'reconnaissance');
      assert.ok(Array.isArray(state.directions));
      assert.equal(typeof state.ledger, 'string');
      assert.ok(Array.isArray(state.alternatives));
      assert.deepEqual((state.limits as { maxIterations: number }).maxIterations, 5);
    });

    await t.test('argument validation rejects malformed payloads', async () => {
      const reconRun = makeRun({ phase: 'reconnaissance' });
      const reconOrch = makeOrchestrator(reconRun);
      const nonArrayDirections = await callTool(reconOrch.id, 'iterative_save_recon', { directions: 'not-an-array' });
      assert.equal(nonArrayDirections.isError, true);
      assert.match(nonArrayDirections.content[0].text, /массив/i);

      const emptyCheckCommand = await callTool(reconOrch.id, 'iterative_save_recon', {
        directions: [{ title: 'Direction' }],
        check_commands: ['   '],
      });
      assert.equal(emptyCheckCommand.isError, true);
      assert.match(emptyCheckCommand.content[0].text, /check_commands|команд/i);

      const planningRun = makeRun({ phase: 'planning' });
      const planningOrch = makeOrchestrator(planningRun);

      const badKind = await callTool(planningOrch.id, 'iterative_dispatch_iteration', { focus: 'x', kind: 'other' });
      assert.equal(badKind.isError, true);
      assert.match(badKind.content[0].text, /вид итерации/i);

      const badStrategy = await callTool(planningOrch.id, 'iterative_dispatch_iteration', { focus: 'x', strategy: 'magic' });
      assert.equal(badStrategy.isError, true);
      assert.match(badStrategy.content[0].text, /стратег/i);

      const badBaseIteration = await callTool(planningOrch.id, 'iterative_dispatch_iteration', { focus: 'x', base_iteration_number: 0 });
      assert.equal(badBaseIteration.isError, true);
      assert.match(badBaseIteration.content[0].text, /базовой итерации/i);

      const badNegative = await callTool(planningOrch.id, 'iterative_dispatch_iteration', { focus: 'x', negative_constraints: 'nope' });
      assert.equal(badNegative.isError, true);
      assert.match(badNegative.content[0].text, /negative_constraints|строк/i);

      await assert.rejects(callTool(planningOrch.id, 'iterative_dispatch_iteration', {}), /Invalid focus|фокус/i);

      const decidingRun = makeRun({ phase: 'deciding' });
      const decidingOrch = makeOrchestrator(decidingRun);
      const badDecision = await callTool(decidingOrch.id, 'iterative_record_decision', {
        iteration_id: 'missing',
        decision: 'maybe',
        reason: 'because',
      });
      assert.equal(badDecision.isError, true);
      assert.match(badDecision.content[0].text, /решение/i);

      const badDirectionStatus = await callTool(decidingOrch.id, 'iterative_record_decision', {
        iteration_id: 'missing',
        decision: 'accept',
        reason: 'because',
        direction_status: 'unknown',
      });
      assert.equal(badDirectionStatus.isError, true);
      assert.match(badDirectionStatus.content[0].text, /статус направления/i);

      for (const [role, name, args, pattern] of [
        ['iterative-orchestrator', 'iterative_record_decision', { decision: 'accept', reason: 'x' }, /Invalid iteration_id|итерац/i],
        ['iterative-orchestrator', 'iterative_finish_run', { reason: 'done' }, /Invalid final_summary/i],
        ['iterative-orchestrator', 'iterative_finish_run', { final_summary: 'summary' }, /Invalid reason/i],
        ['iterative-orchestrator', 'iterative_reply_executor', {}, /Invalid message/i],
        ['iterative-orchestrator', 'iterative_escalate_developer', {}, /Invalid summary/i],
        ['iterative-executor', 'iterative_request_help', {}, /Invalid question/i],
        ['iterative-consolidator', 'iterative_publish_report', {}, /Invalid executive_summary/i],
        ['iterative-executor', 'iterative_report_iteration', {}, /Invalid summary/i],
      ] as const) {
        const session = role === 'iterative-orchestrator'
          ? makeOrchestrator(makeRun({ phase: 'planning' }))
          : role === 'iterative-consolidator'
            ? makeSession(makeRun({ outputMode: 'report', phase: 'consolidating' }).taskId, 'iterative-consolidator')
            : makeExecutor(makeRun({ phase: 'executing' })).session;
        await assert.rejects(callTool(session.id, name, args), pattern, name);
      }

      const reportRun = makeRun({ phase: 'executing' });
      const reportExec = makeExecutor(reportRun);
      const badFindings = await callTool(reportExec.session.id, 'iterative_report_iteration', {
        summary: 'summary',
        findings: ['not-an-object'],
      });
      assert.equal(badFindings.isError, true);
      assert.match(badFindings.content[0].text, /массивом объектов|findings/i);

      const badAreas = await callTool(reportExec.session.id, 'iterative_report_iteration', {
        summary: 'summary',
        checked_areas: [null],
      });
      assert.equal(badAreas.isError, true);
      assert.match(badAreas.content[0].text, /массивом объектов|checked_areas/i);

      const badOptions = await callTool(planningOrch.id, 'iterative_escalate_developer', { summary: 'help', options: 'A' });
      assert.equal(badOptions.isError, true);
      assert.match(badOptions.content[0].text, /options|строк/i);
    });

    await t.test('phase conflicts return DomainError 409 through direct handlers and isError through callTool', async () => {
      const expectConflict = async (session: AgentSession, name: keyof typeof tools, args: Record<string, unknown>, pattern: RegExp) => {
        await assert.rejects(
          tools[name].handle(session, args, () => {}),
          (error: unknown) => {
            assert.ok(error instanceof DomainError, `${name} must throw DomainError`);
            assert.equal(error.status, 409, `${name}: ${error.message}`);
            assert.match(error.message, pattern);
            return true;
          },
          name,
        );
      };

      const idleRecon = makeRun({ status: 'idle', phase: 'reconnaissance' });
      const idleOrch = makeOrchestrator(idleRecon);
      await expectConflict(idleOrch, 'iterative_save_recon', {
        directions: [{ title: 'Direction' }],
      }, /фазе разведки/i);

      const planning = makeRun({ status: 'running', phase: 'planning' });
      const planningOrch = makeOrchestrator(planning);
      await expectConflict(planningOrch, 'iterative_save_recon', {
        directions: [{ title: 'Direction' }],
      }, /фазе разведки/i);
      await expectConflict(planningOrch, 'iterative_record_decision', {
        iteration_id: 'some-iteration', decision: 'accept', reason: 'reason',
      }, /фазе deciding/i);
      await expectConflict(planningOrch, 'iterative_reply_executor', {
        message: 'continue',
      }, /активной итерации|ожидании/i);

      const planningExec = makeExecutor(planning);
      await expectConflict(planningExec.session, 'iterative_report_iteration', {
        summary: 'summary',
      }, /Отчёт итерации нельзя принять/i);
      await expectConflict(planningExec.session, 'iterative_request_help', {
        question: 'Why?',
      }, /во время итерации|недоступно/i);

      const deciding = makeRun({ status: 'running', phase: 'deciding' });
      const decidingOrch = makeOrchestrator(deciding);
      await expectConflict(decidingOrch, 'iterative_dispatch_iteration', {
        focus: 'Next focus',
      }, /фазе планирования/i);

      const pausedEscalation = makeRun({ status: 'paused', phase: 'deciding' });
      const pausedOrch = makeOrchestrator(pausedEscalation);
      await expectConflict(pausedOrch, 'iterative_escalate_developer', {
        summary: 'Blocked',
      }, /эскалация|активном прогоне/i);

      const pausedReport = makeRun({ outputMode: 'report', status: 'paused', phase: 'planning' });
      const pausedReportOrch = makeOrchestrator(pausedReport);
      await expectConflict(pausedReportOrch, 'iterative_publish_report', {
        executive_summary: 'Summary',
      }, /консолидации|режиме отчёта/i);

      const codeConsolidating = makeRun({ outputMode: 'code', status: 'running', phase: 'consolidating' });
      const codeConsolidatingOrch = makeOrchestrator(codeConsolidating);
      await expectConflict(codeConsolidatingOrch, 'iterative_publish_report', {
        executive_summary: 'Summary',
      }, /режиме отчёта/i);

      const finished = makeRun({ status: 'finished', phase: 'done' });
      const finishedOrch = makeOrchestrator(finished);
      await expectConflict(finishedOrch, 'iterative_save_recon', {
        directions: [{ title: 'Direction' }],
      }, /уже завершён/i);

      const previousOrch = makeSession(finished.taskId, 'iterative-orchestrator', {}, 'read-only');
      repository.updateIterativeRun(finished.id, { orchestratorSessionId: previousOrch.id });
      const replacementOrch = makeOrchestrator(repository.getIterativeRun(finished.id)!);
      await expectConflict(replacementOrch, 'iterative_get_state', {}, /оркестратором/i);

      const unownedSession = makeSession(finished.taskId, 'iterative-executor', { iterative_run_id: 'other-run' });
      await expectConflict(unownedSession, 'iterative_report_iteration', {
        summary: 'summary',
      }, /не принадлежит активному/i);

      const tasklessSession = makeSession(finished.taskId, 'iterative-orchestrator', {}, 'read-only');
      await expectConflict({ ...tasklessSession, task_id: null }, 'iterative_get_state', {}, /не привязана к задаче/i);

      const otherRun = makeRun({ phase: 'executing' });
      const foreign = makeSession(otherRun.taskId, 'iterative-executor', {
        iterative_run_id: otherRun.id,
        iterative_iteration_id: 'unknown-iteration',
      });
      await expectConflict(foreign, 'iterative_report_iteration', {
        summary: 'summary',
      }, /не принадлежит итерации/i);

      // 409 is also reported through callTool.
      const consolidationRun = makeRun({ outputMode: 'report', status: 'running', phase: 'planning' });
      const consolidator = makeSession(consolidationRun.taskId, 'iterative-consolidator');
      const viaCall = await callTool(consolidator.id, 'iterative_publish_report', { executive_summary: 'Summary' });
      assert.equal(viaCall.isError, true);
      assert.match(viaCall.content[0].text, /консолидации/i);
    });
  } finally {
    await agents.shutdownSessions().catch(() => {});
    closeDb();
    fs.rmSync(temporary, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
});
