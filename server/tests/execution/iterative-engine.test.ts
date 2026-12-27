import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import type {
  Agent,
  AgentSession,
  IterativeCheckCommand,
  IterativeCheckResult,
  IterativeFinding,
  IterativeRun,
  OrchestratorQueueSession,
  TaskQueue,
} from '@contracts';
import type { IterativeSessionCreateInput, IterativeSessionDriver } from '../../core/execution/iterative/runner';

type CheckRunner = typeof import('../../core/execution/iterative/checks').AutoCheckRunner;

const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-iterative-engine-'));
process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');

class FakeDriver implements IterativeSessionDriver {
  sessions = new Map<string, AgentSession>();
  prompts: { sessionId: string; text: string }[] = [];
  handlers: Array<(session: AgentSession, text: string) => void | Promise<void>> = [];
  listeners = new Map<string, Set<(id: string, reason?: string) => void>>();
  private seq = 0;

  createSession(input: IterativeSessionCreateInput): AgentSession {
    const now = new Date().toISOString();
    const session: AgentSession = {
      id: `fake-${++this.seq}`,
      project_id: input.project_id,
      task_id: input.task_id ?? null,
      step_ids: [],
      role: input.role,
      agent_id: input.agent_id,
      model: input.model ?? '',
      acp_session_id: null,
      title: input.title ?? '',
      status: 'ready',
      reason: '',
      policy: input.policy,
      metadata: input.metadata ?? {},
      created_at: now,
      updated_at: now,
    };
    this.sessions.set(session.id, session);
    return session;
  }

  getSession(id: string): AgentSession {
    const session = this.sessions.get(id);
    if (!session) throw new Error('session not found');
    return session;
  }

  updateSession(id: string, patch: Partial<AgentSession>): AgentSession {
    const session = this.getSession(id);
    Object.assign(session, patch);
    return session;
  }

  async runPrompt(sessionId: string, text: string, options: { signal?: AbortSignal } = {}): Promise<void> {
    const session = this.getSession(sessionId);
    this.prompts.push({ sessionId, text });
    if (options.signal?.aborted) {
      const error = new Error('cancelled');
      error.name = 'AbortError';
      throw error;
    }
    for (const handler of [...this.handlers]) await handler(session, text);
    if (options.signal?.aborted) {
      const error = new Error('cancelled');
      error.name = 'AbortError';
      throw error;
    }
    this.emit('turn_end', sessionId);
  }

  async cancelSession(): Promise<void> { /* fake turns are synchronous */ }

  onSessionEvent(event: 'turn_end' | 'error-state', listener: (sessionId: string, reason?: string) => void): () => void {
    let set = this.listeners.get(event);
    if (!set) {
      set = new Set();
      this.listeners.set(event, set);
    }
    set.add(listener);
    return () => { set!.delete(listener); };
  }

  emit(event: 'turn_end' | 'error-state', id: string, reason?: string): void {
    for (const listener of [...(this.listeners.get(event) ?? [])]) listener(id, reason);
  }
}

function git(cwd: string, ...args: string[]): string {
  return execFileSync('git', ['-c', 'core.autocrlf=false', ...args], {
    cwd,
    encoding: 'utf8',
    windowsHide: true,
    stdio: 'pipe',
  }).trim();
}

function promptFocus(text: string): string {
  const match = /Фокус:\n([^\n]+)/.exec(text);
  return match?.[1]?.trim() ?? '';
}

function writeWorkspaceFiles(root: string, files: { app?: string; value?: string; fail?: boolean; untracked?: string }): void {
  if (files.app !== undefined) fs.writeFileSync(path.join(root, 'app.txt'), files.app);
  if (files.value !== undefined) fs.writeFileSync(path.join(root, 'value.txt'), files.value);
  if (files.fail === true) fs.writeFileSync(path.join(root, 'fail.flag'), 'fail');
  if (files.fail === false) fs.rmSync(path.join(root, 'fail.flag'), { force: true });
  if (files.untracked !== undefined) fs.writeFileSync(path.join(root, 'dirty-untracked.txt'), files.untracked);
}

