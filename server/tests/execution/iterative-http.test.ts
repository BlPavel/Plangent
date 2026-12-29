import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import express from 'express';
import type {
  Agent,
  AgentSession,
  CreateTasksFromFindingsBody,
  ExportIterativeReportBody,
  IterativeFinding,
  IterativeRun,
  Task,
  TaskQueue,
} from '@contracts';
import type { IterativeSessionCreateInput, IterativeSessionDriver } from '../../core/execution/iterative/runner';

const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-iterative-http-'));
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
      id: `http-fake-${++this.seq}`,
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

function writeWorkspaceFiles(root: string, files: { app?: string; value?: string; fail?: boolean; untracked?: string }): void {
  if (files.app !== undefined) fs.writeFileSync(path.join(root, 'app.txt'), files.app);
  if (files.value !== undefined) fs.writeFileSync(path.join(root, 'value.txt'), files.value);
  if (files.fail === true) fs.writeFileSync(path.join(root, 'fail.flag'), 'fail');
  if (files.fail === false) fs.rmSync(path.join(root, 'fail.flag'), { force: true });
  if (files.untracked !== undefined) fs.writeFileSync(path.join(root, 'dirty-untracked.txt'), files.untracked);
}

function promptFocus(text: string): string {
  const match = /Фокус:\n([^\n]+)/.exec(text);
  return match?.[1]?.trim() ?? '';
}

