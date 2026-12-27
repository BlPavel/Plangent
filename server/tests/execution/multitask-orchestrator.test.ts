import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import express from 'express';

test('multitask orchestrator: two-phase start, lazy links, parallel stage, step context, reviews, hooks and L2 handoff', async t => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-multitask-orchestrator-'));
  process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');
  const git = (cwd: string, ...args: string[]) => {
    assert.ok(!path.relative(temporary, cwd).startsWith('..'));
    return execFileSync('git', ['-c', 'core.autocrlf=false', ...args], {
      cwd, encoding: 'utf8', windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'],
    }).trim();
  };
  const writeFiles = (root: string, files: Record<string, string>) => {
    for (const [relative, content] of Object.entries(files)) {
      const target = path.join(root, ...relative.split('/'));
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.writeFileSync(target, content);
    }
  };
  const makeRepo = (name: string, files: Record<string, string>) => {
    const repos = path.join(temporary, 'repos');
    fs.mkdirSync(repos, { recursive: true });
    const remote = path.join(repos, name + '-origin.git');
    const repo = path.join(repos, name);
    git(repos, 'init', '--bare', remote);
    fs.mkdirSync(repo, { recursive: true });
    git(repo, 'init', '-b', 'main');
    git(repo, 'config', 'user.name', 'Multitask Orchestrator');
    git(repo, 'config', 'user.email', 'multitask-orchestrator@example.invalid');
    git(repo, 'config', 'core.autocrlf', 'false');
    writeFiles(repo, files);
    git(repo, 'add', '.');
    git(repo, 'commit', '-m', 'Initial fixture');
    git(repo, 'remote', 'add', 'origin', remote);
    git(repo, 'push', '-u', 'origin', 'main');
    return repo;
  };

  let closeDb: (() => void) | undefined;
  try {
    await import('../../core-services');
    const schema = await import('../../infrastructure/db/schema');
    closeDb = schema.closeDb;
    const projects = await import('../../core/projects');
    const tasks = await import('../../core/tasks');
    const workspaces = await import('../../core/workspaces');
    const preparation = await import('../../core/preparation');
    const execution = await import('../../core/execution');
    const deviations = await import('../../core/execution/deviations');
    const agents = await import('../../core/agents');
    const host = await import('../../core/agents/sessions/host');
    const permissions = await import('../../core/agents/sessions/permissions');
    const taskReview = await import('../../core/review/code/task-review');
    const { sessionMcpConfig, mcpRouter } = await import('../../api/mcp/server');
    const { orchestratorRouter } = await import('../../api/http/routes/orchestrator');
    const { getDb } = schema;
    agents.initSessions();
    execution.initQueues();
    host.configureSessionHost({ mcp: sessionMcpConfig });

    const app = express();
    app.use(express.json());
    app.use('/mcp', mcpRouter);
    app.use('/api/projects/:projectId/tasks/:taskId', orchestratorRouter);
    const server = app.listen(0, '127.0.0.1');
    await once(server, 'listening');
    const base = 'http://127.0.0.1:' + (server.address() as { port: number }).port;
    const previousUrl = process.env.PLANGENT_URL;
    process.env.PLANGENT_URL = base;
    const post = (url: string, body: object = {}) => fetch(base + url, {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body),
    });
    const put = (url: string, body: object = {}) => fetch(base + url, {
      method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body),
    });
    const until = async (check: () => boolean, message = 'timed out') => {
      const deadline = Date.now() + 20_000;
      while (!check()) {
        assert.ok(Date.now() < deadline, message);
        await new Promise(resolve => setTimeout(resolve, 25));
      }
    };

    const mockPath = path.resolve('server/tests/support/mock-acp-agent.mjs');
    const makeAgent = async (name: string, args: string[] = []) => await agents.createAgent({
      name, command: process.execPath, acp_command: process.execPath, acp_args: [mockPath, ...args],
    });
    const plainAgent = await makeAgent('Plain executor');
    const holdExecutorAgent = await makeAgent('Hold executor', ['--hold-executor']);
    const holdReviewAgent = await makeAgent('Hold reviewer', ['--hold-task-review']);

    const group = projects.createProject({ kind: 'group', name: 'Multitask Group', repo_path: path.join(temporary, 'group') });
    fs.mkdirSync(group.repo_path, { recursive: true });
    const repoA = makeRepo('repo-a', { 'contract.txt': 'contract v1\n', 'a.txt': 'A\n' });
    const repoB = makeRepo('repo-b', { 'b.txt': 'B\n' });
    const repoC = makeRepo('repo-c', { 'c.txt': 'C\n' });
    const projectA = projects.createProject({ name: 'Repo A', key: 'repo-a', repo_path: repoA, group_id: group.id, default_agent_id: plainAgent.id,
      git_settings: { base_branch: 'main', workspace_ports: ['PORT=3101'] } });
    const projectB = projects.createProject({ name: 'Repo B', key: 'repo-b', repo_path: repoB, group_id: group.id, default_agent_id: plainAgent.id,
      git_settings: { base_branch: 'main', workspace_ports: ['PORT=4101'] } });
    const projectC = projects.createProject({ name: 'Repo C', key: 'repo-c', repo_path: repoC, group_id: group.id, default_agent_id: plainAgent.id,
      git_settings: { base_branch: 'main', workspace_ports: ['PORT=5101'] } });
    const l2Agent = await makeAgent('L2 recorder', ['--l2-record', projectB.id]);
    const l2EscalateAgent = await makeAgent('L2 escalation', ['--l2-escalate']);

    const afterComplete = 'node -e "const fs=require(\'fs\'),path=require(\'path\');'
      + 'fs.writeFileSync(path.join(process.env.PLANGENT_SHARED_DIR,\'after-complete.txt\'),\'done\');console.log(\'after-complete-ran\')"';
    const beforeStart = 'node -e "const fs=require(\'fs\');'
      + 'fs.writeFileSync(\'before-start.txt\',String(process.env.PLANGENT_UPSTREAM_REPO_A_DIR||\'missing\'));console.log(\'before-start-ran\')"';
    const beforeStartFail = 'node -e "console.log(\'hook-fail-output\');process.exit(7)"';
    const afterCompleteFail = 'node -e "console.log(\'after-complete-fail-output\');process.exit(9)"';
    const linkAB = projects.createGroupRepoLink(group.id, {
      upstream_project_id: projectA.id,
      target_project_id: projectB.id,
      copy_files: [{ from: 'contract.txt', to: 'contracts/contract.txt' }],
      before_start: beforeStart,
      after_complete: afterComplete,
    });
    projects.createGroupRepoLink(group.id, {
      upstream_project_id: projectB.id,
      target_project_id: projectC.id,
      copy_files: [{ from: 'b.txt', to: 'leaked-from-b.txt' }],
      before_start: 'node -e "require(\'fs\').writeFileSync(\'leaked-before-start.txt\',\'leak\')"',
      after_complete: 'node -e "require(\'fs\').writeFileSync(\'leaked-after-complete.txt\',\'leak\')"',
    });

    const planAB = [
      '## Repo A @repo:repo-a',
      '- [ ] (p1) Implement A',
      '## Repo B @repo:repo-b',
      '- [ ] (p2) Implement B',
    ].join('\n');
    const planABC = [
      '## Repo A @repo:repo-a',
      '- [ ] (p1) Implement A',
      '## Repo B @repo:repo-b',
      '- [ ] (p2) Implement B',
      '## Repo C @repo:repo-c',
      '- [ ] (p3) Implement C',
    ].join('\n');
    const planA = '## Repo A @repo:repo-a\n- [ ] (p1) Implement A';

    const queueWith = (taskId: string, stages: { sessions: Record<string, unknown>[]; pauseAfter?: boolean }[]) => {
      const queue = execution.replaceStages(execution.getQueue(taskId, group.id), stages as never);
      execution.saveQueue(queue);
      return queue;
    };

    const orchestrators: InstanceType<typeof execution.Orchestrator>[] = [];
    try {
      await t.test('createWorkspace modes reject existing new and missing existing branches', async () => {
        const task = tasks.createTask({ project_id: projectA.id, title: 'Mode check' });
        await assert.rejects(workspaces.createWorkspace(task.id, { branch: 'main', base: 'main', mode: 'new' }),
          (error: unknown) => error instanceof Error && (error as { status?: number }).status === 409);
        assert.equal(workspaces.activeWorkspace(task.id), null);
        await assert.rejects(workspaces.createWorkspace(task.id, { branch: 'missing-branch', base: 'main', mode: 'existing' }),
          (error: unknown) => error instanceof Error && (error as { status?: number }).status === 409);
        assert.equal(workspaces.activeWorkspace(task.id), null);
        git(repoA, 'branch', 'feature/existing-mode');
        const existing = await workspaces.createWorkspace(task.id, { branch: 'feature/existing-mode', base: 'main', mode: 'existing' });
        assert.equal(existing.status, 'ready');
        assert.equal(existing.branch, 'feature/existing-mode');
        await workspaces.removeWorkspace(existing.id, { discard: true });
        await tasks.deleteTask(task.id, { discard: true });
      });

      await t.test('branches saved at group task creation are used at first start', async () => {
        const planTasks = await import('../../core/work/plan-tasks');
        const saved = await planTasks.createPlanTask(group.id, {
          title: 'Saved branches task',
          external_key: 'SAVED-BRANCHES',
          repo_branches: [
            { project_id: projectA.id, place: 'new', branch_name: 'feature/saved-a', base_branch: 'main' },
            { project_id: projectB.id, place: 'existing', branch: 'feature/saved-b' },
            { project_id: projectC.id, place: 'new', branch_name: 'feature/saved-unused', base_branch: 'main' },
          ],
        });
        assert.deepEqual(tasks.getTask(saved.id)?.repo_branches, [
          { project_id: projectA.id, place: 'new', branch_name: 'feature/saved-a', base_branch: 'main' },
          { project_id: projectB.id, place: 'existing', branch: 'feature/saved-b' },
          { project_id: projectC.id, place: 'new', branch_name: 'feature/saved-unused', base_branch: 'main' },
        ]);
        git(repoB, 'branch', 'feature/saved-b');
        preparation.createPlan({ task_id: saved.id, content: planAB });
        queueWith(saved.id, [
          { sessions: [{ agentId: plainAgent.id, points: ['p1'], projectId: projectA.id }] },
          { sessions: [{ agentId: plainAgent.id, points: ['p2'], projectId: projectB.id }] },
        ]);
        const savedOrch = new execution.Orchestrator(execution.getQueue(saved.id, group.id));
        orchestrators.push(savedOrch);
        await savedOrch.start();
        const savedRecords = tasks.listMultitaskRepoRecords(saved.id);
        assert.deepEqual(savedRecords.map(record => record.project_id).sort(), [projectA.id, projectB.id].sort());
        const childA = tasks.getTask(savedRecords.find(record => record.project_id === projectA.id)!.child_task_id)!;
        const childB = tasks.getTask(savedRecords.find(record => record.project_id === projectB.id)!.child_task_id)!;
        assert.equal(workspaces.activeWorkspace(childA.id)?.branch, 'feature/saved-a');
        assert.equal(workspaces.activeWorkspace(childA.id)?.base_branch, 'main');
        assert.equal(workspaces.activeWorkspace(childB.id)?.branch, 'feature/saved-b');
        assert.equal(git(repoC, 'branch', '--list', 'feature/saved-unused'), '');
        await savedOrch.stop();
      });

      await t.test('queue validation rejects sessions without a projectId and points from another repository', async () => {
        const task = tasks.createTask({ project_id: group.id, title: 'Queue validation' });
        preparation.createPlan({ task_id: task.id, content: planAB });
        assert.throws(() => execution.replaceStages(execution.getQueue(task.id, group.id), [
          { sessions: [{ agentId: plainAgent.id, points: ['p1'] }] },
        ]), (error: unknown) => error instanceof Error && (error as { status?: number }).status === 400);
        assert.throws(() => execution.replaceStages(execution.getQueue(task.id, group.id), [
          { sessions: [{ agentId: plainAgent.id, points: ['p2'], projectId: projectA.id }] },
        ]), (error: unknown) => error instanceof Error && (error as { status?: number }).status === 400);
        const valid = execution.replaceStages(execution.getQueue(task.id, group.id), [
          { sessions: [{ agentId: plainAgent.id, points: ['p1'], projectId: projectA.id }] },
        ]);
        assert.equal(valid.stages[0].sessions[0].projectId, projectA.id);
      });

      await t.test('phase 1 rolls back created worktrees and records on a later repository failure', async () => {
        const task = tasks.createTask({ project_id: group.id, title: 'Rollback task' });
        preparation.createPlan({ task_id: task.id, content: planAB });
        const queue = execution.replaceStages(execution.getQueue(task.id, group.id), [
          { sessions: [{ agentId: plainAgent.id, points: ['p1'], projectId: projectA.id }] },
          { sessions: [{ agentId: plainAgent.id, points: ['p2'], projectId: projectB.id }] },
        ]);
        const orch = new execution.Orchestrator(queue);
        await assert.rejects(orch.start({
          repo_branches: [
            { project_id: projectA.id, place: 'new', branch_name: 'rollback-a', base_branch: 'main' },
            { project_id: projectB.id, place: 'existing', branch: 'missing-rollback-branch' },
          ],
        }), (error: unknown) => error instanceof Error && (error as { status?: number }).status === 409);
        assert.deepEqual(tasks.listMultitaskRepoRecords(task.id), []);
        assert.equal(fs.existsSync(workspaces.sharedDirPath(task.id)), false);
        assert.equal(git(repoA, 'branch', '--list', 'rollback-a'), '');
        const children = getDb().prepare('SELECT count(*) AS count FROM tasks WHERE parent_task_id=?').get(task.id) as { count: number };
        assert.equal(children.count, 0);
      });

      await t.test('two-phase start, lazy links, parallel stage, L2 handoff and child step context', async () => {
        const task = tasks.createTask({ project_id: group.id, title: 'Main multitask', auto_review: false });
        preparation.createPlan({ task_id: task.id, content: planABC });
        queueWith(task.id, [
          { sessions: [{ agentId: holdExecutorAgent.id, points: ['p1'], projectId: projectA.id }] },
          { sessions: [
            { agentId: plainAgent.id, points: ['p2'], projectId: projectB.id },
            { agentId: plainAgent.id, points: ['p3'], projectId: projectC.id },
          ] },
        ]);
        const queue = execution.getQueue(task.id, group.id);
        queue.orchestrator = { enabled: true, agentId: l2Agent.id };
        execution.saveQueue(queue);
        const started = post(`/api/projects/${group.id}/tasks/${task.id}/queue/start`, {
          repo_branches: [
            { project_id: projectA.id, place: 'new', branch_name: 'feature/main-a', base_branch: 'main' },
            { project_id: projectB.id, place: 'new', branch_name: 'feature/main-b', base_branch: 'main' },
            { project_id: projectC.id, place: 'new', branch_name: 'feature/main-c', base_branch: 'main' },
          ],
        });
        // The HTTP route owns the live Orchestrator instance.
        const response = await started;
        assert.equal(response.status, 202);
        const live = execution.getOrchestrator(task.id)!;
        const records = tasks.listMultitaskRepoRecords(task.id);
        assert.deepEqual(records.map(record => [record.project_id, record.stage_order, record.position]), [
          [projectA.id, 0, 0], [projectB.id, 1, 0], [projectC.id, 1, 1],
        ]);
        assert.throws(() => execution.replaceStages(execution.getQueue(task.id, group.id), [
          { sessions: [{ agentId: plainAgent.id, points: ['p2'], projectId: projectB.id }] },
          { sessions: [
            { agentId: plainAgent.id, points: ['p1'], projectId: projectA.id },
            { agentId: plainAgent.id, points: ['p3'], projectId: projectC.id },
          ] },
        ] as never), (error: unknown) => error instanceof Error && (error as { status?: number }).status === 409);
        const recordA = records.find(record => record.project_id === projectA.id)!;
        const recordB = records.find(record => record.project_id === projectB.id)!;
        const recordC = records.find(record => record.project_id === projectC.id)!;
        const childA = tasks.getTask(recordA.child_task_id)!;
        const childB = tasks.getTask(recordB.child_task_id)!;
        const childC = tasks.getTask(recordC.child_task_id)!;
        const wsA = workspaces.activeWorkspace(childA.id)!;
        const wsB = workspaces.activeWorkspace(childB.id)!;
        const wsC = workspaces.activeWorkspace(childC.id)!;
        assert.ok(wsA && wsB && wsC);
        assert.equal(new Set([wsA.port_slot, wsB.port_slot, wsC.port_slot]).size, 3);
        assert.equal(wsB.setup_done, 0);
        assert.equal(wsC.setup_done, 0);
        assert.equal(fs.existsSync(path.join(wsB.path, 'contracts', 'contract.txt')), false);
        assert.equal(fs.existsSync(path.join(wsB.path, 'before-start.txt')), false);
        assert.deepEqual(tasks.listRepoSnapshots(recordB.id), []);
        assert.deepEqual(tasks.listRepoSnapshots(recordC.id), []);

        await until(() => live.sessions().some(session => session.projectId === projectA.id && session.status === 'running'
          && !!session.sessionId), 'stage A should be running');
        await live.manualComplete(live.sessions().find(session => session.projectId === projectA.id)!.id);
        await until(() => live.queue.status === 'finished', 'multitask queue should finish');

        assert.equal(workspaces.activeWorkspace(childA.id)!.setup_done, 1);
        assert.equal(workspaces.activeWorkspace(childB.id)!.setup_done, 1);
        assert.equal(workspaces.activeWorkspace(childC.id)!.setup_done, 1);
        assert.equal(fs.readFileSync(path.join(wsB.path, 'contracts', 'contract.txt'), 'utf8'), 'contract v1\n');
        assert.equal(fs.readFileSync(path.join(wsB.path, 'before-start.txt'), 'utf8'), wsA.path);
        assert.equal(fs.existsSync(path.join(wsC.path, 'leaked-from-b.txt')), false);
        assert.equal(fs.existsSync(path.join(wsC.path, 'leaked-before-start.txt')), false);
        assert.equal(fs.existsSync(path.join(wsC.path, 'leaked-after-complete.txt')), false);
        const shared = workspaces.sharedDirPath(task.id);
        assert.equal(fs.readFileSync(path.join(shared, 'after-complete.txt'), 'utf8'), 'done');

        const envB = workspaces.workspaceEnv(workspaces.activeWorkspace(childB.id)!);
        assert.equal(envB.PLANGENT_SHARED_DIR, shared);
        assert.equal(envB.PLANGENT_UPSTREAM_REPO_A_DIR, wsA.path);
        assert.equal(envB.PLANGENT_UPSTREAM_REPO_B_DIR, undefined);
        const envC = workspaces.workspaceEnv(workspaces.activeWorkspace(childC.id)!);
        assert.equal(envC.PLANGENT_UPSTREAM_REPO_A_DIR, wsA.path);
        assert.equal(envC.PLANGENT_UPSTREAM_REPO_B_DIR, undefined);

        const snapshotsB = tasks.listRepoSnapshots(recordB.id);
        const snapshotsC = tasks.listRepoSnapshots(recordC.id);
        assert.deepEqual(snapshotsB.map(item => item.upstream_task_id), [childA.id]);
        assert.deepEqual(snapshotsC.map(item => item.upstream_task_id), [childA.id]);
        assert.match(snapshotsB[0].tree_hash, /^[a-f0-9]{40,64}$/);
        assert.match(snapshotsB[0].head_sha, /^[a-f0-9]{40,64}$/);

        const deviationsForTask = deviations.listTaskDeviations(task.id);
        const l2Deviation = deviationsForTask.find(item => item.summary === 'L2 handoff deviation');
        assert.ok(l2Deviation, 'L2 should record a TaskDeviation');
        assert.equal(l2Deviation.projectId, projectB.id);
        assert.equal(l2Deviation.source, 'orchestrator');
        const handoffB = tasks.listMultitaskRepoRecords(task.id).find(record => record.id === recordB.id)!.handoff_summary;
        assert.match(handoffB, /L2 handoff text/);
        const finalPlan = preparation.getLatestPlan(task.id)!.content;
        assert.equal(finalPlan.includes('L2 handoff text'), false);
        assert.match(finalPlan, /\[x\] \(p1\) Implement A/);
        assert.match(finalPlan, /\[x\] \(p2\) Implement B/);
        assert.match(finalPlan, /\[x\] \(p3\) Implement C/);

        const executorB = agents.listSessions(projectB.id).find(session => session.task_id === childB.id && session.role === 'executor')!;
        const context = await execution.stepContextFor(executorB) as {
          steps: { id: string; text: string }[];
          handoff_summary: string;
          task: { id: string };
          workspace: { id: string };
        };
        assert.deepEqual(context.steps.map(step => [step.id, step.text]), [['p2', 'Implement B']]);
        assert.match(context.handoff_summary, /L2 handoff text/);
        assert.equal(context.task.id, childB.id);
        assert.equal(context.workspace.id, wsB.id);
        const readOnly = permissions.readOnlyRootsForSession(executorB);
        assert.ok(readOnly.includes(wsA.path), 'upstream worktree must be a read-only root');
        const writable = await workspaces.writableRootsForSession(executorB);
        assert.ok(!writable.includes(wsA.path), 'upstream worktree must never be writable');

        const extra = projects.createProject({ name: 'Repo D', key: 'repo-d', repo_path: path.join(temporary, 'repo-d'), group_id: group.id });
        fs.mkdirSync(path.join(extra.repo_path, '.git'), { recursive: true });
        assert.throws(() => execution.replaceStages(execution.getQueue(task.id, group.id), [
          { sessions: [{ agentId: plainAgent.id, points: ['p1'], projectId: extra.id }] },
        ]), (error: unknown) => error instanceof Error && (error as { status?: number }).status === 409);
      });

      await t.test('resuming after a stage pause keeps successful preparation of a repository that runs again', async () => {
        const planABB = [
          '## Repo A @repo:repo-a',
          '- [ ] (p1) Implement A',
          '## Repo B @repo:repo-b',
          '- [ ] (p2) Implement B first stage',
          '- [ ] (p3) Implement B second stage',
        ].join('\n');
        const prepTask = tasks.createTask({ project_id: group.id, title: 'Prepared cache task', auto_review: false });
        preparation.createPlan({ task_id: prepTask.id, content: planABB });
        queueWith(prepTask.id, [
          { sessions: [{ agentId: plainAgent.id, points: ['p1'], projectId: projectA.id }] },
          { pauseAfter: true, sessions: [{ agentId: plainAgent.id, points: ['p2'], projectId: projectB.id }] },
          { sessions: [{ agentId: plainAgent.id, points: ['p3'], projectId: projectB.id }] },
        ]);
        const prepOrch = new execution.Orchestrator(execution.getQueue(prepTask.id, group.id));
        orchestrators.push(prepOrch);
        await prepOrch.start({
          repo_branches: [
            { project_id: projectA.id, place: 'new', branch_name: 'feature/prep-a', base_branch: 'main' },
            { project_id: projectB.id, place: 'new', branch_name: 'feature/prep-b', base_branch: 'main' },
          ],
        });
        await until(() => prepOrch.queue.status === 'paused' && prepOrch.queue.stageIndex === 1, 'queue should pause after B first stage');
        const prepRecordB = tasks.listMultitaskRepoRecords(prepTask.id).find(record => record.project_id === projectB.id)!;
        const prepChildB = tasks.getTask(prepRecordB.child_task_id)!;
        const prepWorkspaceB = workspaces.activeWorkspace(prepChildB.id)!;
        const copied = path.join(prepWorkspaceB.path, 'contracts', 'contract.txt');
        assert.equal(fs.readFileSync(copied, 'utf8'), 'contract v1\n');
        fs.writeFileSync(copied, 'edited in stage one\n');
        await prepOrch.resume();
        await until(() => prepOrch.queue.status === 'finished', 'queue should finish second B stage');
        assert.equal(fs.readFileSync(copied, 'utf8'), 'edited in stage one\n', 'copy_files and before_start must not run again for an already prepared repo');
      });

      await t.test('auto review and explicit review run on childTaskId and hold the barrier', async () => {
        const autoTask = tasks.createTask({
          project_id: group.id, title: 'Auto review task', auto_review: true,
          review_agent: { agent_id: holdReviewAgent.id, model: '', effort: '' },
        });
        preparation.createPlan({ task_id: autoTask.id, content: planAB });
        const autoQueue = queueWith(autoTask.id, [
          { sessions: [{ agentId: plainAgent.id, points: ['p1'], projectId: projectA.id }] },
          { sessions: [{ agentId: plainAgent.id, points: ['p2'], projectId: projectB.id }] },
        ]);
        const autoOrch = new execution.Orchestrator(execution.getQueue(autoTask.id, group.id));
        orchestrators.push(autoOrch);
        await autoOrch.start({
          repo_branches: [
            { project_id: projectA.id, place: 'new', branch_name: 'feature/auto-a', base_branch: 'main' },
            { project_id: projectB.id, place: 'new', branch_name: 'feature/auto-b', base_branch: 'main' },
          ],
        });
        const autoRecordA = () => tasks.listMultitaskRepoRecords(autoTask.id).find(record => record.project_id === projectA.id)!;
        const findReviewer = (projectId: string, taskId: string) => agents.listSessions(projectId)
          .find(session => session.role === 'task-reviewer' && session.task_id === taskId);
        await until(() => findReviewer(projectA.id, autoRecordA().child_task_id)?.status === 'thinking', 'auto review should launch on child A');
        const reviewerA = findReviewer(projectA.id, autoRecordA().child_task_id)!;
        const autoRecordB = tasks.listMultitaskRepoRecords(autoTask.id).find(record => record.project_id === projectB.id)!;
        const childB = tasks.getTask(autoRecordB.child_task_id)!;
        assert.equal(autoOrch.queue.stageIndex, 0);
        assert.equal(workspaces.activeWorkspace(childB.id)!.setup_done, 0, 'auto review must block the next stage');
        await taskReview.submitTaskReview(reviewerA, 'Auto review complete');
        await host.closeSession(reviewerA.id).catch(() => {});
        await until(() => findReviewer(projectB.id, childB.id)?.status === 'thinking', 'auto review should launch on child B too');
        const reviewerB = findReviewer(projectB.id, childB.id)!;
        await taskReview.submitTaskReview(reviewerB, 'Auto review complete B');
        await host.closeSession(reviewerB.id).catch(() => {});
        await until(() => autoOrch.queue.status === 'finished', 'auto review task should finish after review');

        const explicitTask = tasks.createTask({ project_id: group.id, title: 'Explicit review task', auto_review: false });
        preparation.createPlan({ task_id: explicitTask.id, content: planA });
        queueWith(explicitTask.id, [
          { sessions: [{ agentId: plainAgent.id, points: ['p1'], projectId: projectA.id }] },
          { sessions: [{ agentId: holdReviewAgent.id, kind: 'review', projectId: projectA.id, queueMode: 'execute', permissionPolicy: 'ask' }] },
        ]);
        const explicitOrch = new execution.Orchestrator(execution.getQueue(explicitTask.id, group.id));
        orchestrators.push(explicitOrch);
        await explicitOrch.start({
          repo_branches: [
            { project_id: projectA.id, place: 'new', branch_name: 'feature/explicit-a', base_branch: 'main' },
          ],
        });
        const explicitChild = () => tasks.listMultitaskRepoRecords(explicitTask.id).find(record => record.project_id === projectA.id)!.child_task_id;
        await until(() => agents.listSessions(projectA.id).some(session => session.role === 'task-reviewer'
          && session.task_id === explicitChild() && session.status === 'thinking'), 'explicit review should launch on child A');
        const explicitReviewer = agents.listSessions(projectA.id).find(session => session.role === 'task-reviewer'
          && session.task_id === explicitChild())!;
        assert.equal(explicitReviewer.project_id, projectA.id);
        assert.notEqual(explicitOrch.queue.status, 'finished');
        await taskReview.submitTaskReview(explicitReviewer, 'Explicit review complete');
        await until(() => explicitOrch.queue.status === 'finished', 'explicit review task should finish');
        await host.closeSession(explicitReviewer.id).catch(() => {});
      });

      await t.test('hook failures pause, retry with resume and can be skipped', async () => {
        projects.updateGroupRepoLink(group.id, linkAB.id, { before_start: beforeStartFail });
        const hookTask = tasks.createTask({ project_id: group.id, title: 'Hook retry task', auto_review: false });
        preparation.createPlan({ task_id: hookTask.id, content: planAB });
        queueWith(hookTask.id, [
          { sessions: [{ agentId: plainAgent.id, points: ['p1'], projectId: projectA.id }] },
          { sessions: [{ agentId: plainAgent.id, points: ['p2'], projectId: projectB.id }] },
        ]);
        const hookOrch = new execution.Orchestrator(execution.getQueue(hookTask.id, group.id));
        orchestrators.push(hookOrch);
        await hookOrch.start({
          repo_branches: [
            { project_id: projectA.id, place: 'new', branch_name: 'feature/hook-a', base_branch: 'main' },
            { project_id: projectB.id, place: 'new', branch_name: 'feature/hook-b', base_branch: 'main' },
          ],
        });
        await until(() => hookOrch.queue.status === 'paused', 'before_start failure should pause queue');
        const pausedB = hookOrch.sessions().find(session => session.projectId === projectB.id)!;
        assert.equal(pausedB.status, 'waiting_for_developer');
        assert.match(pausedB.reason ?? '', /hook-fail-output/);
        assert.match(pausedB.reason ?? '', /code 7/);
        projects.updateGroupRepoLink(group.id, linkAB.id, { before_start: beforeStart });
        await hookOrch.resume();
        await until(() => hookOrch.queue.status === 'finished', 'resume should retry the hook and finish');
        assert.equal(pausedB.status, 'complete');

        projects.updateGroupRepoLink(group.id, linkAB.id, { before_start: beforeStartFail });
        const skipTask = tasks.createTask({ project_id: group.id, title: 'Hook skip task', auto_review: false });
        preparation.createPlan({ task_id: skipTask.id, content: planAB });
        queueWith(skipTask.id, [
          { sessions: [{ agentId: plainAgent.id, points: ['p1'], projectId: projectA.id }] },
          { sessions: [{ agentId: plainAgent.id, points: ['p2'], projectId: projectB.id }] },
        ]);
        const skipOrch = new execution.Orchestrator(execution.getQueue(skipTask.id, group.id));
        orchestrators.push(skipOrch);
        await skipOrch.start({
          repo_branches: [
            { project_id: projectA.id, place: 'new', branch_name: 'feature/skip-a', base_branch: 'main' },
            { project_id: projectB.id, place: 'new', branch_name: 'feature/skip-b', base_branch: 'main' },
          ],
        });
        await until(() => skipOrch.queue.status === 'paused', 'skip hook should pause queue');
        const skipSession = skipOrch.sessions().find(session => session.projectId === projectB.id)!;
        await skipOrch.skipSession(skipSession.id);
        await until(() => skipOrch.queue.status === 'finished', 'skipped hook should let the queue finish');
        assert.equal(skipSession.status, 'failed');
        projects.updateGroupRepoLink(group.id, linkAB.id, { before_start: beforeStart });

        projects.updateGroupRepoLink(group.id, linkAB.id, { after_complete: afterCompleteFail });
        const afterTask = tasks.createTask({ project_id: group.id, title: 'After complete retry', auto_review: false });
        preparation.createPlan({ task_id: afterTask.id, content: planAB });
        queueWith(afterTask.id, [
          { sessions: [{ agentId: plainAgent.id, points: ['p1'], projectId: projectA.id }] },
          { sessions: [{ agentId: plainAgent.id, points: ['p2'], projectId: projectB.id }] },
        ]);
        const afterOrch = new execution.Orchestrator(execution.getQueue(afterTask.id, group.id));
        orchestrators.push(afterOrch);
        await afterOrch.start({
          repo_branches: [
            { project_id: projectA.id, place: 'new', branch_name: 'feature/after-a', base_branch: 'main' },
            { project_id: projectB.id, place: 'new', branch_name: 'feature/after-b', base_branch: 'main' },
          ],
        });
        await until(() => afterOrch.queue.status === 'paused', 'after_complete failure should pause queue');
        assert.match(afterOrch.queue.reason ?? '', /after-complete-fail-output/);
        const afterRecordB = tasks.listMultitaskRepoRecords(afterTask.id).find(record => record.project_id === projectB.id)!;
        assert.equal(workspaces.activeWorkspace(tasks.getTask(afterRecordB.child_task_id)!.id)!.setup_done, 0);
        projects.updateGroupRepoLink(group.id, linkAB.id, { after_complete: afterComplete });
        await afterOrch.resume();
        await until(() => afterOrch.queue.status === 'finished', 'resume should retry after_complete and continue');
      });

      await t.test('critical L2 blocker pauses the queue and skip releases the boundary', async () => {
        const task = tasks.createTask({ project_id: group.id, title: 'L2 escalation task', auto_review: false });
        preparation.createPlan({ task_id: task.id, content: planAB });
        const queue = queueWith(task.id, [
          { sessions: [{ agentId: plainAgent.id, points: ['p1'], projectId: projectA.id }] },
          { sessions: [{ agentId: plainAgent.id, points: ['p2'], projectId: projectB.id }] },
        ]);
        queue.orchestrator = { enabled: true, agentId: l2EscalateAgent.id };
        execution.saveQueue(queue);
        const orch = new execution.Orchestrator(execution.getQueue(task.id, group.id));
        orchestrators.push(orch);
        await orch.start({
          repo_branches: [
            { project_id: projectA.id, place: 'new', branch_name: 'feature/escalate-a', base_branch: 'main' },
            { project_id: projectB.id, place: 'new', branch_name: 'feature/escalate-b', base_branch: 'main' },
          ],
        });
        await until(() => orch.queue.status === 'paused', 'L2 escalation should pause the queue');
        assert.match(orch.queue.reason ?? '', /Critical L2 blocker/);
        const recordB = tasks.listMultitaskRepoRecords(task.id).find(record => record.project_id === projectB.id)!;
        assert.equal(workspaces.activeWorkspace(tasks.getTask(recordB.child_task_id)!.id)!.setup_done, 0);
        const sessionA = orch.sessions().find(session => session.projectId === projectA.id)!;
        await orch.skipSession(sessionA.id);
        await until(() => orch.queue.status === 'finished', 'skip should release the L2 boundary');
      });
    } finally {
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
    }
  } finally {
    closeDb?.();
    assert.ok(temporary.startsWith(path.join(os.tmpdir(), 'plangent-multitask-orchestrator-')));
    fs.rmSync(temporary, { recursive: true, force: true });
  }
});