test('iterative engine: orchestrator, runner and state machine through public commands', async t => {
  await import('../../core-services');
  const { closeDb } = await import('../../infrastructure/db/schema');
  const { initializeAgentPresets } = await import('../../core/settings');
  const agents = await import('../../core/agents');
  const projects = await import('../../core/projects');
  const tasks = await import('../../core/tasks');
  const workspaces = await import('../../core/workspaces');
  const repository = await import('../../infrastructure/db/repositories/execution/iterative');
  const { saveTaskBaseCommit } = await import('../../infrastructure/db/repositories/git/tasks');
  const { IterativeEngine } = await import('../../core/execution/iterative/engine');
  const { initIterativeRuns } = await import('../../core/execution');
  const { onBroadcast } = await import('../../core/shared');
  const { AutoCheckRunner } = await import('../../core/execution/iterative/checks');

  initializeAgentPresets();
  agents.initSessions();

  const repo = path.join(temporary, 'repo');
  fs.mkdirSync(path.join(repo, 'tests'), { recursive: true });
  git(repo, 'init', '-b', 'main');
  git(repo, 'config', 'user.name', 'Iterative Test');
  git(repo, 'config', 'user.email', 'iterative@example.invalid');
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
    '// SECRET_TEST_SOURCE_MARKER_9F',
    "test('boundary input', () => { expect(true).toBe(true); });",
  ].join('\n') + '\n');
  git(repo, 'add', '-A');
  git(repo, 'commit', '-q', '-m', 'base fixture');
  const baseSha = git(repo, 'rev-parse', 'HEAD');
  const remote = path.join(temporary, 'remote.git');
  git(temporary, 'init', '--bare', remote);
  git(repo, 'remote', 'add', 'origin', remote);
  git(repo, 'push', '-u', 'origin', 'main');

  const agent = await agents.createAgent({
    name: 'Iterative fake agent',
    command: process.execPath,
    acp_command: process.execPath,
    acp_args: [],
  });
  const project = projects.createProject({
    name: 'Iterative engine fixture',
    repo_path: repo,
    default_agent_id: agent.id,
    git_settings: { base_branch: 'main' },
  });

  let fixtureSeq = 0;
  async function createFixture(mode: 'code' | 'report', options: {
    checks?: IterativeCheckCommand[];
    maxIterations?: number;
    maxFixAttempts?: number;
    maxNoProgress?: number;
    pauseAfterRecon?: boolean;
  } = {}) {
    const index = ++fixtureSeq;
    const task = tasks.createTask({ project_id: project.id, title: `Iterative fixture ${index}` });
    const workspace = mode === 'code'
      ? await workspaces.createWorkspace(task.id, { branch: `feature/iterative-${index}`, base: 'main', mode: 'new' })
      : await workspaces.createReadonlyWorkspace(task.id, { baseRef: 'main' });
    saveTaskBaseCommit(task.id, baseSha, false);
    const run: IterativeRun = {
      id: `run-${index}`,
      taskId: task.id,
      projectId: project.id,
      goal: `GOAL_${index}_9F`,
      outputMode: mode,
      constraints: 'CONSTRAINTS_9F',
      extractedConstraints: '',
      checkCommands: options.checks ?? [],
      baselineChecks: [],
      maxIterations: options.maxIterations ?? 10,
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
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    };
    repository.createIterativeRun(run);
    return { task, workspace, run, repoPath: workspace.path };
  }

  function createEngine(driver: FakeDriver, options: {
    projectCommands?: string[] | IterativeCheckCommand[] | ((context: { run: IterativeRun; repoPath: string }) => string[] | Promise<string[]>);
    checks?: CheckRunner;
    reviewPending?: boolean;
    reviewHead?: { value: string };
    reviewCalls?: { queue: TaskQueue; item: OrchestratorQueueSession; agent: Agent; independent?: boolean }[];
    reviewSummary?: string;
  } = {}) {
    const reviewCalls = options.reviewCalls ?? [];
    let workspaceForReview: { path: string } | null = null;
    const review = {
      async launchTaskReview(
        queue: TaskQueue,
        item: OrchestratorQueueSession,
        reviewAgent: Agent,
        _save: () => void,
        independent?: boolean,
      ) {
        reviewCalls.push({ queue, item, agent: reviewAgent, independent });
        if (options.reviewHead && workspaceForReview) options.reviewHead.value = git(workspaceForReview.path, 'rev-parse', 'HEAD');
        const session = driver.createSession({
          project_id: queue.projectId,
          task_id: queue.taskId,
          agent_id: reviewAgent.id,
          role: 'task-reviewer',
          policy: 'read-only',
          title: 'final review',
        });
        if (options.reviewPending) {
          session.status = 'thinking';
          session.reason = '';
        } else {
          session.status = 'complete';
          session.reason = options.reviewSummary ?? 'FINAL_REVIEW_SUMMARY_9F';
        }
        item.sessionId = session.id;
      },
    };
    const engine = new IterativeEngine({
      driver,
      review,
      ...(options.checks ? { checks: options.checks } : {}),
      ...(options.projectCommands !== undefined ? { projectCommands: options.projectCommands } : {}),
    });
    return {
      engine,
      reviewCalls,
      setReviewWorkspace(workspace: { path: string }) { workspaceForReview = workspace; },
    };
  }

  function installCodeHandler(driver: FakeDriver, root: string): void {
    driver.handlers.push((session, text) => {
      if (session.role !== 'iterative-executor' && session.role !== 'iterative-consolidator') return;
      const focus = promptFocus(text);
      const repair = text.includes('Внутренний ремонт');
      if (focus === 'case:opt1') writeWorkspaceFiles(root, { app: 'one\n', value: '150\n', fail: false });
      else if (focus === 'case:opt2') {
        if (!repair) writeWorkspaceFiles(root, { app: 'two\n', value: '200\n', fail: true });
        else writeWorkspaceFiles(root, { app: 'two-fixed\n', value: '190\n', fail: false });
      } else if (focus === 'case:loss') {
        if (!repair) writeWorkspaceFiles(root, { app: 'loss\n', value: '200\n', fail: true });
        else writeWorkspaceFiles(root, { app: 'loss-fixed\n', value: '95\n', fail: false });
      } else if (focus === 'case:alt') writeWorkspaceFiles(root, { app: 'alt\n', value: '140\n', fail: false });
      else if (focus === 'case:revert') writeWorkspaceFiles(root, { app: 'bad\n', value: '140\n', fail: false });
      else if (focus === 'case:one') writeWorkspaceFiles(root, { app: 'one\n', value: '150\n', fail: false });
      else if (focus === 'case:dead') writeWorkspaceFiles(root, { app: 'dead\n', value: '130\n', fail: false });
      else if (focus === 'case:active') writeWorkspaceFiles(root, { app: 'dirty-active\n', value: '180\n', fail: false });
      else if (focus === 'case:dirty-untracked') writeWorkspaceFiles(root, { app: 'dirty-active\n', value: '180\n', fail: false, untracked: 'dirty\n' });
    });
  }

  try {
    await t.test('check command priority developer > project > orchestrator and freeze', async () => {
      const devChecks: IterativeCheckCommand[] = [{
        id: 'dev-bench', label: 'developer benchmark', command: 'node bench.cjs',
        kind: 'benchmark', heavy: true, source: 'developer',
      }];
      const devFixture = await createFixture('code', { checks: devChecks });
      const devDriver = new FakeDriver();
      const devProjectCommands: string[] = [];
      const dev = createEngine(devDriver, { projectCommands: devProjectCommands });
      await dev.engine.start(devFixture.run.id);
      const afterDevRecon = await dev.engine.submitRecon(devFixture.run.id, {
        directions: [{ id: 'd1', title: 'Direction one', scope: 'app' }],
        extractedConstraints: 'EXTRACTED_CONSTRAINTS_9F',
        checkCommands: ['node check.cjs'],
      });
      assert.equal(afterDevRecon.phase, 'planning');
      assert.deepEqual(afterDevRecon.checkCommands.map(command => command.id), ['dev-bench']);
      assert.equal(afterDevRecon.checkCommands[0].source, 'developer');
      assert.equal(afterDevRecon.baselineChecks?.length, 1);
      assert.equal(afterDevRecon.baselineChecks?.[0].passed, true);
      assert.deepEqual(afterDevRecon.baselineChecks?.[0].metrics, { ops: 100 });

      const projectFixture = await createFixture('code');
      const projectDriver = new FakeDriver();
      let projectCalls = 0;
      const projectEngine = createEngine(projectDriver, {
        projectCommands: () => {
          projectCalls += 1;
          return ['node bench.cjs', 'node check.cjs'];
        },
      });
      await projectEngine.engine.start(projectFixture.run.id);
      const afterProjectRecon = await projectEngine.engine.submitRecon(projectFixture.run.id, {
        directions: [{ id: 'd1', title: 'Direction one', scope: 'app' }],
        checkCommands: ['node check.cjs'],
      });
      assert.equal(projectCalls, 1);
      assert.equal(afterProjectRecon.checkCommands.length, 2);
      assert.ok(afterProjectRecon.checkCommands.every(command => command.source === 'project'));
      assert.deepEqual(afterProjectRecon.checkCommands.map(command => command.command), ['node bench.cjs', 'node check.cjs']);

      const orchFixture = await createFixture('code');
      const orchDriver = new FakeDriver();
      const orchEngine = createEngine(orchDriver, { projectCommands: [] });
      await orchEngine.engine.start(orchFixture.run.id);
      const afterOrchRecon = await orchEngine.engine.submitRecon(orchFixture.run.id, {
        directions: [{ id: 'd1', title: 'Direction one', scope: 'app' }],
        checkCommands: ['node bench.cjs', 'node check.cjs'],
      });
      assert.equal(afterOrchRecon.checkCommands.length, 2);
      assert.ok(afterOrchRecon.checkCommands.every(command => command.source === 'orchestrator'));

      await dev.engine.stop(devFixture.run.id, { finalize: false });
      await projectEngine.engine.stop(projectFixture.run.id, { finalize: false });
      await orchEngine.engine.stop(orchFixture.run.id, { finalize: false });
    });

    await t.test('code loop: baseline, stacking with repair in one session, auto-revert, branching alternative/revert and single review', async () => {
      const fixture = await createFixture('code');
      const driver = new FakeDriver();
      installCodeHandler(driver, fixture.repoPath);
      let projectCommandCalls = 0;
      const reviewHead = { value: '' };
      const reviewCalls: { queue: TaskQueue; item: OrchestratorQueueSession; agent: Agent; independent?: boolean }[] = [];
      const { engine, setReviewWorkspace, reviewCalls: calls } = createEngine(driver, {
        projectCommands: () => {
          projectCommandCalls += 1;
          return ['node bench.cjs', 'node check.cjs'];
        },
        reviewHead,
        reviewCalls,
      });
      setReviewWorkspace(fixture.workspace);

      await engine.start(fixture.run.id);
      const orchestratorSessionId = (await engine.getRun(fixture.run.id))!.orchestratorSessionId;
      assert.ok(orchestratorSessionId);
      const orchestratorSession = driver.getSession(orchestratorSessionId!);
      assert.equal(orchestratorSession.role, 'iterative-orchestrator');
      assert.equal(orchestratorSession.policy, 'read-only');

      const afterRecon = await engine.submitRecon(fixture.run.id, {
        directions: [{ id: 'd1', title: 'Speed up app', scope: 'app', lens: 'latency' }],
        extractedConstraints: 'EXTRACTED_CONSTRAINTS_9F',
        checkCommands: ['node check.cjs'],
      });
      assert.equal(afterRecon.phase, 'planning');
      assert.equal(projectCommandCalls, 1);
      assert.equal(afterRecon.checkCommands.length, 2);
      assert.ok(afterRecon.checkCommands.every(command => command.source === 'project'));
      const frozenCommands = JSON.stringify(afterRecon.checkCommands);
      assert.equal(afterRecon.baselineChecks?.length, 2);
      assert.equal(afterRecon.baselineChecks?.find(check => check.summary.includes('passed'))?.passed, true);

      // Iteration #1: stacking accept.
      let run = await engine.dispatchIteration(fixture.run.id, {
        kind: 'execute', focus: 'case:opt1', lens: 'latency', directionId: 'd1', strategy: 'stacking',
      });
      let firstIteration = run.iterations[0];
      assert.equal(run.phase, 'executing');
      assert.equal(firstIteration.status, 'running');
      assert.ok(firstIteration.sessionId);
      const firstSession = driver.getSession(firstIteration.sessionId!);
      assert.equal(firstSession.role, 'iterative-executor');
      assert.equal(firstSession.policy, 'allow-edits');
      assert.deepEqual(
        (firstSession.metadata.folder_scope as { writable: string[] }).writable,
        [fixture.repoPath],
      );
      run = await engine.reportIteration(fixture.run.id, firstIteration.id, {
        summary: 'Iteration one: faster path',
        tradeOffs: 'none',
        coveredIndex: ['COVERED_INDEX_AUTH_9F', 'EDGE_CASES_9F'],
      });
      firstIteration = run.iterations[0];
      assert.equal(run.phase, 'deciding');
      assert.equal(firstIteration.status, 'deciding');
      assert.equal(firstIteration.effectImproved, true);
      assert.ok(firstIteration.effectSummary?.includes('выигрыш подтверждён'));
      assert.equal(firstIteration.sanityWarnings?.length, 0);
      assert.equal(JSON.stringify(run.checkCommands), frozenCommands);
      run = await engine.recordDecision(fixture.run.id, {
        iterationId: firstIteration.id,
        decision: 'accept',
        reason: 'Confirmed improvement',
        directionStatus: 'in_progress',
      });
      const sha1 = run.activeCheckpointSha!;
      assert.ok(sha1);
      assert.equal(run.phase, 'planning');
      assert.equal(run.iterations[0].status, 'accepted');
      assert.equal(run.iterations[0].resultSha, sha1);
      assert.equal(run.directions[0].status, 'in_progress');
      assert.equal(git(fixture.repoPath, 'rev-parse', 'HEAD'), sha1);
      assert.equal(fs.readFileSync(path.join(fixture.repoPath, 'app.txt'), 'utf8'), 'one\n');

      // Iteration #2: benefit + broken tests -> repair in the SAME executor session.
      run = await engine.dispatchIteration(fixture.run.id, {
        kind: 'execute', focus: 'case:opt2', directionId: 'd1', strategy: 'stacking',
      });
      const secondIteration = run.iterations[1];
      assert.equal(secondIteration.baseSha, sha1);
      assert.equal(run.phase, 'executing');
      const secondSessionId = secondIteration.sessionId!;
      run = await engine.reportIteration(fixture.run.id, secondIteration.id, {
        summary: 'Iteration two: batch path',
        tradeOffs: 'more memory',
        coveredIndex: ['COVERED_INDEX_BATCH_9F'],
      });
      const repairedIteration = run.iterations[1];
      assert.equal(repairedIteration.fixAttempts, 1);
      assert.equal(repairedIteration.status, 'deciding');
      assert.equal(run.phase, 'deciding');
      assert.equal(repairedIteration.effectImproved, true);
      assert.ok(repairedIteration.checks.every(check => check.passed));
      const repairPrompt = driver.prompts.find(prompt => prompt.sessionId === secondSessionId && prompt.text.includes('Внутренний ремонт'));
      assert.ok(repairPrompt, 'repair prompt must be sent');
      const secondSessionPrompts = driver.prompts.filter(prompt => prompt.sessionId === secondSessionId);
      assert.equal(secondSessionPrompts.length, 2, 'initial turn and repair turn share one executor session');
      assert.equal(run.iterations[1].sessionId, secondSessionId);
      assert.equal(projectCommandCalls, 1, 'project check discovery is not repeated');
      assert.equal(JSON.stringify(run.checkCommands), frozenCommands);
      assert.equal(fs.readFileSync(path.join(fixture.repoPath, 'value.txt'), 'utf8'), '190\n');
      run = await engine.recordDecision(fixture.run.id, {
        iterationId: secondIteration.id,
        decision: 'accept',
        reason: 'Repair kept the gain',
      });
      const sha2 = run.activeCheckpointSha!;
      assert.notEqual(sha2, sha1);
      assert.equal(git(fixture.repoPath, 'rev-parse', 'HEAD'), sha2);
      assert.equal(git(fixture.repoPath, 'rev-parse', 'HEAD~1'), sha1);

      // Iteration #3: gain disappears after repair -> immediate auto-revert to #2.
      run = await engine.dispatchIteration(fixture.run.id, {
        kind: 'execute', focus: 'case:loss', directionId: 'd1', strategy: 'stacking',
      });
      const lossIteration = run.iterations[2];
      run = await engine.reportIteration(fixture.run.id, lossIteration.id, { summary: 'Iteration three: cache' });
      const lossAfter = run.iterations[2];
      assert.equal(lossAfter.status, 'reverted');
      assert.equal(lossAfter.fixAttempts, 1);
      assert.equal(lossAfter.resultSha, null);
      assert.match(lossAfter.decisionReason ?? '', /Эффект отсутствует/);
      assert.equal(run.phase, 'planning');
      assert.equal(run.activeCheckpointSha, sha2);
      assert.equal(run.noProgressCount, 1);
      assert.equal(git(fixture.repoPath, 'rev-parse', 'HEAD'), sha2);
      assert.equal(fs.readFileSync(path.join(fixture.repoPath, 'app.txt'), 'utf8'), 'two-fixed\n');
      assert.equal(fs.readFileSync(path.join(fixture.repoPath, 'value.txt'), 'utf8'), '190\n');
      assert.equal(fs.existsSync(path.join(fixture.repoPath, 'fail.flag')), false);
      assert.equal(JSON.stringify(run.checkCommands), frozenCommands);

      // Iteration #4: branching from baseCommit saved as an alternative, then reverted to the active checkpoint.
      run = await engine.dispatchIteration(fixture.run.id, {
        kind: 'execute', focus: 'case:alt', strategy: 'branching',
      });
      const altIteration = run.iterations[3];
      assert.equal(altIteration.baseSha, baseSha);
      assert.equal(git(fixture.repoPath, 'rev-parse', 'HEAD'), baseSha);
      run = await engine.reportIteration(fixture.run.id, altIteration.id, {
        summary: 'Alternative index idea',
        tradeOffs: 'Index maintenance cost',
      });
      assert.equal(run.phase, 'deciding');
      run = await engine.recordDecision(fixture.run.id, {
        iterationId: altIteration.id,
        decision: 'alternative',
        reason: 'Viable alternative: index approach',
        pros: 'Fast reads',
        cons: 'Extra index maintenance',
      });
      const altAfter = run.iterations[3];
      assert.equal(altAfter.status, 'alternative');
      assert.equal(altAfter.altRef, `refs/plangent/iterative/${fixture.task.id}/alt-4`);
      assert.equal(altAfter.pros, 'Fast reads');
      assert.equal(altAfter.cons, 'Extra index maintenance');
      assert.equal(altAfter.decisionReason, 'Viable alternative: index approach');
      assert.ok(altAfter.effectSummary?.includes('выигрыш подтверждён'));
      assert.equal(run.activeCheckpointSha, sha2);
      assert.equal(git(fixture.repoPath, 'rev-parse', 'HEAD'), sha2);
      assert.equal(fs.readFileSync(path.join(fixture.repoPath, 'app.txt'), 'utf8'), 'two-fixed\n');
      assert.equal(git(fixture.repoPath, 'show', `${altAfter.altRef}:app.txt`), 'alt');

      // Iteration #5: explicit revert decision also restores the active checkpoint.
      run = await engine.dispatchIteration(fixture.run.id, {
        kind: 'execute', focus: 'case:revert', strategy: 'branching',
      });
      const revertIteration = run.iterations[4];
      run = await engine.reportIteration(fixture.run.id, revertIteration.id, { summary: 'Risky rewrite' });
      assert.equal(run.phase, 'deciding');
      run = await engine.recordDecision(fixture.run.id, {
        iterationId: revertIteration.id,
        decision: 'revert',
        reason: 'Worse code quality',
      });
      assert.equal(run.iterations[4].status, 'reverted');
      assert.equal(run.activeCheckpointSha, sha2);
      assert.equal(git(fixture.repoPath, 'rev-parse', 'HEAD'), sha2);
      assert.equal(fs.readFileSync(path.join(fixture.repoPath, 'app.txt'), 'utf8'), 'two-fixed\n');

      // Finish: reviewer starts exactly once with HEAD exactly at activeCheckpointSha.
      run = await engine.finishRun(fixture.run.id, {
        reason: 'Cycle complete',
        finalSummary: 'FINAL_SUMMARY_9F',
      });
      assert.equal(calls.length, 1, 'final task-reviewer launched exactly once');
      assert.equal(calls[0].queue.status, 'running');
      assert.equal(calls[0].item.kind, 'review');
      assert.equal(calls[0].independent, true);
      assert.equal(reviewHead.value, sha2);
      assert.equal(run.status, 'finished');
      assert.equal(run.phase, 'done');
      assert.equal(run.stopReason, 'Cycle complete');
      assert.equal(run.finalSummary, 'FINAL_SUMMARY_9F');
      assert.ok(run.finalReviewSessionId);
      assert.equal(run.finalReviewSummary, 'FINAL_REVIEW_SUMMARY_9F');
      assert.equal(run.finalReviewSessionId, calls[0].item.sessionId);
      const repeatedFinish = await engine.finishRun(fixture.run.id, { reason: 'Again' });
      assert.equal(repeatedFinish.status, 'finished');
      assert.equal(calls.length, 1, 'repeat finish must not launch a second reviewer');

      // Switching alternatives through the public engine method preserves both directions of the switch.
      run = await engine.switchAlternative(fixture.run.id, altIteration.id);
      assert.equal(run.iterations[3].status, 'accepted');
      assert.equal(run.iterations[1].status, 'alternative');
      assert.equal(run.iterations[1].altRef, `refs/plangent/iterative/${fixture.task.id}/alt-2`);
      assert.equal(run.activeCheckpointSha, altAfter.resultSha);
      assert.equal(git(fixture.repoPath, 'rev-parse', 'HEAD'), altAfter.resultSha);
      assert.equal(fs.readFileSync(path.join(fixture.repoPath, 'app.txt'), 'utf8'), 'alt\n');
      run = await engine.switchAlternative(fixture.run.id, secondIteration.id);
      assert.equal(run.iterations[1].status, 'accepted');
      assert.equal(run.iterations[3].status, 'alternative');
      assert.equal(run.activeCheckpointSha, sha2);
      assert.equal(git(fixture.repoPath, 'rev-parse', 'HEAD'), sha2);
      assert.equal(fs.readFileSync(path.join(fixture.repoPath, 'app.txt'), 'utf8'), 'two-fixed\n');
    });

    await t.test('prompt of a fresh second executor contains constraints, coveredIndex, dead-end ledger and negative constraints without test source', async () => {
      const fixture = await createFixture('code');
      const driver = new FakeDriver();
      installCodeHandler(driver, fixture.repoPath);
      const { engine } = createEngine(driver, { projectCommands: [] });
      await engine.start(fixture.run.id);
      await engine.submitRecon(fixture.run.id, {
        directions: [{ id: 'd1', title: 'Audit direction', scope: 'app' }],
        extractedConstraints: 'EXTRACTED_CONSTRAINT_KEEP_API_9F',
        checkCommands: ['node bench.cjs', 'node check.cjs'],
      });

      let run = await engine.dispatchIteration(fixture.run.id, { focus: 'case:one', directionId: 'd1' });
      const firstSessionId = run.iterations[0].sessionId!;
      run = await engine.reportIteration(fixture.run.id, run.iterations[0].id, {
        summary: 'Added auth boundary checks',
        coveredIndex: ['COVERED_INDEX_AUTH_9F', 'EDGE_CASES_9F'],
      });
      run = await engine.recordDecision(fixture.run.id, {
        iterationId: run.iterations[0].id, decision: 'accept', reason: 'Accepted first direction',
      });

      run = await engine.dispatchIteration(fixture.run.id, { focus: 'case:dead', directionId: 'd1' });
      run = await engine.reportIteration(fixture.run.id, run.iterations[1].id, {
        summary: 'In-memory cache hypothesis',
        coveredIndex: ['COVERED_INDEX_CACHE_9F'],
      });
      run = await engine.recordDecision(fixture.run.id, {
        iterationId: run.iterations[1].id,
        decision: 'revert',
        reason: 'DEAD_END_REASON_CACHE_9F',
      });
      assert.equal(run.phase, 'planning');

      run = await engine.dispatchIteration(fixture.run.id, {
        focus: 'case:next',
        directionId: 'd1',
        negativeConstraints: ['NEGATIVE_CONSTRAINT_INMEMORY_9F'],
      });
      const thirdIteration = run.iterations[2];
      assert.notEqual(thirdIteration.sessionId, firstSessionId, 'every external iteration gets a fresh session');
      const thirdSession = driver.getSession(thirdIteration.sessionId!);
      assert.equal(thirdSession.role, 'iterative-executor');
      assert.equal(thirdSession.policy, 'allow-edits');
      const prompt = driver.prompts.find(entry => entry.sessionId === thirdIteration.sessionId && !entry.text.includes('Внутренний ремонт'))?.text ?? '';
      assert.ok(prompt.includes('EXTRACTED_CONSTRAINT_KEEP_API_9F'));
      assert.ok(prompt.includes('COVERED_INDEX_AUTH_9F'));
      assert.ok(prompt.includes('EDGE_CASES_9F'));
      assert.ok(prompt.includes('DEAD_END_REASON_CACHE_9F'));
      assert.ok(prompt.includes('In-memory cache hypothesis'));
      assert.ok(prompt.includes('NEGATIVE_CONSTRAINT_INMEMORY_9F'));
      assert.ok(!prompt.includes('COVERED_INDEX_CACHE_9F'), 'coveredIndex comes only from accepted iterations');
      assert.ok(!prompt.includes('SECRET_TEST_SOURCE_MARKER_9F'), 'test source must never be copied into the prompt');
      assert.ok(!prompt.includes('boundary input'), 'test case source must never be copied into the prompt');

      await engine.stop(fixture.run.id, { finalize: false });
    });

    await t.test('manual stop with finalize reverts unfinished code edits and runs final review; report stop materializes accumulated report', async () => {
      const codeFixture = await createFixture('code');
      const codeDriver = new FakeDriver();
      installCodeHandler(codeDriver, codeFixture.repoPath);
      const reviewHead = { value: '' };
      const codeReviewCalls: { queue: TaskQueue; item: OrchestratorQueueSession; agent: Agent; independent?: boolean }[] = [];
      const code = createEngine(codeDriver, { projectCommands: [], reviewHead, reviewCalls: codeReviewCalls });
      code.setReviewWorkspace(codeFixture.workspace);
      await code.engine.start(codeFixture.run.id);
      await code.engine.submitRecon(codeFixture.run.id, {
        directions: [{ id: 'd1', title: 'Direction', scope: 'app' }],
        checkCommands: ['node bench.cjs', 'node check.cjs'],
      });
      let run = await code.engine.dispatchIteration(codeFixture.run.id, { focus: 'case:one', directionId: 'd1' });
      run = await code.engine.reportIteration(codeFixture.run.id, run.iterations[0].id, { summary: 'Accepted base' });
      run = await code.engine.recordDecision(codeFixture.run.id, {
        iterationId: run.iterations[0].id, decision: 'accept', reason: 'Keep base',
      });
      const checkpoint = run.activeCheckpointSha!;
      run = await code.engine.dispatchIteration(codeFixture.run.id, { focus: 'case:active', directionId: 'd1' });
      const activeIterationId = run.iterations[1].id;
      assert.equal(fs.readFileSync(path.join(codeFixture.repoPath, 'app.txt'), 'utf8'), 'dirty-active\n');
      run = await code.engine.stop(codeFixture.run.id, { finalize: true });
      assert.equal(run.status, 'finished');
      assert.equal(run.phase, 'done');
      assert.equal(run.stopReason, 'user_stop');
      assert.equal(run.activeCheckpointSha, checkpoint);
      assert.equal(run.iterations[1].status, 'failed');
      assert.equal(run.iterations[1].decisionReason, 'Остановлено разработчиком');
      assert.equal(git(codeFixture.repoPath, 'rev-parse', 'HEAD'), checkpoint);
      assert.equal(fs.readFileSync(path.join(codeFixture.repoPath, 'app.txt'), 'utf8'), 'one\n');
      assert.equal(codeReviewCalls.length, 1);
      assert.equal(reviewHead.value, checkpoint);
      assert.equal(run.finalReviewSummary, 'FINAL_REVIEW_SUMMARY_9F');
      assert.ok(run.finalReviewSessionId);
      assert.equal(run.iterations[1].status, 'failed');

      // finalize:false leaves the run stopped and never launches the reviewer.
      const stoppedFixture = await createFixture('code');
      const stoppedDriver = new FakeDriver();
      installCodeHandler(stoppedDriver, stoppedFixture.repoPath);
      const stoppedReviewCalls: { queue: TaskQueue; item: OrchestratorQueueSession; agent: Agent; independent?: boolean }[] = [];
      const stopped = createEngine(stoppedDriver, { projectCommands: [], reviewCalls: stoppedReviewCalls });
      await stopped.engine.start(stoppedFixture.run.id);
      await stopped.engine.submitRecon(stoppedFixture.run.id, {
        directions: [{ id: 'd1', title: 'Direction', scope: 'app' }],
        checkCommands: ['node bench.cjs', 'node check.cjs'],
      });
      await stopped.engine.dispatchIteration(stoppedFixture.run.id, { focus: 'case:active', directionId: 'd1' });
      const stoppedRun = await stopped.engine.stop(stoppedFixture.run.id, { finalize: false });
      assert.equal(stoppedRun.status, 'stopped');
      assert.equal(stoppedRun.phase, 'done');
      assert.equal(stoppedRun.stopReason, 'user_stop');
      assert.equal(stoppedReviewCalls.length, 0);
      assert.equal(git(stoppedFixture.repoPath, 'rev-parse', 'HEAD'), baseSha);
      assert.equal(fs.readFileSync(path.join(stoppedFixture.repoPath, 'app.txt'), 'utf8'), 'base\n');

      // Report mode: strict read-only scope, findings materialized, stop finalizes the accumulated report.
      const reportFixture = await createFixture('report');
      const reportDriver = new FakeDriver();
      const reportEngine = createEngine(reportDriver, { projectCommands: [] });
      await reportEngine.engine.start(reportFixture.run.id);
      await reportEngine.engine.submitRecon(reportFixture.run.id, {
        directions: [{ id: 'r1', title: 'Report direction', scope: 'app' }],
      });
      let reportRun = await reportEngine.engine.dispatchIteration(reportFixture.run.id, {
        focus: 'report iteration one', directionId: 'r1',
      });
      const reportSession = reportDriver.getSession(reportRun.iterations[0].sessionId!);
      assert.equal(reportSession.role, 'iterative-executor');
      assert.equal(reportSession.policy, 'read-only');
      assert.deepEqual(reportSession.metadata.folder_scope, {
        root: reportFixture.repoPath,
        writable: [],
        readOnly: [reportFixture.repoPath],
        restrictWrites: true,
      });
      const finding: IterativeFinding = {
        id: 'finding-1',
        title: 'Report finding one',
        category: 'performance',
        severity: 'high',
        locations: [{ file: 'app.txt', startLine: 1 }],
        description: 'Finding description',
        recommendation: 'Fix it',
        status: 'open',
        linkedTaskIds: [],
        createdAt: new Date().toISOString(),
      };
      reportRun = await reportEngine.engine.reportIteration(reportFixture.run.id, reportRun.iterations[0].id, {
        summary: 'Found one issue',
        findings: [finding],
        checkedAreas: [{ id: 'area-1', area: 'App entry', note: 'Checked' }],
      });
      assert.equal(reportRun.phase, 'deciding');
      const reportPath = path.join(repo, '.plangent', reportFixture.task.key, 'iterative-report.md');
      assert.ok(fs.existsSync(reportPath), 'report artifact materialized during the loop');
      assert.ok(fs.readFileSync(reportPath, 'utf8').includes('Report finding one'));
      reportRun = await reportEngine.engine.recordDecision(reportFixture.run.id, {
        iterationId: reportRun.iterations[0].id,
        decision: 'accept',
        reason: 'Useful finding',
      });
      assert.equal(reportRun.phase, 'planning');
      reportRun = await reportEngine.engine.dispatchIteration(reportFixture.run.id, {
        focus: 'report iteration two', directionId: 'r1',
      });
      reportRun = await reportEngine.engine.stop(reportFixture.run.id, { finalize: true });
      assert.equal(reportRun.status, 'finished');
      assert.equal(reportRun.phase, 'done');
      assert.equal(reportRun.stopReason, 'user_stop');
      assert.equal(reportRun.iterations[1].status, 'failed');
      assert.ok(fs.existsSync(reportPath), 'report artifact survives stop without worktree');
      const markdown = fs.readFileSync(reportPath, 'utf8');
      assert.ok(markdown.includes('Report finding one'));
      assert.ok(markdown.includes('App entry'));
    });

    await t.test('soft pause, dirty-tree resume, waiting_developer escalation and reply', async () => {
      const events: { type: string; [key: string]: unknown }[] = [];
      const offBroadcast = onBroadcast(event => { events.push(event); });

      // pauseAfterRecon pauses and resume moves to planning.
      const reconFixture = await createFixture('code', { pauseAfterRecon: true });
      const reconDriver = new FakeDriver();
      const recon = createEngine(reconDriver, { projectCommands: [] });
      await recon.engine.start(reconFixture.run.id);
      let run = await recon.engine.submitRecon(reconFixture.run.id, {
        directions: [{ id: 'd1', title: 'Direction', scope: 'app' }],
        checkCommands: ['node check.cjs'],
      });
      assert.equal(run.status, 'paused');
      assert.equal(run.phase, 'paused_recon');
      const promptsBeforeResume = reconDriver.prompts.length;
      run = await recon.engine.resume(reconFixture.run.id);
      assert.equal(run.status, 'running');
      assert.equal(run.phase, 'planning');
      assert.ok(reconDriver.prompts.length > promptsBeforeResume, 'resume requests the first planning pass');
      await recon.engine.stop(reconFixture.run.id, { finalize: false });

      const fixture = await createFixture('code');
      const driver = new FakeDriver();
      installCodeHandler(driver, fixture.repoPath);
      const reviewCalls: { queue: TaskQueue; item: OrchestratorQueueSession; agent: Agent; independent?: boolean }[] = [];
      const { engine } = createEngine(driver, { projectCommands: [], reviewCalls });
      await engine.start(fixture.run.id);
      await engine.submitRecon(fixture.run.id, {
        directions: [{ id: 'd1', title: 'Direction', scope: 'app' }],
        checkCommands: ['node bench.cjs', 'node check.cjs'],
      });
      run = await engine.dispatchIteration(fixture.run.id, { focus: 'case:one', directionId: 'd1' });
      run = await engine.reportIteration(fixture.run.id, run.iterations[0].id, { summary: 'Accepted base' });
      run = await engine.recordDecision(fixture.run.id, {
        iterationId: run.iterations[0].id, decision: 'accept', reason: 'Keep',
      });
      const checkpoint = run.activeCheckpointSha!;

      run = await engine.dispatchIteration(fixture.run.id, { focus: 'case:dead', directionId: 'd1' });
      const activeSessionId = run.iterations[1].sessionId!;
      const pausedRequest = await engine.pause(fixture.run.id);
      assert.equal(pausedRequest.pauseRequested, true);
      assert.equal(pausedRequest.status, 'running', 'soft pause waits for the current iteration');
      run = await engine.reportIteration(fixture.run.id, run.iterations[1].id, { summary: 'Cache idea' });
      assert.equal(run.phase, 'deciding');
      run = await engine.recordDecision(fixture.run.id, {
        iterationId: run.iterations[1].id, decision: 'revert', reason: 'Not selected',
      });
      assert.equal(run.status, 'paused');
      assert.equal(run.phase, 'deciding');
      assert.equal(run.pauseRequested, true);
      assert.equal(git(fixture.repoPath, 'rev-parse', 'HEAD'), checkpoint);

      writeWorkspaceFiles(fixture.repoPath, { app: 'dirty-by-developer\n' });
      await assert.rejects(
        () => engine.resume(fixture.run.id),
        (error: unknown) => error instanceof Error && /незакоммиченные изменения/.test(error.message),
      );
      writeWorkspaceFiles(fixture.repoPath, { app: 'one\n' });
      run = await engine.resume(fixture.run.id);
      assert.equal(run.status, 'running');
      assert.equal(run.phase, 'planning');
      assert.equal(run.pauseRequested, false);

      run = await engine.dispatchIteration(fixture.run.id, { focus: 'case:dead', directionId: 'd1' });
      const helpSessionId = run.iterations[2].sessionId!;
      await engine.requestHelp(fixture.run.id, {
        iterationId: run.iterations[2].id,
        question: 'QUESTION_FOR_ORCHESTRATOR_9F',
        context: 'HELP_CONTEXT_9F',
      });
      const orchestratorSessionId = run.orchestratorSessionId!;
      const helpPrompt = driver.prompts.find(prompt => prompt.sessionId === orchestratorSessionId && prompt.text.includes('QUESTION_FOR_ORCHESTRATOR_9F'));
      assert.ok(helpPrompt, 'orchestrator receives the executor question');
      assert.ok(helpPrompt!.text.includes('HELP_CONTEXT_9F'));
      assert.ok(!helpPrompt!.text.includes('SECRET_TEST_SOURCE_MARKER_9F'));

      events.length = 0;
      run = await engine.escalateDeveloper(fixture.run.id, {
        summary: 'DEVELOPER_DECISION_9F',
        options: ['Option A', 'Option B'],
      });
      assert.equal(run.status, 'waiting_developer');
      const waitingEvent = events.find(event => event.type === 'iterative_waiting');
      assert.ok(waitingEvent);
      assert.equal(waitingEvent!.orchestratorSessionId, orchestratorSessionId);
      assert.match(String(waitingEvent!.message), /DEVELOPER_DECISION_9F/);
      assert.deepEqual(waitingEvent!.options, ['Option A', 'Option B']);

      run = await engine.replyExecutor(fixture.run.id, {
        iterationId: run.iterations[2].id,
        message: 'REPLY_TO_EXECUTOR_9F',
      });
      assert.equal(run.status, 'running');
      assert.equal(run.phase, 'executing');
      const replyPrompt = driver.prompts.find(prompt => prompt.sessionId === helpSessionId && prompt.text.includes('REPLY_TO_EXECUTOR_9F'));
      assert.ok(replyPrompt, 'reply goes to the same executor session');

      await engine.stop(fixture.run.id, { finalize: false });
      offBroadcast();
    });

    await t.test('max_no_progress guardrail and restart recovery with dirty worktree', async () => {
      // maxNoProgress stops a report run after two reverted iterations.
      const guardFixture = await createFixture('report', { maxNoProgress: 2, maxIterations: 10 });
      const guardDriver = new FakeDriver();
      const guard = createEngine(guardDriver, { projectCommands: [] });
      await guard.engine.start(guardFixture.run.id);
      await guard.engine.submitRecon(guardFixture.run.id, {
        directions: [{ id: 'r1', title: 'Broad audit', scope: 'app' }],
      });
      for (let number = 1; number <= 2; number += 1) {
        let run = await guard.engine.dispatchIteration(guardFixture.run.id, { focus: `dead-end ${number}`, directionId: 'r1' });
        run = await guard.engine.reportIteration(guardFixture.run.id, run.iterations[number - 1].id, {
          summary: `No findings in pass ${number}`,
        });
        assert.equal(run.phase, 'deciding');
        run = await guard.engine.recordDecision(guardFixture.run.id, {
          iterationId: run.iterations[number - 1].id,
          decision: 'revert',
          reason: 'No progress',
        });
        if (number === 1) {
          assert.equal(run.noProgressCount, 1);
          assert.equal(run.phase, 'planning');
        } else {
          assert.equal(run.noProgressCount, 2);
          assert.equal(run.status, 'finished');
          assert.equal(run.phase, 'done');
          assert.equal(run.stopReason, 'max_no_progress');
        }
      }

      // Restart recovery pauses interrupted runs and cleanly restores the checkpoint.
      const restartFixture = await createFixture('code');
      const restartDriver = new FakeDriver();
      installCodeHandler(restartDriver, restartFixture.repoPath);
      const restartReviewCalls: { queue: TaskQueue; item: OrchestratorQueueSession; agent: Agent; independent?: boolean }[] = [];
      const restartEngine = createEngine(restartDriver, { projectCommands: [], reviewCalls: restartReviewCalls });
      await restartEngine.engine.start(restartFixture.run.id);
      await restartEngine.engine.submitRecon(restartFixture.run.id, {
        directions: [{ id: 'd1', title: 'Direction', scope: 'app' }],
        checkCommands: ['node bench.cjs', 'node check.cjs'],
      });
      let run = await restartEngine.engine.dispatchIteration(restartFixture.run.id, { focus: 'case:one', directionId: 'd1' });
      run = await restartEngine.engine.reportIteration(restartFixture.run.id, run.iterations[0].id, { summary: 'Accepted' });
      run = await restartEngine.engine.recordDecision(restartFixture.run.id, {
        iterationId: run.iterations[0].id, decision: 'accept', reason: 'Keep',
      });
      const checkpoint = run.activeCheckpointSha!;
      run = await restartEngine.engine.dispatchIteration(restartFixture.run.id, { focus: 'case:dirty-untracked', directionId: 'd1' });
      assert.equal(fs.readFileSync(path.join(restartFixture.repoPath, 'app.txt'), 'utf8'), 'dirty-active\n');
      assert.ok(fs.existsSync(path.join(restartFixture.repoPath, 'dirty-untracked.txt')));

      const interrupted = await initIterativeRuns();
      assert.ok(interrupted.some(entry => entry.runId === restartFixture.run.id));
      const recovered = repository.getIterativeRun(restartFixture.run.id)!;
      assert.equal(recovered.status, 'paused');
      assert.equal(recovered.iterations[1].status, 'failed');
      assert.equal(recovered.iterations[1].decisionReason, 'Прервано перезапуском сервера');
      assert.ok(recovered.iterations[1].finishedAt);
      assert.equal(git(restartFixture.repoPath, 'rev-parse', 'HEAD'), checkpoint);
      assert.equal(fs.readFileSync(path.join(restartFixture.repoPath, 'app.txt'), 'utf8'), 'one\n');
      assert.equal(fs.existsSync(path.join(restartFixture.repoPath, 'dirty-untracked.txt')), false);
      run = await restartEngine.engine.resume(restartFixture.run.id);
      assert.equal(run.status, 'running');
      assert.equal(run.phase, 'planning');
      await restartEngine.engine.stop(restartFixture.run.id, { finalize: false });
    });

    await t.test('stop during baseline aborts the command and never restarts planning', async () => {
      const fixture = await createFixture('code');
      const driver = new FakeDriver();
      let baselineSignal: AbortSignal | undefined;
      let startedResolve!: () => void;
      const started = new Promise<void>(resolve => { startedResolve = resolve; });
      const checks: CheckRunner = {
        ...AutoCheckRunner,
        captureBaseline: (_repoPath, _commands, _env, signal) => {
          baselineSignal = signal;
          startedResolve();
          return new Promise<IterativeCheckResult[]>((_resolve, reject) => {
            const cancel = () => {
              const error = new Error('cancelled');
              error.name = 'AbortError';
              reject(error);
            };
            if (signal?.aborted) cancel();
            else signal?.addEventListener('abort', cancel, { once: true });
          });
        },
      };
      const { engine } = createEngine(driver, { projectCommands: [], checks });
      await engine.start(fixture.run.id);
      const recon = engine.submitRecon(fixture.run.id, {
        directions: [{ id: 'd1', title: 'Direction', scope: 'app' }],
        checkCommands: ['node check.cjs'],
      });
      await started;
      assert.ok(baselineSignal);
      const stopped = await engine.stop(fixture.run.id, { finalize: false });
      assert.equal(stopped.status, 'stopped');
      const reconResult = await recon;
      assert.equal(baselineSignal.aborted, true);
      assert.equal(reconResult.status, 'stopped');
      const stored = repository.getIterativeRun(fixture.run.id)!;
      assert.equal(stored.status, 'stopped');
      assert.equal(stored.phase, 'done');
      assert.deepEqual(stored.baselineChecks, []);
      assert.ok(!driver.prompts.some(prompt => prompt.text.includes('# Планирование следующей итерации')));
    });

    await t.test('resume after restart during Phase 0 restores reconnaissance instead of planning', async () => {
      const fixture = await createFixture('code');
      const driver = new FakeDriver();
      const { engine } = createEngine(driver, { projectCommands: [] });
      await engine.start(fixture.run.id);
      const reconPrompts = () => driver.prompts.filter(prompt => prompt.text.includes('# Фаза 0: разведка и планирование')).length;
      const planningPrompts = () => driver.prompts.filter(prompt => prompt.text.includes('# Планирование следующей итерации')).length;
      assert.equal(reconPrompts(), 1);
      const interrupted = await initIterativeRuns();
      assert.ok(interrupted.some(entry => entry.runId === fixture.run.id));
      const paused = repository.getIterativeRun(fixture.run.id)!;
      assert.equal(paused.status, 'paused');
      assert.equal(paused.phase, 'reconnaissance');
      const resumed = await engine.resume(fixture.run.id);
      assert.equal(resumed.status, 'running');
      assert.equal(resumed.phase, 'reconnaissance');
      assert.equal(reconPrompts(), 2);
      assert.equal(planningPrompts(), 0);
      await engine.stop(fixture.run.id, { finalize: false });
    });

    await t.test('resume after restart during final review waits for the saved reviewer session instead of planning', async () => {
      const fixture = await createFixture('code');
      const driver = new FakeDriver();
      installCodeHandler(driver, fixture.repoPath);
      const reviewCalls: { queue: TaskQueue; item: OrchestratorQueueSession; agent: Agent; independent?: boolean }[] = [];
      const { engine } = createEngine(driver, { projectCommands: [], reviewCalls, reviewPending: true });
      await engine.start(fixture.run.id);
      await engine.submitRecon(fixture.run.id, {
        directions: [{ id: 'd1', title: 'Direction', scope: 'app' }],
        checkCommands: ['node bench.cjs', 'node check.cjs'],
      });
      let run = await engine.dispatchIteration(fixture.run.id, { focus: 'case:one', directionId: 'd1' });
      run = await engine.reportIteration(fixture.run.id, run.iterations[0].id, { summary: 'Accepted base' });
      run = await engine.recordDecision(fixture.run.id, { iterationId: run.iterations[0].id, decision: 'accept', reason: 'Keep' });
      const planningPrompts = () => driver.prompts.filter(prompt => prompt.text.includes('# Планирование следующей итерации')).length;
      const planningBeforeReview = planningPrompts();
      run = await engine.finishRun(fixture.run.id, { reason: 'Cycle complete', finalSummary: 'FINAL_REVIEW_PENDING_9F' });
      assert.equal(run.status, 'running');
      assert.equal(run.phase, 'reviewing');
      const reviewSessionId = run.finalReviewSessionId!;
      assert.ok(reviewSessionId);
      assert.equal(reviewCalls.length, 1);
      const interrupted = await initIterativeRuns();
      assert.ok(interrupted.some(entry => entry.runId === fixture.run.id));
      assert.equal(repository.getIterativeRun(fixture.run.id)!.status, 'paused');
      const reviewSession = driver.getSession(reviewSessionId);
      reviewSession.status = 'error';
      reviewSession.reason = 'REVIEW_INTERRUPTED_BY_RESTART_9F';
      const resumed = await engine.resume(fixture.run.id);
      assert.equal(resumed.status, 'finished');
      assert.equal(resumed.phase, 'done');
      assert.equal(resumed.stopReason, 'Cycle complete');
      assert.equal(resumed.finalReviewSessionId, reviewSessionId);
      assert.match(resumed.finalReviewSummary ?? '', /REVIEW_INTERRUPTED_BY_RESTART_9F/);
      assert.equal(reviewCalls.length, 1);
      assert.equal(planningPrompts(), planningBeforeReview);
    });

    await t.test('concurrent alternative switches serialize Git and database updates against the fresh run', async () => {
      const fixture = await createFixture('code');
      const driver = new FakeDriver();
      installCodeHandler(driver, fixture.repoPath);
      const reviewCalls: { queue: TaskQueue; item: OrchestratorQueueSession; agent: Agent; independent?: boolean }[] = [];
      const { engine } = createEngine(driver, { projectCommands: [], reviewCalls });
      await engine.start(fixture.run.id);
      await engine.submitRecon(fixture.run.id, {
        directions: [{ id: 'd1', title: 'Direction', scope: 'app' }],
        checkCommands: ['node bench.cjs', 'node check.cjs'],
      });
      let run = await engine.dispatchIteration(fixture.run.id, { focus: 'case:one', directionId: 'd1' });
      run = await engine.reportIteration(fixture.run.id, run.iterations[0].id, { summary: 'Accepted base' });
      run = await engine.recordDecision(fixture.run.id, { iterationId: run.iterations[0].id, decision: 'accept', reason: 'Keep' });
      const baseCheckpoint = run.activeCheckpointSha!;
      run = await engine.dispatchIteration(fixture.run.id, { focus: 'case:alt', strategy: 'branching' });
      const altB = run.iterations[1];
      run = await engine.reportIteration(fixture.run.id, altB.id, { summary: 'Alternative B' });
      run = await engine.recordDecision(fixture.run.id, {
        iterationId: altB.id, decision: 'alternative', reason: 'Keep B as alternative',
      });
      run = await engine.dispatchIteration(fixture.run.id, { focus: 'case:revert', strategy: 'branching' });
      const altC = run.iterations[2];
      run = await engine.reportIteration(fixture.run.id, altC.id, { summary: 'Alternative C' });
      run = await engine.recordDecision(fixture.run.id, {
        iterationId: altC.id, decision: 'alternative', reason: 'Keep C as alternative',
      });
      await engine.finishRun(fixture.run.id, { reason: 'Done', finalSummary: 'Summary' });
      const [afterB, afterC] = await Promise.all([
        engine.switchAlternative(fixture.run.id, altB.id),
        engine.switchAlternative(fixture.run.id, altC.id),
      ]);
      assert.equal(afterB.status, 'finished');
      assert.equal(afterC.status, 'finished');
      const finalRun = repository.getIterativeRun(fixture.run.id)!;
      const accepted = finalRun.iterations.filter(iteration => iteration.status === 'accepted');
      assert.deepEqual(accepted.map(iteration => iteration.id), [altC.id]);
      assert.equal(finalRun.iterations.find(iteration => iteration.id === altB.id)?.status, 'alternative');
      const preservedBase = finalRun.iterations.find(iteration => iteration.id === run.iterations[0].id)?.altRef;
      assert.ok(preservedBase);
      assert.equal(git(fixture.repoPath, 'rev-parse', preservedBase), baseCheckpoint);
      assert.equal(finalRun.activeCheckpointSha, finalRun.iterations.find(iteration => iteration.id === altC.id)?.resultSha);
      assert.equal(git(fixture.repoPath, 'rev-parse', 'HEAD'), finalRun.activeCheckpointSha);
    });
  } finally {
    closeDb();
    fs.rmSync(temporary, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
});