test('iterative tasks integrate with work, HTTP API, finish and report conversion', async t => {
  await import('../../core-services');
  const { closeDb } = await import('../../infrastructure/db/schema');
  const { initializeAgentPresets } = await import('../../core/settings');
  const agents = await import('../../core/agents');
  const projects = await import('../../core/projects');
  const tasks = await import('../../core/tasks');
  const workspaces = await import('../../core/workspaces');
  const work = await import('../../core/work');
  const actions = await import('../../core/work/actions');
  const preparation = await import('../../core/preparation');
  const execution = await import('../../core/execution');
  const finish = await import('../../core/git/finish');
  const finishMain = await import('../../core/git/finish/index');
  const repository = await import('../../infrastructure/db/repositories/execution/iterative');
  const { IterativeEngine } = await import('../../core/execution/iterative/engine');
  const { createIterativeRouters } = await import('../../api/http/routes/iterative');
  const { workRouter } = await import('../../api/http/routes/work');

  initializeAgentPresets();
  agents.initSessions();
  execution.initQueues();

  const repo = path.join(temporary, 'repo');
  fs.mkdirSync(path.join(repo, 'tests'), { recursive: true });
  git(repo, 'init', '-b', 'main');
  git(repo, 'config', 'user.name', 'Iterative HTTP Test');
  git(repo, 'config', 'user.email', 'iterative-http@example.invalid');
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
    "test('boundary input', () => { expect(true).toBe(true); });",
  ].join('\n') + '\n');
  git(repo, 'add', '-A');
  git(repo, 'commit', '-q', '-m', 'base fixture');
  const baseSha = git(repo, 'rev-parse', 'HEAD');
  const remote = path.join(temporary, 'remote.git');
  git(temporary, 'init', '--bare', remote);
  git(repo, 'remote', 'add', 'origin', remote);
  git(repo, 'push', '-u', 'origin', 'main');

  const mockAgentPath = path.resolve('server/tests/support/mock-iterative-acp-agent.mjs');
  const agent = await agents.createAgent({
    name: 'Iterative HTTP fake agent',
    command: process.execPath,
    acp_command: process.execPath,
    acp_args: [mockAgentPath],
  });
  const project = projects.createProject({
    name: 'Iterative HTTP project',
    repo_path: repo,
    default_agent_id: agent.id,
    git_settings: {
      base_branch: 'main',
      queue_agent_id: agent.id,
      orchestrator_agent_id: agent.id,
      review_agent_id: agent.id,
    },
  });

  const driver = new FakeDriver();
  const reviewCalls: { queue: TaskQueue; item: { sessionId?: string }; agent: Agent }[] = [];
  const review = {
    async launchTaskReview(queue: TaskQueue, item: { sessionId?: string }, reviewAgent: Agent) {
      reviewCalls.push({ queue, item, agent: reviewAgent });
      const session = driver.createSession({
        project_id: queue.projectId,
        task_id: queue.taskId,
        agent_id: reviewAgent.id,
        role: 'task-reviewer',
        policy: 'read-only',
        title: 'final iterative review',
      });
      session.status = 'complete';
      session.reason = 'FINAL_REVIEW_SUMMARY_HTTP_9F';
      item.sessionId = session.id;
    },
  };
  const engine = new IterativeEngine({ driver, review, projectCommands: [] });
  driver.handlers.push((session, text) => {
    if (session.role !== 'iterative-executor' && session.role !== 'iterative-consolidator') return;
    if (!session.task_id) return;
    const workspace = workspaces.activeWorkspace(session.task_id);
    if (!workspace) return;
    const focus = promptFocus(text);
    if (focus === 'case:one') writeWorkspaceFiles(workspace.path, { app: 'one\n', value: '150\n', fail: false });
    else if (focus === 'case:alt') writeWorkspaceFiles(workspace.path, { app: 'alt\n', value: '140\n', fail: false });
  });

  const { iterativeRouter, iterativeTasksRouter } = createIterativeRouters(engine);
  const app = express();
  app.use(express.json());
  app.use('/api/projects/:projectId', iterativeRouter);
  app.use('/api/projects/:projectId', workRouter);
  app.use('/api/projects/:projectId/tasks/:taskId', iterativeTasksRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const base = 'http://127.0.0.1:' + (server.address() as { port: number }).port;

  async function request<T = unknown>(method: string, url: string, body?: unknown) {
    const response = await fetch(base + url, {
      method,
      headers: body === undefined ? undefined : { 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await response.text();
    let parsed: unknown = null;
    try { parsed = text ? JSON.parse(text) : null; } catch { parsed = text; }
    return { status: response.status, body: parsed as T };
  }

  const taskUrl = (taskId: string, suffix: string, projectId = project.id) =>
    `/api/projects/${projectId}/tasks/${taskId}${suffix}`;
  const watchedTaskIds: string[] = [];

  try {
    const codeRun: { taskId: string; runId: string; workspacePath: string; sha1: string; altIterationId: string } = {
      taskId: '',
      runId: '',
      workspacePath: '',
      sha1: '',
      altIterationId: '',
    };

    await t.test('creates a code task, starts, pauses, resumes, records checkpoints and switches alternatives', async () => {
      const created = await request<{ task: Task; run: IterativeRun }>(
        'POST',
        `/api/projects/${project.id}/iterative-tasks`,
        {
          title: 'Iterative code HTTP',
          goal: 'Speed up app while keeping the public API stable',
          max_iterations: 6,
          output_mode: 'code',
          constraints: 'Do not change the public API',
          check_commands: ['node bench.cjs', 'node check.cjs'],
          auto_start: false,
        },
      );
      assert.equal(created.status, 201, JSON.stringify(created.body));
      assert.equal(created.body.task.kind, 'iterative');
      assert.equal(created.body.run.status, 'idle');
      assert.equal(created.body.run.outputMode, 'code');
      assert.equal(created.body.run.maxIterations, 6);
      assert.deepEqual(created.body.run.checkCommands.map(command => command.source), ['developer', 'developer']);
      const taskId = created.body.task.id;
      const runId = created.body.run.id;
      codeRun.taskId = taskId;
      codeRun.runId = runId;
      watchedTaskIds.push(taskId);
      const workspace = workspaces.activeWorkspace(taskId)!;
      assert.ok(workspace);
      assert.equal(workspace.mode, 'full');
      assert.equal(workspace.status, 'ready');
      assert.ok(workspace.branch);
      assert.ok(git(repo, 'rev-parse', '--verify', 'refs/heads/' + workspace.branch));
      codeRun.workspacePath = workspace.path;
      assert.equal(work.workEntry(taskId).state.stage, 'execution');
      assert.equal(work.workEntry(taskId).state.status, 'waiting');
      assert.equal(work.workEntry(taskId).state.canCheck, false);

      const chat = await request<{ sessionId: string }>('POST', taskUrl(taskId, '/iterative/orchestrator-chat'));
      assert.equal(chat.status, 200);
      assert.ok(chat.body.sessionId);
      assert.equal(driver.getSession(chat.body.sessionId).role, 'iterative-orchestrator');
      assert.equal(driver.getSession(chat.body.sessionId).policy, 'read-only');

      const started = await request<IterativeRun>('POST', taskUrl(taskId, '/iterative/start'));
      assert.equal(started.status, 200);
      assert.equal(started.body.status, 'running');
      assert.equal(started.body.phase, 'reconnaissance');
      assert.equal(started.body.orchestratorSessionId, chat.body.sessionId);
      assert.equal(work.workEntry(taskId).state.status, 'running');
      assert.equal(work.workEntry(taskId).state.agentWorking, true);

      await engine.submitRecon(runId, {
        directions: [{ id: 'd1', title: 'Faster app', scope: 'app', lens: 'latency' }],
        extractedConstraints: 'EXTRACTED_HTTP_9F',
        checkCommands: [],
      });

      const paused = await request<IterativeRun>('POST', taskUrl(taskId, '/iterative/pause'));
      assert.equal(paused.status, 200);
      assert.equal(paused.body.status, 'paused');
      assert.equal(paused.body.pauseRequested, true);
      assert.equal(work.workEntry(taskId).state.group, 'attention');

      const resumed = await request<IterativeRun>('POST', taskUrl(taskId, '/iterative/resume'));
      assert.equal(resumed.status, 200);
      assert.equal(resumed.body.status, 'running');
      assert.equal(resumed.body.phase, 'planning');

      let run = await engine.dispatchIteration(runId, {
        kind: 'execute', focus: 'case:one', directionId: 'd1', strategy: 'stacking',
      });
      const firstId = run.iterations[0].id;
      run = await engine.reportIteration(runId, firstId, { summary: 'Iteration one: faster path' });
      run = await engine.recordDecision(runId, { iterationId: firstId, decision: 'accept', reason: 'Confirmed speedup' });
      codeRun.sha1 = run.activeCheckpointSha!;
      assert.ok(codeRun.sha1);
      assert.equal(run.iterations[0].status, 'accepted');

      run = await engine.dispatchIteration(runId, { focus: 'case:alt', strategy: 'branching' });
      const altId = run.iterations[1].id;
      codeRun.altIterationId = altId;
      run = await engine.reportIteration(runId, altId, { summary: 'Alternative index idea' });
      run = await engine.recordDecision(runId, {
        iterationId: altId, decision: 'alternative', reason: 'Viable index alternative',
        pros: 'Fast reads', cons: 'Index maintenance',
      });
      assert.equal(run.iterations[1].status, 'alternative');
      assert.equal(run.iterations[1].altRef, `refs/plangent/iterative/${taskId}/alt-2`);

      // Switching during an active run is refused.
      const activeSwitch = await request('POST', taskUrl(taskId, `/iterative/alternatives/${altId}/switch`));
      assert.equal(activeSwitch.status, 409);

      const pausedAgain = await request<IterativeRun>('POST', taskUrl(taskId, '/iterative/pause'));
      assert.equal(pausedAgain.status, 200);
      assert.equal(pausedAgain.body.status, 'paused');

      const diff = await request<{ files: { path: string; additions: number; deletions: number; patch: string }[] }>(
        'GET', taskUrl(taskId, `/iterative/alternatives/${altId}/diff`),
      );
      assert.equal(diff.status, 200);
      assert.ok(diff.body.files.some(file => file.path === 'app.txt' && file.patch.includes('+alt')));
      assert.ok(diff.body.files.some(file => file.path === 'value.txt' && file.patch.includes('+140')));

      // A → B switch, then B → A switch preserving both alternatives.
      const toAlternative = await request<IterativeRun>('POST', taskUrl(taskId, `/iterative/alternatives/${altId}/switch`));
      assert.equal(toAlternative.status, 200);
      assert.equal(toAlternative.body.iterations[1].status, 'accepted');
      assert.equal(toAlternative.body.iterations[0].status, 'alternative');
      assert.equal(toAlternative.body.iterations[0].altRef, `refs/plangent/iterative/${taskId}/alt-1`);
      assert.equal(toAlternative.body.activeCheckpointSha, run.iterations[1].resultSha);
      assert.equal(git(workspace.path, 'rev-parse', 'HEAD'), run.iterations[1].resultSha);
      assert.equal(fs.readFileSync(path.join(workspace.path, 'app.txt'), 'utf8'), 'alt\n');

      const back = await request<IterativeRun>('POST', taskUrl(taskId, `/iterative/alternatives/${firstId}/switch`));
      assert.equal(back.status, 200);
      assert.equal(back.body.iterations[0].status, 'accepted');
      assert.equal(back.body.iterations[1].status, 'alternative');
      assert.equal(back.body.iterations[1].altRef, `refs/plangent/iterative/${taskId}/alt-2`);
      assert.equal(back.body.activeCheckpointSha, codeRun.sha1);
      assert.equal(git(workspace.path, 'rev-parse', 'HEAD'), codeRun.sha1);
      assert.equal(fs.readFileSync(path.join(workspace.path, 'app.txt'), 'utf8'), 'one\n');

      // Dirty worktree is refused with 409 under the checkpoint lock.
      fs.writeFileSync(path.join(workspace.path, 'dirty.txt'), 'dirty\n');
      const dirtySwitch = await request<{ error: string }>('POST', taskUrl(taskId, `/iterative/alternatives/${altId}/switch`));
      assert.equal(dirtySwitch.status, 409);
      assert.match(dirtySwitch.body.error, /незакоммиченные/);
      fs.rmSync(path.join(workspace.path, 'dirty.txt'), { force: true });

      const resumedAgain = await request<IterativeRun>('POST', taskUrl(taskId, '/iterative/resume'));
      assert.equal(resumedAgain.status, 200);
      assert.equal(resumedAgain.body.status, 'running');
    });

    await t.test('code stop finalizes to the accepted checkpoint with one final review; finish squashes checkpoints and cleans refs', async () => {
      const { taskId, runId, workspacePath, sha1 } = codeRun;
      const stopped = await request<IterativeRun>('POST', taskUrl(taskId, '/iterative/stop'), { finalize: true });
      assert.equal(stopped.status, 200);
      assert.equal(stopped.body.status, 'finished');
      assert.equal(stopped.body.phase, 'done');
      assert.equal(stopped.body.stopReason, 'user_stop');
      assert.equal(stopped.body.activeCheckpointSha, sha1);
      assert.equal(stopped.body.finalReviewSummary, 'FINAL_REVIEW_SUMMARY_HTTP_9F');
      assert.ok(stopped.body.finalReviewSessionId);
      assert.equal(reviewCalls.length, 1);
      assert.equal(git(workspacePath, 'rev-parse', 'HEAD'), sha1);
      assert.equal(fs.readFileSync(path.join(workspacePath, 'app.txt'), 'utf8'), 'one\n');
      const state = work.workEntry(taskId).state;
      assert.equal(state.stage, 'check');
      assert.equal(state.status, 'ready');
      assert.equal(state.canCheck, true);
      assert.equal(state.action, 'check');

      // The run is still persisted after a fresh HTTP read.
      const fetched = await request<IterativeRun>('GET', taskUrl(taskId, '/iterative'));
      assert.equal(fetched.status, 200);
      assert.equal(fetched.body.finalReviewSessionId, stopped.body.finalReviewSessionId);

      assert.ok(git(workspacePath, 'for-each-ref', '--format=%(refname)', `refs/plangent/iterative/${taskId}/`));
      const finishService = finishMain.createFinishService({
        prompt: async () => {},
        close: async () => {},
        resolve: async () => ({}) as never,
      });
      const finishRun = await finishService.start(project.id, {
        task_id: taskId,
        scenario: 'commits',
        targetBranch: 'main',
        skipAutoClose: true,
      });
      assert.ok(finishRun);
      assert.equal(finishRun.options.commitMode, 'single');
      assert.equal(Number(git(workspacePath, 'rev-list', '--count', `${baseSha}..HEAD`)), 1);
      assert.equal(git(workspacePath, 'for-each-ref', '--format=%(refname)', `refs/plangent/iterative/${taskId}/`), '');
      const squashedHead = git(workspacePath, 'rev-parse', 'HEAD');
      assert.equal(finishRun.base_head, baseSha);
      assert.equal(finishRun.start_head, squashedHead);
      // A developer commit added after finish started is not taken back by rollback.
      git(workspacePath, 'commit', '--allow-empty', '-q', '-m', 'developer change after finish start');
      const developerHead = git(workspacePath, 'rev-parse', 'HEAD');
      await assert.rejects(
        () => finishService.rollback(finishRun.id),
        (error: unknown) => error instanceof Error && /HEAD или ветка изменились/.test(error.message),
      );
      assert.equal(git(workspacePath, 'rev-parse', 'HEAD'), developerHead);
      git(workspacePath, 'reset', '--hard', squashedHead);
      // A squashed checkpoint pushed after finish started also blocks rollback.
      const publishedRef = `refs/heads/published-${taskId}`;
      git(repo, 'push', '-q', 'origin', `${squashedHead}:${publishedRef}`);
      await assert.rejects(
        () => finishService.rollback(finishRun.id),
        (error: unknown) => error instanceof Error && /уже опубликованы/.test(error.message),
      );
      assert.equal(git(workspacePath, 'rev-parse', 'HEAD'), squashedHead);
      git(repo, 'push', '-q', 'origin', `:${publishedRef}`);
      git(repo, 'update-ref', '-d', `refs/remotes/origin/published-${taskId}`);
      const changed = git(workspacePath, 'diff', '--name-only', baseSha, 'HEAD').split(/\r?\n/).filter(Boolean);
      assert.deepEqual(changed.sort(), ['app.txt', 'value.txt']);
      await finishService.setCommits(finishRun.id, [{ files: changed, title: 'TASK iterative result' }], true);
      assert.equal(git(workspacePath, 'rev-parse', '--abbrev-ref', 'HEAD'), workspaces.activeWorkspace(taskId)!.branch);
      assert.equal(Number(git(workspacePath, 'rev-list', '--count', `${baseSha}..HEAD`)), 1);
      const confirmed = await finishService.finishCommits(finishRun.id);
      assert.equal(confirmed.stage, 'confirmation');
      assert.equal(confirmed.status, 'waiting');
      const accepted = await finishService.accept(finishRun.id);
      assert.equal(accepted.status, 'complete');
      assert.equal(git(workspacePath, 'for-each-ref', '--format=%(refname)', `refs/plangent/iterative/${taskId}/`), '');
      assert.equal(git(workspacePath, 'log', '-1', '--format=%s'), 'TASK iterative result');
      assert.equal(Number(git(repo, 'rev-list', '--count', `${baseSha}..${git(workspacePath, 'rev-parse', 'HEAD')}`)), 1);
      assert.equal(work.workEntry(taskId).state.action, 'check');

      const closed = await request<Task>('POST', taskUrl(taskId, '/close'), { discard: false });
      assert.equal(closed.status, 200);
      assert.equal(closed.body.status, 'done');
      assert.equal(workspaces.activeWorkspace(taskId), null);
      assert.equal(fs.existsSync(workspacePath), false);
      assert.equal(work.workEntry(taskId).state.stage, 'done');
    });

    let reportTaskId = '';
    let reportRunId = '';
    let reportWorkspacePath = '';
    let reportPath = '';
    let findings: IterativeFinding[] = [];
    let reportStopped: IterativeRun | null = null;

    await t.test('report task starts read-only, accumulates findings, stops to a saved Markdown artifact and exports', async () => {
      const branchesBefore = git(repo, 'branch', '--format=%(refname:short)');
      const created = await request<{ task: Task; run: IterativeRun }>(
        'POST',
        `/api/projects/${project.id}/iterative-tasks`,
        {
          title: 'Iterative report HTTP',
          goal: 'Audit auth and persistence layers',
          max_iterations: 5,
          output_mode: 'report',
          base_branch: 'main',
          pause_after_recon: false,
          auto_start: false,
        },
      );
      assert.equal(created.status, 201, JSON.stringify(created.body));
      const taskId = created.body.task.id;
      const runId = created.body.run.id;
      reportTaskId = taskId;
      reportRunId = runId;
      watchedTaskIds.push(taskId);
      assert.equal(created.body.task.kind, 'iterative');
      assert.equal(created.body.run.outputMode, 'report');
      assert.deepEqual(created.body.run.checkCommands, []);
      const workspace = workspaces.activeWorkspace(taskId)!;
      assert.ok(workspace);
      reportWorkspacePath = workspace.path;
      assert.equal(workspace.mode, 'readonly');
      assert.equal(workspace.status, 'ready');
      assert.equal(workspace.branch, '');
      assert.equal(workspace.port_slot, 0);
      assert.equal(workspace.setup_done, 1);
      assert.equal(git(repo, 'branch', '--format=%(refname:short)'), branchesBefore);
      assert.equal(work.workEntry(taskId).state.hasBranch, false);

      const chat = await request<{ sessionId: string }>('POST', taskUrl(taskId, '/iterative/orchestrator-chat'));
      assert.equal(chat.status, 200);
      const orchestrator = driver.getSession(chat.body.sessionId);
      assert.equal(orchestrator.role, 'iterative-orchestrator');
      assert.equal(orchestrator.policy, 'read-only');
      assert.deepEqual(orchestrator.metadata.folder_scope, {
        root: workspace.path, writable: [], readOnly: [workspace.path], restrictWrites: true,
      });

      const started = await request<IterativeRun>('POST', taskUrl(taskId, '/iterative/start'));
      assert.equal(started.status, 200);
      assert.equal(started.body.status, 'running');
      await engine.submitRecon(runId, {
        directions: [{ id: 'd1', title: 'Auth middleware', scope: 'server/auth', lens: 'security' }],
        extractedConstraints: 'READONLY_HTTP_9F',
        checkCommands: ['node check.cjs'],
      });
      let run = engine.getRun(runId)!;
      assert.equal(run.phase, 'planning');
      assert.deepEqual(run.checkCommands, []);
      assert.deepEqual(run.baselineChecks, []);

      run = await engine.dispatchIteration(runId, { kind: 'execute', focus: 'audit:auth', directionId: 'd1', strategy: 'stacking' });
      const iterationId = run.iterations[0].id;
      findings = [
        {
          id: 'f-auth-1',
          iterationId,
          title: 'Missing rate limit on login',
          category: 'security',
          severity: 'high',
          locations: [{ file: 'server/auth.ts', startLine: 10, endLine: 12 }],
          description: 'Login accepts unlimited attempts.',
          recommendation: 'Add per-account throttling.',
          status: 'open',
          linkedTaskIds: [],
          createdAt: new Date().toISOString(),
        },
        {
          id: 'f-auth-2',
          iterationId,
          title: 'Verbose auth errors',
          category: 'security',
          severity: 'medium',
          locations: [{ file: 'server/auth.ts', startLine: 40 }],
          description: 'Errors disclose account existence.',
          recommendation: 'Return a generic error.',
          status: 'open',
          linkedTaskIds: [],
          createdAt: new Date().toISOString(),
        },
      ];
      await engine.reportIteration(runId, iterationId, {
        summary: 'Audited auth middleware',
        tradeOffs: 'No runtime probes',
        coveredIndex: ['AUTH_FLOW_HTTP_9F', 'SESSION_HTTP_9F'],
        findings,
        checkedAreas: [{ id: 'area-auth', area: 'Session cookie flags', note: 'Checked; flags are fine' }],
      });
      run = await engine.recordDecision(runId, { iterationId, decision: 'accept', reason: 'Confirmed findings' });
      assert.equal(run.phase, 'planning');
      assert.equal(run.findings.length, 2);
      assert.equal(run.checkedAreas.length, 1);
      reportPath = path.join(repo, '.plangent', created.body.task.key, 'iterative-report.md');
      assert.equal(fs.existsSync(reportPath), true);
      const interim = fs.readFileSync(reportPath, 'utf8');
      assert.ok(interim.includes('Missing rate limit on login'));
      assert.ok(interim.includes('Session cookie flags'));

      const paused = await request<IterativeRun>('POST', taskUrl(taskId, '/iterative/pause'));
      assert.equal(paused.status, 200);
      assert.equal(paused.body.status, 'paused');
      const resumed = await request<IterativeRun>('POST', taskUrl(taskId, '/iterative/resume'));
      assert.equal(resumed.status, 200);
      assert.equal(resumed.body.status, 'running');

      const stopped = await request<IterativeRun>('POST', taskUrl(taskId, '/iterative/stop'), { finalize: true });
      assert.equal(stopped.status, 200);
      reportStopped = stopped.body;
      assert.equal(stopped.body.status, 'finished');
      assert.equal(stopped.body.phase, 'done');
      assert.equal(stopped.body.stopReason, 'user_stop');
      assert.equal(fs.existsSync(reportPath), true);
      const saved = fs.readFileSync(reportPath, 'utf8');
      assert.ok(saved.includes('Missing rate limit on login'));
      assert.ok(saved.includes('server/auth.ts:10-12'));
      const state = work.workEntry(taskId).state;
      assert.equal(state.stage, 'check');
      assert.equal(state.status, 'ready');
      assert.equal(state.canCheck, true);
      assert.equal(state.text, 'Отчёт готов к просмотру');

      // Export only selected findings, then save the full report into the project.
      const selected = await request<ExportIterativeReportBody & { markdown: string }>(
        'POST',
        taskUrl(taskId, '/iterative/report/export'),
        { findingIds: ['f-auth-1'] },
      );
      assert.equal(selected.status, 200);
      const partial = (selected.body as unknown as { markdown: string }).markdown;
      assert.ok(partial.includes('Missing rate limit on login'));
      assert.ok(!partial.includes('Verbose auth errors'));

      const exported = await request<{ markdown: string; savedPath?: string }>(
        'POST',
        taskUrl(taskId, '/iterative/report/export'),
        { targetPath: 'exports/auth-audit.md' },
      );
      assert.equal(exported.status, 200);
      assert.ok(exported.body.savedPath);
      assert.equal(fs.existsSync(exported.body.savedPath!), true);
      const exportedText = fs.readFileSync(exported.body.savedPath!, 'utf8');
      assert.ok(exportedText.includes('Missing rate limit on login'));
      assert.ok(exportedText.includes('Verbose auth errors'));
    });

    await t.test('report conversion creates a task with findings in analysis and links findings atomically', async () => {
      const { task: createdTask, run } = await (async () => {
        const response = await request<{ task: Task; run: IterativeRun }>(
          'POST',
          taskUrl(reportTaskId, '/iterative/report/create-task'),
          {
            findingIds: ['f-auth-1'],
            targetKind: 'task',
            title: 'Fix login throttling',
          },
        );
        assert.equal(response.status, 201);
        return response.body;
      })();
      assert.equal(createdTask.kind, 'task');
      assert.equal(createdTask.title, 'Fix login throttling');
      watchedTaskIds.push(createdTask.id);
      const sections = preparation.listAnalysisSections(createdTask.id);
      assert.ok(sections.some(section => section.kind === 'source' && section.description.includes('Missing rate limit on login')));
      assert.ok(sections.some(section => section.kind === 'source' && section.description.includes('Add per-account throttling')));
      const converted = run.findings.find(finding => finding.id === 'f-auth-1')!;
      assert.equal(converted.status, 'converted');
      assert.deepEqual(converted.linkedTaskIds, [createdTask.id]);
      const untouched = run.findings.find(finding => finding.id === 'f-auth-2')!;
      assert.equal(untouched.status, 'open');
      assert.deepEqual(untouched.linkedTaskIds, []);

      const reportText = fs.readFileSync(reportPath, 'utf8');
      assert.ok(reportText.includes('преобразована в задачи'));
      assert.ok(reportText.includes(createdTask.id));

      const second = await request<{ task: Task; run: IterativeRun }>(
        'POST',
        taskUrl(reportTaskId, '/iterative/report/create-task'),
        {
          findingIds: ['f-auth-2'],
          targetKind: 'iterative',
          title: 'Harden auth errors iteratively',
        },
      );
      assert.equal(second.status, 201);
      assert.equal(second.body.task.kind, 'iterative');
      watchedTaskIds.push(second.body.task.id);
      const secondRun = repository.getIterativeRunByTaskId(second.body.task.id)!;
      assert.equal(secondRun.status, 'idle');
      assert.equal(secondRun.outputMode, 'code');
      const iterativeWorkspace = workspaces.activeWorkspace(second.body.task.id);
      assert.ok(iterativeWorkspace);
      assert.equal(iterativeWorkspace.mode, 'full');
      const iterativeSections = preparation.listAnalysisSections(second.body.task.id);
      assert.ok(iterativeSections.some(section => section.kind === 'source' && section.description.includes('Verbose auth errors')));
      assert.equal(second.body.run.outputMode, 'report');
      const linked = second.body.run.findings.find(finding => finding.id === 'f-auth-2')!;
      assert.equal(linked.status, 'converted');
      assert.deepEqual(linked.linkedTaskIds, [second.body.task.id]);
      await actions.closeWork(second.body.task.id);
    });

    await t.test('closing a report task removes its readonly worktree without finish or Git writes and keeps the report', async () => {
      const headBefore = git(repo, 'rev-parse', 'HEAD');
      const refsBefore = git(repo, 'for-each-ref', '--format=%(refname)');
      const reportBefore = fs.readFileSync(reportPath, 'utf8');
      assert.equal(finish.taskFinishState(reportTaskId), null);
      const closed = await request<Task>('POST', taskUrl(reportTaskId, '/close'), {});
      assert.equal(closed.status, 200);
      assert.equal(closed.body.status, 'done');
      assert.equal(closed.body.close_reason, 'done');
      assert.equal(workspaces.activeWorkspace(reportTaskId), null);
      assert.equal(fs.existsSync(reportWorkspacePath), false);
      assert.equal(git(repo, 'rev-parse', 'HEAD'), headBefore);
      assert.equal(git(repo, 'for-each-ref', '--format=%(refname)'), refsBefore);
      assert.equal(finish.taskFinishState(reportTaskId), null);
      assert.equal(fs.existsSync(reportPath), true);
      assert.equal(fs.readFileSync(reportPath, 'utf8'), reportBefore);
      assert.equal(work.workEntry(reportTaskId).state.stage, 'done');
      assert.equal(reportStopped?.outputMode, 'report');
      assert.equal(repository.getIterativeRunByTaskId(reportTaskId)?.findings.length, 2);
    });
  } finally {
    server.closeAllConnections?.();
    server.close();
    closeDb();
    const taskFiles = await import('../../core/tasks/task-files');
    for (const id of watchedTaskIds) taskFiles.stopWatchAnalysis(id);
    const files = await import('../../core/files');
    files.shutdownFiles();
  }
});
