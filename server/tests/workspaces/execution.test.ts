import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import express from 'express';

test('execution roots, errands, task chats and independent review rounds', async t => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-execution-'));
  process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');
  const git = (cwd: string, ...args: string[]) => {
    assert.ok(!path.relative(temporary, cwd).startsWith('..'));
    return execFileSync('git', ['-c', 'core.autocrlf=false', ...args], { cwd, encoding: 'utf8', windowsHide: true, stdio: 'pipe' }).trim();
  };
  const { getDb } = await import('../../infrastructure/db/schema');
  const projects = await import('../../core-services').then(() => import('../../core/projects'));
  const tasks = await import('../../core-services').then(() => import('../../core/tasks'));
  const { createAgent } = await import('../../core-services').then(() => import('../../core/agents'));
  const sessions = await import('../../core-services').then(() => import('../../core/agents/sessions/sessions'));
  const host = await import('../../core-services').then(() => import('../../core/agents/sessions/host'));
  const workspaces = await import('../../core-services').then(() => import('../../core/workspaces/index'));
  const { prepareWork } = await import('../../core-services').then(() => import('../../core/work/start'));
  const { createErrand, retryErrandPreparation } = await import('../../core-services').then(() => import('../../core/work/errands'));
  const { taskChat } = await import('../../core-services').then(() => import('../../core/work/task-chat'));
  const { taskContextFor } = await import('../../core/work/task-context');
  const taskReview = await import('../../core-services').then(() => import('../../core/review/code/task-review'));
  const { reviews } = await import('../../core-services').then(() => import('../../core/review/code/reviews'));
  const { createReviewStore } = await import('../../infrastructure/db/repositories/review/code');
  const { createPlan } = await import('../../core-services').then(() => import('../../core/preparation/plans'));
  const queues = await import('../../core-services').then(() => import('../../core/execution/queue'));
  const { getOrchestrator } = await import('../../core-services').then(() => import('../../core/execution/orchestrator'));
  const { orchestratorRouter } = await import('../../core-services').then(() => import('../../api/http/routes/orchestrator'));
  const { workRouter } = await import('../../core-services').then(() => import('../../api/http/routes/work'));
  const { runsRouter } = await import('../../core-services').then(() => import('../../api/http/routes/runs'));
  const { sessionMcpConfig, allowed, mcpRouter } = await import('../../core-services').then(() => import('../../api/mcp/server'));
  sessions.initSessions(); queues.initQueues();
  host.configureSessionHost({ mcp: sessionMcpConfig });
  const agent = await createAgent({ name: 'Workflow fixture', command: process.execPath, acp_command: process.execPath,
    acp_args: [path.resolve('server/tests/support/mock-acp-agent.mjs'), '--inspect-workspace', '--hold-task-review'] });
  const completionAgent = await createAgent({ name: 'Completion fixture', command: process.execPath, acp_command: process.execPath,
    acp_args: [path.resolve('server/tests/support/mock-acp-agent.mjs'), '--hold-task-review'] });
  const repo = path.join(temporary, 'repo'); fs.mkdirSync(repo);
  git(repo, 'init', '-b', 'main'); git(repo, 'config', 'user.name', 'Test'); git(repo, 'config', 'user.email', 'test@example.invalid');
  fs.writeFileSync(path.join(repo, 'code.txt'), 'base\n'); git(repo, 'add', '.'); git(repo, 'commit', '-m', 'Fixture');
  const remote = path.join(temporary, 'remote.git');
  git(repo, 'init', '--bare', remote); git(repo, 'remote', 'add', 'origin', remote); git(repo, 'push', '-u', 'origin', 'main');
  const project = projects.createProject({ name: 'Execution', repo_path: repo, default_agent_id: agent.id, git_settings: { base_branch: 'main' } });
  const app = express(); app.use(express.json()); app.use('/mcp', mcpRouter);
  app.use('/projects/:projectId', workRouter);
  app.use('/projects/:projectId/tasks/:taskId/runs', runsRouter);
  app.use('/projects/:projectId/tasks/:taskId', orchestratorRouter);
  const server = app.listen(0, '127.0.0.1'); await once(server, 'listening');
  const base = 'http://127.0.0.1:' + (server.address() as { port: number }).port;
  const previousUrl = process.env.PLANGENT_URL; process.env.PLANGENT_URL = base;
  const post = (url: string, body: object = {}) => fetch(base + url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
  const until = async (check: () => boolean) => {
    const deadline = Date.now() + 15000;
    while (!check()) { assert.ok(Date.now() < deadline, 'timed out'); await new Promise(r => setTimeout(r, 25)); }
  };
  const queueTask = tasks.createTask({ project_id: project.id, title: 'Execute a task' });
  try {
    await t.test('an acknowledged errand survives fetch failure and retries with its original agent', async () => {
      git(repo, 'remote', 'set-url', 'origin', path.join(temporary, 'missing-origin.git'));
      let taskId = '';
      try {
        await assert.rejects(createErrand(project.id, { title: 'Retry me', text: 'Inspect the workspace', agent_id: agent.id,
          policy: 'ask', branch_name: 'feature/retry' }, task => { taskId = task.id; }), /Git operation failed/);
        const failed = workspaces.activeWorkspace(taskId)!;
        assert.equal(failed.status, 'failed');
        const session = sessions.listSessions(project.id).find(s => s.task_id === taskId)!;
        assert.equal(session.status, 'error');
        assert.equal(session.metadata.preparation_pending, true);
        assert.match(session.reason, /missing-origin/);
        assert.equal(sessions.history(session.id).some(e => e.type === 'user'), false);
        // Repeated failures preserve the task and the session and never fall back to the main folder.
        await assert.rejects(retryErrandPreparation(taskId), /Git operation failed/);
        git(repo, 'remote', 'set-url', 'origin', remote);
        assert.equal((await post('/projects/not-this-project/tasks/' + taskId + '/retry-preparation')).status, 404);
        const retried = await post('/projects/' + project.id + '/tasks/' + taskId + '/retry-preparation');
        assert.equal(retried.status, 200);
        assert.equal((await retried.json() as { id: string }).id, taskId);
        assert.equal(workspaces.activeWorkspace(taskId)?.status, 'ready');
        assert.ok(tasks.getTask(taskId)?.base_commit);
        assert.equal(sessions.getSession(session.id).metadata.preparation_pending, false);
        assert.equal(sessions.getSession(session.id).policy, 'ask');
        await until(() => sessions.history(session.id).some(e => e.type === 'user'));
        await assert.rejects(retryErrandPreparation(taskId), /already prepared/);
      } finally { git(repo, 'remote', 'set-url', 'origin', remote); }
    });
    await t.test('a plan task survives a failed fetch and retries preparation before analysis', async () => {
      const missing = path.join(temporary, 'missing-origin.git');
      git(repo, 'remote', 'set-url', 'origin', missing);
      try {
        const createdResponse = await post('/projects/' + project.id + '/plan-tasks', {
          title: 'Planned retry', place: 'new', base_branch: 'main', branch_name: 'feature/planned-retry',
        });
        assert.equal(createdResponse.status, 202);
        const task = (await createdResponse.json() as { task: import('../../models').Task }).task;
        await until(() => workspaces.activeWorkspace(task.id)?.status === 'failed');
        const failed = workspaces.activeWorkspace(task.id)!;
        assert.match(failed.error, /missing-origin/);
        assert.equal(tasks.getTask(task.id)?.base_commit, null);
        // Starting a chat while Git is still unreachable fails without creating an error-only session.
        const offline = await post('/projects/' + project.id + '/tasks/' + task.id + '/runs', { purpose: 'analysis', agent_id: agent.id });
        assert.equal(offline.status, 409);
        assert.match((await offline.json() as { error: string }).error, /missing-origin/);
        assert.equal(sessions.listSessions(project.id).some(s => s.task_id === task.id && s.role === 'analyst'), false);
        // A failed retry keeps the task and its failed workspace.
        const rejected = await post('/projects/' + project.id + '/tasks/' + task.id + '/retry-preparation');
        assert.equal(rejected.status, 409);
        assert.equal(workspaces.activeWorkspace(task.id)?.status, 'failed');
        git(repo, 'remote', 'set-url', 'origin', remote);
        const retried = await post('/projects/' + project.id + '/tasks/' + task.id + '/retry-preparation');
        assert.equal(retried.status, 200);
        const updated = await retried.json() as { id: string; branch_name: string; base_branch: string; base_commit: string };
        assert.equal(updated.id, task.id);
        assert.equal(updated.branch_name, 'feature/planned-retry');
        assert.equal(updated.base_branch, 'main');
        assert.ok(updated.base_commit);
        assert.equal(workspaces.activeWorkspace(task.id)?.status, 'ready');
        assert.equal(workspaces.activeWorkspace(task.id)?.branch, 'feature/planned-retry');
        // The next failed workspace is retried automatically by the analysis launch.
        git(repo, 'remote', 'set-url', 'origin', missing);
        const secondResponse = await post('/projects/' + project.id + '/plan-tasks', {
          title: 'Planned auto retry', place: 'new', base_branch: 'main', branch_name: 'feature/planned-auto',
        });
        assert.equal(secondResponse.status, 202);
        const second = (await secondResponse.json() as { task: import('../../models').Task }).task;
        await until(() => workspaces.activeWorkspace(second.id)?.status === 'failed');
        git(repo, 'remote', 'set-url', 'origin', remote);
        const run = await post('/projects/' + project.id + '/tasks/' + second.id + '/runs', { purpose: 'analysis', agent_id: agent.id, mode: 'discuss' });
        assert.equal(run.status, 201);
        const { session_id } = await run.json() as { session_id: string };
        assert.equal(workspaces.activeWorkspace(second.id)?.status, 'ready');
        assert.ok(tasks.getTask(second.id)?.base_commit);
        assert.equal(sessions.getSession(session_id).role, 'analyst');
        await until(() => !['starting', 'thinking'].includes(sessions.getSession(session_id).status));
        await host.closeSession(session_id);
      } finally { git(repo, 'remote', 'set-url', 'origin', remote); }
    });
    await t.test('legacy stranded errands can be prepared without creating another task', async () => {
      const task = tasks.createTask({ project_id: project.id, kind: 'errand', title: 'Legacy stranded' });
      tasks.updateTask(task.id, { status: 'in_progress' });
      await retryErrandPreparation(task.id);
      assert.equal(workspaces.activeWorkspace(task.id)?.status, 'ready');
      assert.ok(tasks.getTask(task.id)?.base_commit);
      assert.ok(sessions.listSessions(project.id).find(s => s.task_id === task.id && s.role === 'errand'));
    });
    await t.test('queue prepares workspace before execution, reruns reuse it', async () => {
      createPlan({ task_id: queueTask.id, content: '- [ ] (p1) Implement' });
      queues.saveQueue(queues.replaceStages(queues.getQueue(queueTask.id, project.id), [{ sessions: [{ points: ['p1'], agentId: agent.id }] }]));
      const url = '/projects/' + project.id + '/tasks/' + queueTask.id + '/queue/start';
      assert.equal((await post(url)).status, 202);
      const workspace = workspaces.activeWorkspace(queueTask.id)!;
      assert.equal(workspace.status, 'ready'); assert.notEqual(workspace.path, repo);
      assert.equal(git(repo, 'branch', '--show-current'), 'main');
      const executor = sessions.listSessions(project.id).find(s => s.task_id === queueTask.id && s.role === 'executor')!;
      await until(() => sessions.getSession(executor.id).status === 'waiting');
      const report = sessions.history(executor.id).filter(e => e.type === 'assistant').map(e => e.payload.text).join('');
      assert.equal(JSON.parse(report).cwd, workspace.path);
      await getOrchestrator(queueTask.id)!.stop();
      const { workEntry } = await import('../../core/work');
      const stopped = workEntry(queueTask.id);
      assert.equal(queues.getQueue(queueTask.id, project.id).status, 'stopped');
      assert.equal(stopped.task.status, 'in_progress');
      assert.equal(stopped.state.stage, 'execution');
      assert.equal(stopped.state.counts.completed, 0);
      assert.equal(stopped.state.canCheck, true);
      assert.equal((await post(url, { branch_name: 'ignored-on-restart', auto_review: true, review_agent: { agent_id: agent.id } })).status, 202);
      assert.equal(tasks.getTask(queueTask.id)!.auto_review, true);
      assert.equal(tasks.getTask(queueTask.id)!.review_agent?.agent_id, agent.id);
      assert.equal(getOrchestrator(queueTask.id)!.queue.stages.flatMap(stage => stage.sessions).some(s => s.kind === 'review'), false, 'the automatic review follows the queue');
      assert.equal(workspaces.activeWorkspace(queueTask.id)!.id, workspace.id);
      await getOrchestrator(queueTask.id)!.stop();
    });
    await t.test('failed setup is recorded, the folder stays usable and commands report it', async () => {
      const badRepo = path.join(temporary, 'bad-repo');
      git(temporary, 'clone', remote, badRepo);
      const badProject = projects.createProject({ name: 'Bad setup', repo_path: badRepo, default_agent_id: agent.id,
        git_settings: { base_branch: 'main', workspace_setup_command: 'exit 7' } });
      const task = tasks.createTask({ project_id: badProject.id });
      createPlan({ task_id: task.id, content: '- [ ] (p1) Implement' });
      queues.saveQueue(queues.replaceStages(queues.getQueue(task.id, badProject.id), [{ sessions: [{ points: ['p1'], agentId: agent.id }] }]));
      assert.equal((await post('/projects/' + badProject.id + '/tasks/' + task.id + '/queue/start')).status, 202);
      await until(() => /code 7/.test(workspaces.activeWorkspace(task.id)!.error));
      assert.equal(workspaces.activeWorkspace(task.id)!.status, 'ready');
      await assert.rejects(workspaces.ensureWorkspaceSetup(task.id), /code 7/);
      await getOrchestrator(task.id)?.stop();
    });
    const errand = await createErrand(project.id, { text: 'Correct card spacing', agent_id: agent.id });
    await t.test('errand runs in workspace, keeps the developer\'s title and chat stays the same', async () => {
      const workspace = workspaces.activeWorkspace(errand.task.id)!;
      assert.equal(workspace.status, 'ready'); assert.ok(allowed(errand.session).includes('complete_step'));
      await until(() => sessions.history(errand.session.id).some(e => e.type === 'turn_end'));
      const report = sessions.history(errand.session.id).filter(e => e.type === 'assistant').map(e => e.payload.text).join('');
      assert.equal(JSON.parse(report).cwd, workspace.path);
      assert.equal(tasks.getTask(errand.task.id)?.title, 'Correct card spacing');
      assert.equal((await taskChat(errand.task.id)).id, errand.session.id);
    });
    await t.test('task chat is lazy, includes all steps and reports, and is reused', async () => {
      const executor = sessions.createSession({ project_id: project.id, task_id: queueTask.id, agent_id: agent.id,
        role: 'executor', policy: 'allow-all', step_ids: ['p1'] });
      sessions.updateSession(executor.id, { status: 'complete', reason: 'Implemented requested behavior' });
      const chat = await taskChat(queueTask.id);
      assert.equal(chat.role, 'task-chat');
      // The briefing only points at the tool; the context itself is read on demand.
      assert.match(String(chat.metadata.briefing), /get_task_context/);
      assert.doesNotMatch(String(chat.metadata.briefing), /Implemented requested behavior/);
      const context = await taskContextFor(queueTask.id);
      assert.match(JSON.stringify(context.executor_reports), /Implemented requested behavior/);
      assert.match(context.plan, /Implement/);
      assert.equal((await taskChat(queueTask.id)).id, chat.id);
      assert.equal(chat.agent_id, agent.id, 'the first follow-up agent is the executor\'s');
      // Replacing starts a new agent; later rounds go to it, the old chat stays.
      sessions.updateSession(chat.id, { status: 'ready' });
      const replaced = await taskChat(queueTask.id, agent.id, { replace: true });
      assert.notEqual(replaced.id, chat.id); assert.equal(replaced.role, 'task-chat');
      assert.equal((await taskChat(queueTask.id)).id, replaced.id);
      assert.equal((await taskChat(errand.task.id, undefined, { replace: true })).id, errand.session.id, 'an errand changes its agent in place');
      const fixer = await createAgent({ name: 'Fixer fixture', command: process.execPath, acp_command: process.execPath,
        acp_args: [path.resolve('server/tests/support/mock-acp-agent.mjs')] });
      const previous = projects.getProject(project.id)?.git_settings ?? {};
      await projects.updateProject(project.id, { git_settings: {
        ...previous, fixer_agent_id: fixer.id, fixer_agent_model: 'fixer-model', fixer_agent_effort: 'high' } });
      try {
        sessions.updateSession(replaced.id, { status: 'ready' });
        const configured = await taskChat(queueTask.id, undefined, { replace: true });
        assert.equal(configured.agent_id, fixer.id, 'the first follow-up agent comes from the fixer settings');
        assert.equal(configured.model, 'fixer-model');
        assert.equal(configured.metadata.reasoningEffort, 'high');
        assert.equal((await taskChat(queueTask.id)).id, configured.id);
        sessions.updateSession(configured.id, { status: 'ready' });
        const explicit = await taskChat(queueTask.id, agent.id, { replace: true });
        assert.equal(explicit.agent_id, agent.id, 'an explicit pick overrides the fixer settings');
      } finally { await projects.updateProject(project.id, { git_settings: previous }); }
    });
    await t.test('manual reviews retain rounds including rejected, fixed and empty results', async () => {
      const task = errand.task, workspace = workspaces.activeWorkspace(task.id)!;
      fs.writeFileSync(path.join(workspace.path, 'code.txt'), 'changed\n');
      let chat = await taskReview.launchIndependentReview(task.id);
      assert.equal(chat.role, 'task-reviewer'); assert.equal(chat.policy, 'read-only');
      assert.equal(getOrchestrator(task.id), undefined);
      await assert.rejects(taskReview.launchIndependentReview(task.id), /уже/);
      const finding = await taskReview.addTaskRemark(chat, { scope: 'line', kind: 'fix', file: 'code.txt', line_start: 1, text: 'Reject this' });
      const fix = await taskReview.addTaskRemark(chat, { scope: 'file', kind: 'fix', file: 'code.txt', text: 'Correct spacing' });
      await taskReview.submitTaskReview(sessions.getSession(chat.id), 'Two findings');
      await host.closeSession(chat.id);
      const service = reviews(workspace.id);
      await service.closeItem(project.id, finding.review.id, finding.item.id, 'reject');
      createReviewStore().updateItem(fix.item.id, { status: 'done', closed: true });
      chat = await taskReview.launchIndependentReview(task.id);
      const brief = await taskReview.taskReviewBrief(chat);
      assert.equal(brief.rounds.length, 2);
      assert.ok(brief.existing_review.items.some(i => i.id === finding.item.id && i.status === 'rejected'));
      assert.ok(brief.existing_review.items.some(i => i.id === fix.item.id && i.status === 'done'));
      await taskReview.submitTaskReview(sessions.getSession(chat.id), 'No new findings');
      await host.closeSession(chat.id);
      assert.equal((await service.current(project.id)).rounds.length, 2);
    });
    await t.test('a review covers the chosen range, uses the picked agent and carries the developer\'s words', async () => {
      const task = errand.task;
      sessions.addEvent(errand.session.id, 'user', { text: 'Please change the spacing in code.txt' });
      sessions.updateSession(errand.session.id, { metadata: { ...sessions.getSession(errand.session.id).metadata, review_agent: { agent_id: agent.id, model: '', effort: '' } } });
      const chat = await taskReview.launchIndependentReview(task.id, { mode: 'worktree', context: 'Look at the spacing' });
      assert.equal(chat.agent_id, agent.id);
      const brief = await taskReview.taskReviewBrief(chat);
      assert.equal(brief.range.mode, 'worktree');
      assert.equal(brief.developer_context, 'Look at the spacing');
      assert.match(JSON.stringify(brief.developer_requests), /change the spacing/);
      assert.match(JSON.stringify(brief.changes), /changed/);
      await taskReview.submitTaskReview(sessions.getSession(chat.id), 'Range review');
      await host.closeSession(chat.id);
      await assert.rejects(taskReview.launchIndependentReview(task.id, { mode: 'branch' }), /ветку/);
    });
    await t.test('review remarks go to the existing task/errand chat', async () => {
      for (const task of [queueTask, errand.task]) {
        const service = reviews(workspaces.activeWorkspace(task.id)!.id);
        const draft = await service.addDraft(project.id, { scope: 'file', kind: 'fix', file: 'code.txt', text: 'Please fix' }, 'task', task.id);
        const expected = await taskChat(task.id);
        const result = await post('/projects/' + project.id + '/tasks/' + task.id + '/check/send', { item_ids: [draft.item.id] });
        assert.equal(result.status, 200);
        assert.equal((await result.json() as { id: string }).id, expected.id);
        await until(() => ['ready', 'complete'].includes(sessions.getSession(expected.id).status));
        assert.equal((await service.getAgentReview(sessions.getSession(expected.id))).assigned[0].id, draft.item.id);
      }
    });
    await t.test('one-line HTTP creation returns immediately with a task and starts its agent in background', async () => {
      const response = await post('/projects/' + project.id + '/errands', { text: 'Created through one line', agent_id: agent.id });
      assert.equal(response.status, 202);
      const payload = await response.json() as { task: import('../../models').Task; session?: unknown };
      assert.equal(payload.task.kind, 'errand'); assert.equal(payload.task.status, 'in_progress');
      assert.equal(payload.session, undefined);
      const chat = () => sessions.listSessions(project.id).find(s => s.task_id === payload.task.id && s.role === 'errand');
      await until(() => !!chat() && sessions.history(chat()!.id).some(e => e.type === 'turn_end'));
      assert.equal(workspaces.activeWorkspace(payload.task.id)!.status, 'ready');
      const { workEntry } = await import('../../core/work');
      assert.equal(chat()?.metadata.work_done, undefined);
      assert.equal(workEntry(payload.task.id).state.canCheck, false);
    });
    await t.test('an errand from a number and description waits for the request in its chat', async () => {
      const errand = await createErrand(project.id, { title: 'Profile layout', external_key: 'PROJ-7', agent_id: agent.id, policy: 'ask', branch_name: 'fix/profile-layout' });
      assert.equal(errand.task.title, 'Profile layout'); assert.equal(errand.task.external_key, 'PROJ-7');
      assert.equal(workspaces.activeWorkspace(errand.task.id)?.branch, 'fix/profile-layout');
      assert.equal(errand.session.policy, 'ask');
      const { workEntry } = await import('../../core-services').then(() => import('../../core/work'));
      assert.equal(workEntry(errand.task.id).state.text, 'Напишите агенту, что сделать');
      assert.equal(workEntry(errand.task.id).state.canCheck, false);
      assert.equal(sessions.history(errand.session.id).some(e => e.type === 'user'), false);
      await assert.rejects(createErrand(project.id, { agent_id: agent.id }), /номер задачи или описание/);
    });
    await t.test('an existing branch gets its own folder; the main folder takes one work at a time', async () => {
      git(repo, 'branch', 'feature/existing');
      const existing = await createErrand(project.id, { title: 'Continue', agent_id: agent.id, place: 'existing', branch: 'feature/existing' });
      assert.equal(workspaces.activeWorkspace(existing.task.id)?.branch, 'feature/existing');
      const main = await createErrand(project.id, { title: 'Here', agent_id: agent.id, place: 'existing', branch: git(repo, 'branch', '--show-current') });
      assert.equal(workspaces.activeWorkspace(main.task.id), null);
      assert.equal(await workspaces.rootForSession(main.session), project.repo_path);
      await assert.rejects(createErrand(project.id, { title: 'Second', agent_id: agent.id, place: 'main' }), /основной папке уже идёт работа/);
      tasks.updateTask(main.task.id, { closed_at: new Date().toISOString(), status: 'done' });
    });
    await t.test('a task with a plan gets its branch and review agent at creation and one automatic review after its queue', async t => {
      const { updateProject, getProject } = await import('../../core/projects');
      const library = await import('../../core/settings');
      const previous = getProject(project.id)?.git_settings ?? {};
      const skill = await library.saveLibraryItem({ type: 'review-skill', slug: 'manual', title: 'Manual review', scope: 'project', targets: [project.id] });
      await updateProject(project.id, { git_settings: { ...previous, review_skill_id: skill.id } });
      t.after(async () => { await updateProject(project.id, { git_settings: previous }); await library.removeLibraryItem(skill.id); });
      assert.equal(library.resolveReviewSkill(project.id)?.id, skill.id);
      git(repo, 'branch', 'feature/planned');
      const response = await post('/projects/' + project.id + '/plan-tasks', { title: 'Planned', place: 'existing', branch: 'feature/planned',
        auto_review: true, review_agent: { agent_id: agent.id } });
      assert.equal(response.status, 202);
      const { task } = await response.json() as { task: import('../../models').Task };
      assert.equal(task.kind, 'task'); assert.deepEqual(task.review_agent, { agent_id: agent.id, model: '', effort: '' });
      await until(() => workspaces.activeWorkspace(task.id)?.status === 'ready' && !!tasks.getTask(task.id)!.base_commit);
      assert.equal(workspaces.activeWorkspace(task.id)!.branch, 'feature/planned');
      fs.writeFileSync(path.join(workspaces.activeWorkspace(task.id)!.path, 'planned.txt'), 'done\n');
      const { broadcast } = await import('../../core-services').then(() => import('../../core/shared'));
      const reviewers = () => sessions.listSessions(project.id).filter(s => s.task_id === task.id && s.role === 'task-reviewer');
      broadcast({ type: 'queue_finished', taskId: task.id, projectId: project.id, failed: 0 });
      await until(() => reviewers().length === 1);
      assert.equal(reviewers()[0].agent_id, agent.id);
      assert.equal(reviewers()[0].metadata.task_review_skill, null);
      broadcast({ type: 'queue_finished', taskId: task.id, projectId: project.id, failed: 0 });
      await new Promise(resolve => setTimeout(resolve, 100));
      assert.equal(reviewers().length, 1, 'a later queue run is a follow-up');
      await until(() => sessions.getSession(reviewers()[0].id).status === 'thinking');
      await taskReview.submitTaskReview(reviewers()[0], 'Plan review complete');
      await host.closeSession(reviewers()[0].id);
    });
    await t.test('errand discussions do not complete work; explicit completion starts one automatic review', async () => {
      const errand = await createErrand(project.id, { text: 'Let us discuss the change', agent_id: completionAgent.id,
        auto_review: true, review_agent: { agent_id: agent.id } });
      const id = errand.session.id;
      const reviewers = () => sessions.listSessions(project.id).filter(s => s.task_id === errand.task.id && s.role === 'task-reviewer');
      const { workEntry } = await import('../../core/work');
      await until(() => sessions.getSession(id).status === 'ready' && sessions.history(id).some(e => e.type === 'turn_end'));
      fs.writeFileSync(path.join(workspaces.activeWorkspace(errand.task.id)!.path, 'code.txt'), 'changed before completion\n');
      for (const text of ['Which approach should we use?', 'Here is the progress so far']) {
        await host.sendPrompt(id, [{ type: 'text', text }]);
        await until(() => sessions.getSession(id).status === 'ready' && sessions.history(id).some(e => e.type === 'turn_end'));
        assert.equal(sessions.getSession(id).metadata.work_done, undefined);
        assert.equal(workEntry(errand.task.id).state.canCheck, false);
        assert.equal(reviewers().length, 0);
      }
      await host.sendPrompt(id, [{ type: 'text', text: 'Use the complete_step tool now' }]);
      await until(() => reviewers().length === 1 && sessions.getSession(reviewers()[0].id).status === 'thinking');
      assert.equal(sessions.getSession(id).status, 'complete');
      assert.equal(sessions.getSession(id).reason, 'Done');
      assert.equal(sessions.getSession(id).metadata.work_done, true);
      assert.equal(workEntry(errand.task.id).state.canCheck, true);
      const events = sessions.history(id);
      assert.ok(events.find(e => e.type === 'complete_step')!.seq < events.filter(e => e.type === 'turn_end').at(-1)!.seq);
      await taskReview.submitTaskReview(reviewers()[0], 'Automatic review complete');
      await host.closeSession(reviewers()[0].id);
      for (const text of ['Another discussion', 'Use the complete_step tool again']) {
        const turns = sessions.history(id).filter(e => e.type === 'turn_end').length;
        await host.sendPrompt(id, [{ type: 'text', text }]);
        assert.equal(workEntry(errand.task.id).state.stage, 'check', 'follow-up activity keeps execution completed');
        await until(() => sessions.history(id).filter(e => e.type === 'turn_end').length > turns);
        host.sessionSignals.emit('turn_end', id);
        assert.equal(reviewers().length, 1);
        assert.equal(workEntry(errand.task.id).state.stage, 'check');
        assert.equal(sessions.history(id).filter(e => e.type === 'complete_step').length, 1, 'follow-ups never create another completion card');
      }
    });
    await t.test('errand automatic review runs its saved reviewers in order with their own skills and contexts', async () => {
      const library = await import('../../core-services').then(() => import('../../core/settings'));
      const skill = await library.saveLibraryItem({ type: 'review-skill', slug: 'errand-reviewers', title: 'Errand review skill', scope: 'project', targets: [project.id] });
      const secondAgent = await createAgent({ name: 'Second review fixture', command: process.execPath, acp_command: process.execPath,
        acp_args: [path.resolve('server/tests/support/mock-acp-agent.mjs'), '--hold-task-review'] });
      const previous = projects.getProject(project.id)?.git_settings ?? {};
      await projects.updateProject(project.id, { git_settings: { ...previous, review_skill_id: skill.id } });
      let errandTaskId = '';
      try {
        await assert.rejects(createErrand(project.id, { title: 'Bad reviewers', agent_id: agent.id, review_reviewers: 'x' as never }), /Invalid review_reviewers/);
        await assert.rejects(createErrand(project.id, { title: 'Bad reviewer', agent_id: agent.id, review_reviewers: [{ agent_id: '' }] }), /Invalid reviewer/);
        await assert.rejects(createErrand(project.id, { title: 'Bad context', agent_id: agent.id, review_context: 42 as never }), /Invalid review_context/);
        const errand = await createErrand(project.id, {
          text: 'Let us discuss the change first', agent_id: completionAgent.id, auto_review: true,
          review_reviewers: [
            { agent_id: agent.id, skill_id: skill.id },
            { agent_id: secondAgent.id, skill_id: '', context: 'Own reviewer note' },
            { agent_id: agent.id, skill_id: skill.id },
          ],
          review_context: 'Shared errand note',
        });
        errandTaskId = errand.task.id;
        const saved = tasks.getTask(errand.task.id)!;
        assert.deepEqual(saved.review_reviewers, [
          { agent_id: agent.id, model: '', effort: '', skill_id: skill.id },
          { agent_id: secondAgent.id, model: '', effort: '', skill_id: '', context: 'Own reviewer note' },
          { agent_id: agent.id, model: '', effort: '', skill_id: skill.id },
        ]);
        assert.equal(saved.review_context, 'Shared errand note');
        assert.deepEqual(saved.review_agent, { agent_id: agent.id, model: '', effort: '' });
        const id = errand.session.id;
        const reviewers = () => sessions.listSessions(project.id).filter(s => s.task_id === errand.task.id && s.role === 'task-reviewer').reverse();
        await until(() => sessions.getSession(id).status === 'ready' && sessions.history(id).some(e => e.type === 'turn_end'));
        fs.writeFileSync(path.join(workspaces.activeWorkspace(errand.task.id)!.path, 'code.txt'), 'errand multi review\n');
        await host.sendPrompt(id, [{ type: 'text', text: 'Use the complete_step tool now' }]);
        await until(() => reviewers().length === 1 && sessions.getSession(reviewers()[0].id).status === 'thinking');
        const first = sessions.getSession(reviewers()[0].id);
        assert.equal(first.agent_id, agent.id);
        assert.equal((first.metadata.task_review_skill as { id?: string } | null)?.id, skill.id);
        assert.equal((await taskReview.taskReviewBrief(first)).developer_context, 'Shared errand note');
        await taskReview.submitTaskReview(first, 'First reviewer done');
        await host.closeSession(first.id);
        host.sessionSignals.emit('turn_end', first.id);
        await until(() => reviewers().length === 2 && sessions.getSession(reviewers()[1].id).status === 'thinking');
        const second = sessions.getSession(reviewers()[1].id);
        assert.equal(second.agent_id, secondAgent.id);
        assert.equal(second.metadata.task_review_skill, null);
        assert.equal((await taskReview.taskReviewBrief(second)).developer_context, 'Own reviewer note');
        await taskReview.submitTaskReview(second, 'Second reviewer done');
        await host.closeSession(second.id);
        host.sessionSignals.emit('turn_end', second.id);
        await until(() => reviewers().length === 3 && sessions.getSession(reviewers()[2].id).status === 'thinking');
        const third = sessions.getSession(reviewers()[2].id);
        assert.equal(third.agent_id, agent.id);
        assert.equal((third.metadata.task_review_skill as { id?: string } | null)?.id, skill.id);
        assert.equal((await taskReview.taskReviewBrief(third)).developer_context, 'Shared errand note');
        await taskReview.submitTaskReview(third, 'Third reviewer done');
        await host.closeSession(third.id);
        await until(() => sessions.getSession(third.id).status === 'complete');
        const current = await reviews(workspaces.activeWorkspace(errand.task.id)!.id).current(project.id);
        assert.equal(current.rounds.length, 3);
      } finally {
        for (const reviewer of sessions.listSessions(project.id).filter(s => s.task_id === errandTaskId && s.role === 'task-reviewer'))
          await host.closeSession(reviewer.id).catch(() => {});
        await projects.updateProject(project.id, { git_settings: previous });
        await library.removeLibraryItem(skill.id);
      }
    });
    await t.test('explicit completion without automatic review still marks the work ready for checking', async () => {
      const errand = await createErrand(project.id, { text: 'Use the complete_step tool', agent_id: completionAgent.id, auto_review: false });
      await until(() => sessions.getSession(errand.session.id).metadata.work_done === true);
      const { workEntry } = await import('../../core/work');
      assert.equal(workEntry(errand.task.id).state.canCheck, true);
      assert.equal(sessions.listSessions(project.id).filter(s => s.task_id === errand.task.id && s.role === 'task-reviewer').length, 0);
    });
    for (const outcome of ['cancelled', 'error'] as const) {
      await t.test((outcome === 'error' ? 'An error' : 'A cancelled') + ' completion turn does not start review or mark work done', async () => {
        const errand = await createErrand(project.id, { text: 'Let us discuss first', agent_id: completionAgent.id,
          auto_review: true, review_agent: { agent_id: agent.id } });
        const id = errand.session.id;
        await until(() => sessions.getSession(id).status === 'ready' && sessions.history(id).some(e => e.type === 'turn_end'));
        fs.writeFileSync(path.join(workspaces.activeWorkspace(errand.task.id)!.path, 'code.txt'), 'unfinished\n');
        await host.sendPrompt(id, [{ type: 'text', text: (outcome === 'cancelled' ? 'hold' : 'fail') + ' after complete_step tool' }]);
        if (outcome === 'cancelled') {
          await until(() => sessions.getSession(id).status === 'complete');
          assert.equal(sessions.getSession(id).metadata.work_done, undefined, 'completion waits for the turn to finish');
          assert.equal(sessions.listSessions(project.id).filter(s => s.task_id === errand.task.id && s.role === 'task-reviewer').length, 0);
          await host.cancelSession(id);
          await until(() => sessions.history(id).filter(e => e.type === 'turn_end').at(-1)?.payload.stopReason === 'cancelled');
        } else await until(() => sessions.getSession(id).status === 'error');
        assert.equal(sessions.getSession(id).metadata.work_done, undefined);
        assert.equal(sessions.listSessions(project.id).filter(s => s.task_id === errand.task.id && s.role === 'task-reviewer').length, 0);
        await host.sendPrompt(id, [{ type: 'text', text: 'Let us clarify the unfinished work' }]);
        await until(() => sessions.getSession(id).status === 'ready' && sessions.history(id).some(e => e.type === 'turn_end'));
        assert.equal(sessions.getSession(id).metadata.work_done, undefined, 'a later discussion cannot complete the interrupted work');
      });
    }
    await t.test('group errands and tasks use group folder without workspaces', async () => {
      const group = projects.createProject({ name: 'Group', kind: 'group', default_agent_id: agent.id });
      const errand = await createErrand(group.id, { text: 'Group work', agent_id: agent.id });
      assert.equal(workspaces.activeWorkspace(errand.task.id), null);
      await until(() => sessions.history(errand.session.id).some(e => e.type === 'turn_end'));
      assert.equal(await workspaces.rootForSession(errand.session), group.repo_path);
      const reviewer = await taskReview.launchIndependentReview(errand.task.id);
      const finding = await taskReview.addTaskRemark(reviewer, { scope: 'general', kind: 'fix', text: 'Review group work' });
      await taskReview.submitTaskReview(sessions.getSession(reviewer.id), 'Group review');
      await host.closeSession(reviewer.id);
      const check = await fetch(base + '/projects/' + group.id + '/tasks/' + errand.task.id + '/check');
      assert.equal(check.status, 200);
      const sent = await post('/projects/' + group.id + '/tasks/' + errand.task.id + '/check/send', { item_ids: [finding.item.id] });
      assert.equal(sent.status, 200);
      await until(() => sessions.getSession(errand.session.id).status === 'ready');
      assert.equal((await reviews(undefined, errand.task.id).getAgentReview(sessions.getSession(errand.session.id))).assigned[0].id, finding.item.id);
      const task = tasks.createTask({ project_id: group.id });
      await prepareWork(task.id);
      assert.equal(workspaces.activeWorkspace(task.id), null);
    });
  } finally {
    await getOrchestrator(queueTask.id)?.stop();
    const { stopWatchPlanFile } = await import('../../core-services').then(() => import('../../core/preparation/plan-file'));
    const { stopWatchAnalysis } = await import('../../core-services').then(() => import('../../core/tasks/task-files'));
    for (const project of projects.listProjects()) for (const task of tasks.listTasks(project.id)) { stopWatchPlanFile(task.id); stopWatchAnalysis(task.id); }
    await until(() => !sessions.listSessions().some(s => s.title === 'Название поручения' && ['starting', 'thinking'].includes(s.status)));
    await host.shutdownSessions();
    server.closeAllConnections(); await new Promise<void>(resolve => server.close(() => resolve()));
    if (previousUrl === undefined) delete process.env.PLANGENT_URL; else process.env.PLANGENT_URL = previousUrl;
    getDb().close();
  }
});
