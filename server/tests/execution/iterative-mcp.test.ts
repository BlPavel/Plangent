import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import express from 'express';
import type { IterativeRun, Workspace } from '@contracts';

test('iterative MCP tools drive full code and report cycles through a mock ACP agent', async t => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-iterative-mcp-e2e-'));
  process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');

  const git = (cwd: string, ...args: string[]) => {
    assert.ok(!path.relative(temporary, cwd).startsWith('..'));
    return execFileSync('git', ['-c', 'core.autocrlf=false', ...args], {
      cwd,
      encoding: 'utf8',
      windowsHide: true,
      stdio: 'pipe',
    }).trim();
  };

  const repo = path.join(temporary, 'repo');
  fs.mkdirSync(path.join(repo, 'tests'), { recursive: true });
  git(repo, 'init', '-b', 'main');
  git(repo, 'config', 'user.name', 'Iterative MCP Test');
  git(repo, 'config', 'user.email', 'iterative-mcp@example.invalid');
  git(repo, 'config', 'core.autocrlf', 'false');
  fs.writeFileSync(path.join(repo, 'app.txt'), 'base\n');
  fs.writeFileSync(path.join(repo, 'value.txt'), '100\n');
  fs.writeFileSync(path.join(repo, '.gitignore'), '.plangent/\n');
  fs.writeFileSync(path.join(repo, 'bench.cjs'), [
    "const fs = require('node:fs');",
    "const value = Number(fs.readFileSync('value.txt', 'utf8').trim());",
    "console.log('PLANGENT_METRIC ops=' + value);",
  ].join('\n') + '\n');
  fs.writeFileSync(path.join(repo, 'check.cjs'), [
    "const fs = require('node:fs');",
    "if (fs.existsSync('fail.flag')) { console.error('test failed'); process.exit(1); }",
    "console.log('all checks passed');",
  ].join('\n') + '\n');
  fs.writeFileSync(path.join(repo, 'tests', 'first.test.ts'), [
    '// SECRET_TEST_SOURCE_MARKER_MCP_9F',
    "test('boundary input', () => { expect(true).toBe(true); });",
  ].join('\n') + '\n');
  git(repo, 'add', '-A');
  git(repo, 'commit', '-q', '-m', 'base fixture');
  const baseSha = git(repo, 'rev-parse', 'HEAD');
  const remote = path.join(temporary, 'remote.git');
  git(temporary, 'init', '--bare', remote);
  git(repo, 'remote', 'add', 'origin', remote);
  git(repo, 'push', '-u', 'origin', 'main');

  await import('../../core-services');
  const { closeDb } = await import('../../infrastructure/db/schema');
  const agents = await import('../../core/agents');
  const host = await import('../../core/agents/sessions/host');
  const projects = await import('../../core/projects');
  const tasks = await import('../../core/tasks');
  const workspaces = await import('../../core/workspaces');
  const repository = await import('../../infrastructure/db/repositories/execution/iterative');
  const { saveTaskBaseCommit } = await import('../../infrastructure/db/repositories/git/tasks');
  const execution = await import('../../core/execution');
  const { sessionMcpConfig, mcpRouter } = await import('../../api/mcp/server');
  agents.initSessions();

  const app = express();
  app.use(express.json());
  app.use('/mcp', mcpRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  process.env.PLANGENT_URL = `http://127.0.0.1:${(server.address() as { port: number }).port}`;
  host.configureSessionHost({ mcp: sessionMcpConfig });

  const mockAgentPath = path.resolve('server/tests/support/mock-iterative-acp-agent.mjs');
  const agent = await agents.createAgent({
    name: 'Iterative MCP mock agent',
    command: process.execPath,
    acp_command: process.execPath,
    acp_args: [mockAgentPath],
  });
  const project = projects.createProject({
    name: 'Iterative MCP e2e',
    repo_path: repo,
    default_agent_id: agent.id,
    git_settings: {
      base_branch: 'main',
      queue_agent_id: agent.id,
      orchestrator_agent_id: agent.id,
      review_agent_id: agent.id,
    },
  });

  const engine = execution.getIterativeEngine();
  const until = async (check: () => boolean, message = 'timed out', timeoutMs = 45_000) => {
    const deadline = Date.now() + timeoutMs;
    while (!check()) {
      if (Date.now() > deadline) {
        const sessions = agents.listSessions(project.id).map(session => ({
          role: session.role, status: session.status, reason: session.reason,
        }));
        throw new Error(`Timed out: ${message}; sessions=${JSON.stringify(sessions)}`);
      }
      await new Promise(resolve => setTimeout(resolve, 30));
    }
  };

  let fixtureSeq = 0;
  async function createFixture(mode: 'code' | 'report', options: {
    maxIterations?: number;
    maxFixAttempts?: number;
    maxNoProgress?: number;
    pauseAfterRecon?: boolean;
  } = {}) {
    const index = ++fixtureSeq;
    const task = tasks.createTask({ project_id: project.id, title: `Iterative MCP ${mode} fixture ${index}` });
    const workspace: Workspace = mode === 'code'
      ? await workspaces.createWorkspace(task.id, { branch: `feature/iterative-mcp-${index}`, base: 'main', mode: 'new' })
      : await workspaces.createReadonlyWorkspace(task.id, { baseRef: 'main' });
    saveTaskBaseCommit(task.id, baseSha, false);
    const now = new Date().toISOString();
    const run: IterativeRun = {
      id: `iterative-mcp-e2e-run-${index}`,
      taskId: task.id,
      projectId: project.id,
      goal: `ITERATIVE_MCP_E2E_GOAL_${mode.toUpperCase()}_${index}`,
      outputMode: mode,
      constraints: 'ITERATIVE_MCP_CONSTRAINTS_9F',
      extractedConstraints: '',
      checkCommands: [],
      baselineChecks: [],
      maxIterations: options.maxIterations ?? 6,
      maxFixAttempts: options.maxFixAttempts ?? 2,
      maxNoProgress: options.maxNoProgress ?? 5,
      pauseAfterRecon: options.pauseAfterRecon ?? false,
      status: 'idle',
      phase: 'reconnaissance',
      currentIteration: 0,
      noProgressCount: 0,
      pauseRequested: false,
      orchestratorSessionId: null,
      baseCommit: baseSha,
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
    };
    repository.createIterativeRun(run);
    return { task, workspace, run: repository.getIterativeRun(run.id)!, repoPath: workspace.path };
  }

  const sessionsOfTask = (taskId: string) => agents.listSessions(project.id).filter(session => session.task_id === taskId);
  const sessionById = (id: string) => agents.getSession(id);

  try {
    await t.test('code cycle: Phase 0 with pauseAfterRecon, stacking with in-session repair, branching alternative and final task-reviewer', async () => {
      const fixture = await createFixture('code', { pauseAfterRecon: true, maxIterations: 6, maxFixAttempts: 2 });
      await engine.start(fixture.run.id);

      await until(() => repository.getIterativeRun(fixture.run.id)?.phase === 'paused_recon', 'Phase 0 did not pause for confirmation');
      const paused = repository.getIterativeRun(fixture.run.id)!;
      assert.equal(paused.status, 'paused');
      assert.equal(paused.phase, 'paused_recon');
      assert.deepEqual(paused.directions.map(direction => ({ id: direction.id, status: direction.status })), [{ id: 'd1', status: 'pending' }]);
      assert.equal(paused.extractedConstraints, 'EXTRACTED_CONSTRAINTS_MCP_9F');
      assert.equal(paused.checkCommands.length, 2);
      assert.ok(paused.checkCommands.every(command => command.source === 'orchestrator'));
      assert.equal(paused.baselineChecks?.length, 2);
      assert.equal(paused.baselineChecks?.find(check => check.metrics)?.metrics?.ops, 100);
      assert.equal(fs.readFileSync(path.join(fixture.repoPath, 'app.txt'), 'utf8'), 'base\n');

      await engine.resume(fixture.run.id);
      await until(() => repository.getIterativeRun(fixture.run.id)?.status === 'finished', 'code cyclic run did not finish');

      const run = repository.getIterativeRun(fixture.run.id)!;
      assert.equal(run.phase, 'done');
      assert.equal(run.stopReason, 'Cycle complete');
      assert.equal(run.finalSummary, 'FINAL_SUMMARY_MCP_9F');
      assert.equal(run.finalReviewSummary, 'FINAL_REVIEW_SUMMARY_MCP_9F');
      assert.ok(run.finalReviewSessionId);
      assert.equal(run.iterations.length, 3);
      assert.deepEqual(run.iterations.map(iteration => iteration.status), ['accepted', 'accepted', 'alternative']);
      assert.deepEqual(run.iterations.map(iteration => iteration.focus), ['case:opt1', 'case:opt2', 'case:alt']);

      // Fresh executor sessions per external iteration, while the repair stays in the same second session.
      assert.equal(new Set(run.iterations.map(iteration => iteration.sessionId)).size, 3);
      const executorSessions = sessionsOfTask(fixture.task.id).filter(session => session.role === 'iterative-executor');
      assert.equal(executorSessions.length, 3, 'each external iteration gets a fresh executor session');
      const secondIteration = run.iterations[1];
      assert.equal(secondIteration.fixAttempts, 1);
      assert.equal(secondIteration.effectImproved, true);
      assert.ok(secondIteration.checks.length > 0);
      assert.ok(secondIteration.checks.every(check => check.passed));
      assert.ok(secondIteration.checks.some(check => check.metrics?.ops === 190));
      const secondSession = sessionById(secondIteration.sessionId!);
      assert.equal(secondSession.role, 'iterative-executor');
      assert.equal(secondSession.policy, 'allow-edits');
      assert.deepEqual((secondSession.metadata.folder_scope as { writable: string[] }).writable, [fixture.repoPath]);
      assert.equal(secondSession.metadata.workspace_id, fixture.workspace.id);
      assert.deepEqual(secondSession.metadata.folder_scope, {
        root: fixture.repoPath,
        writable: [fixture.repoPath],
        readOnly: [],
        restrictWrites: true,
      });

      const alternative = run.iterations[2];
      assert.equal(alternative.altRef, `refs/plangent/iterative/${fixture.task.id}/alt-3`);
      assert.ok(alternative.resultSha);
      assert.equal(alternative.pros, 'Less heap memory');
      assert.equal(alternative.cons, 'Extra cache invalidation');
      assert.equal(alternative.decisionReason, 'Viable alternative from branching');
      assert.ok(alternative.effectSummary?.includes('выигрыш подтверждён'));

      // The active branch stands exactly on the best accepted checkpoint (#2), with #3 kept as an alternative ref.
      assert.equal(run.activeCheckpointSha, secondIteration.resultSha);
      assert.equal(git(fixture.repoPath, 'rev-parse', 'HEAD'), secondIteration.resultSha);
      assert.equal(fs.readFileSync(path.join(fixture.repoPath, 'app.txt'), 'utf8'), 'two-fixed\n');
      assert.equal(fs.readFileSync(path.join(fixture.repoPath, 'value.txt'), 'utf8'), '190\n');
      assert.equal(fs.existsSync(path.join(fixture.repoPath, 'fail.flag')), false);
      assert.equal(git(fixture.repoPath, 'show', `${alternative.altRef}:app.txt`), 'alt');

      // One read-only orchestrator chat for the whole run.
      const orchestratorSessions = sessionsOfTask(fixture.task.id).filter(session => session.role === 'iterative-orchestrator');
      assert.equal(orchestratorSessions.length, 1);
      assert.equal(orchestratorSessions[0].id, run.orchestratorSessionId);
      assert.equal(orchestratorSessions[0].policy, 'read-only');
      assert.equal(orchestratorSessions[0].metadata.iterative_run_id, run.id);

      // The final Level 2 task-reviewer really ran through launchTaskReview and submitted its summary via MCP.
      const reviewerSessions = sessionsOfTask(fixture.task.id).filter(session => session.role === 'task-reviewer');
      assert.equal(reviewerSessions.length, 1);
      assert.equal(reviewerSessions[0].id, run.finalReviewSessionId);
      assert.equal(reviewerSessions[0].policy, 'read-only');
      assert.equal(reviewerSessions[0].status, 'complete');

      // Check commands stay frozen through iterations and repair, and no executor prompt leaks test source.
      assert.equal(run.checkCommands.length, 2);
      assert.deepEqual(run.checkCommands.map(command => command.command), ['node bench.cjs', 'node check.cjs']);
      for (const session of sessionsOfTask(fixture.task.id)) {
        const historyText = JSON.stringify(agents.history(session.id));
        if (session.role === 'iterative-executor' || session.role === 'iterative-consolidator') {
          assert.ok(!historyText.includes('SECRET_TEST_SOURCE_MARKER_MCP_9F'), `executor session prompt leaked test source (${session.id})`);
        }
      }
    });

    await t.test('report cycle: read-only scopes, findings collection, consolidation counting toward maxIterations and .md materialization', async () => {
      const fixture = await createFixture('report', { maxIterations: 2, maxFixAttempts: 2, maxNoProgress: 5 });
      await engine.start(fixture.run.id);
      await until(() => repository.getIterativeRun(fixture.run.id)?.status === 'finished', 'report cycle did not finish');

      const run = repository.getIterativeRun(fixture.run.id)!;
      assert.equal(run.phase, 'done');
      assert.equal(run.stopReason, 'completed');
      assert.equal(run.maxIterations, 2);
      assert.equal(run.iterations.length, 2, 'consolidation consumes one maxIterations unit');
      assert.equal(run.currentIteration, 2);
      assert.deepEqual(run.iterations.map(iteration => iteration.kind), ['execute', 'consolidate']);
      assert.deepEqual(run.iterations.map(iteration => iteration.status), ['accepted', 'accepted']);
      assert.deepEqual(run.checkCommands, []);
      assert.deepEqual(run.baselineChecks ?? [], []);

      const reportPath = path.join(repo, '.plangent', fixture.task.key, 'iterative-report.md');
      assert.ok(fs.existsSync(reportPath), 'report artifact must be materialized');
      const markdown = fs.readFileSync(reportPath, 'utf8');
      assert.ok(markdown.includes('Consolidated parser and error handling audit.'));
      assert.ok(markdown.includes('```mermaid'));
      assert.ok(markdown.includes('flowchart TD'));
      assert.ok(markdown.includes('Parser loses trailing tokens'));
      assert.ok(markdown.includes('Error path shadows the original cause'));
      assert.ok(markdown.includes('Error paths'));
      assert.ok(markdown.includes('Config loader'));
      assert.ok(!markdown.includes('SECRET_TEST_SOURCE_MARKER_MCP_9F'));

      assert.equal(run.finalSummary, '# Audit report\n\nConsolidated parser and error handling audit.\n\n```mermaid\nflowchart TD\n  Parser["Parser"] --> Report["Report"]\n```');
      assert.equal(run.findings.length, 2);
      assert.deepEqual(run.findings.map(finding => finding.id).sort(), ['finding-1', 'finding-2']);
      assert.ok(run.findings.every(finding => finding.status === 'open'));
      assert.equal(run.checkedAreas.length, 2);
      assert.deepEqual(run.checkedAreas.map(area => area.area).sort(), ['Config loader', 'Error paths']);

      const sessions = sessionsOfTask(fixture.task.id);
      const orchestrator = sessions.find(session => session.role === 'iterative-orchestrator')!;
      assert.equal(orchestrator.policy, 'read-only');
      assert.deepEqual(orchestrator.metadata.folder_scope, {
        root: fixture.repoPath,
        writable: [],
        readOnly: [fixture.repoPath],
        restrictWrites: true,
      });
      const executorSession = sessionById(run.iterations[0].sessionId!);
      const consolidatorSession = sessionById(run.iterations[1].sessionId!);
      assert.equal(executorSession.role, 'iterative-executor');
      assert.equal(consolidatorSession.role, 'iterative-consolidator');
      const consolidatorHistory = JSON.stringify(agents.history(consolidatorSession.id));
      assert.ok(consolidatorHistory.includes('finding-1'), 'consolidator receives accumulated finding ids');
      assert.ok(consolidatorHistory.includes('Parser loses trailing tokens'), 'consolidator receives accumulated finding text');
      assert.ok(consolidatorHistory.includes('area-1'), 'consolidator receives accumulated checked area ids');
      assert.ok(consolidatorHistory.includes('Error paths'), 'consolidator receives accumulated checked areas');
      for (const session of [executorSession, consolidatorSession]) {
        assert.equal(session.policy, 'read-only');
        assert.deepEqual(session.metadata.folder_scope as Record<string, unknown>, {
          root: fixture.repoPath,
          writable: [],
          readOnly: [fixture.repoPath],
          restrictWrites: true,
        });
        assert.equal(session.metadata.iterative_run_id, run.id);
        assert.equal(session.metadata.workspace_id, fixture.workspace.id);
      }
      assert.equal(fixture.workspace.mode, 'readonly');
      assert.equal(fixture.workspace.branch, '');
      assert.equal(git(repo, 'branch', '--list', 'feature/iterative-mcp-2'), '');
      assert.equal(fs.readFileSync(path.join(fixture.repoPath, 'app.txt'), 'utf8'), 'base\n');
      assert.equal(git(fixture.repoPath, 'rev-parse', 'HEAD'), baseSha);
    });
  } finally {
    await agents.shutdownSessions().catch(() => {});
    await new Promise<void>(resolve => server.close(() => resolve()));
    closeDb();
    fs.rmSync(temporary, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
});
