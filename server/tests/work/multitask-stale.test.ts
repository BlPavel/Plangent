import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';

test('multitask stale tracking, approval guards and manual synchronization', async t => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-multitask-stale-'));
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
    git(repo, 'config', 'user.name', 'Multitask Stale');
    git(repo, 'config', 'user.email', 'multitask-stale@example.invalid');
    git(repo, 'config', 'core.autocrlf', 'false');
    writeFiles(repo, files);
    git(repo, 'add', '.');
    git(repo, 'commit', '-m', 'Initial fixture');
    git(repo, 'remote', 'add', 'origin', remote);
    git(repo, 'push', '-u', 'origin', 'main');
    return repo;
  };
  const until = async (check: () => boolean | Promise<boolean>, message = 'timed out', timeout = 10_000) => {
    const deadline = Date.now() + timeout;
    while (!await check()) {
      assert.ok(Date.now() < deadline, message);
      await new Promise(resolve => setTimeout(resolve, 25));
    }
  };
  const errorStatus = (status: number) => (error: unknown) =>
    error instanceof Error && (error as { status?: number }).status === status;

  let closeDb: (() => void) | undefined;
  let stopBroadcast: (() => void) | undefined;
  let stopWatcher: (() => void) | undefined;
  let agents: typeof import('../../core/agents') | undefined;
  try {
    await import('../../core-services');
    const schema = await import('../../infrastructure/db/schema');
    closeDb = schema.closeDb;
    agents = await import('../../core/agents');
    const projects = await import('../../core/projects');
    const tasks = await import('../../core/tasks');
    const workspaces = await import('../../core/workspaces');
    const execution = await import('../../core/execution');
    const workSync = await import('../../core/work/multitask-sync');
    const host = await import('../../core/agents/sessions/acp-host');
    const { killProcessTree } = await import('../../infrastructure/terminal/adapter');
    const { onBroadcast } = await import('../../core/shared');
    const { createReviewService } = await import('../../core/review/code/reviews');
    const { createCodeReviewRepository } = await import('../../infrastructure/db/repositories/review/code/service-repository');
    const gitOps = await import('../../infrastructure/git/operations');
    const { executeGitOperation } = await import('../../core/git');
    const { stage, commit } = await import('../../core/git/repo/git-write');
    const { effectiveGitSettings } = await import('../../core/settings');
    const { subscribeCode } = await import('../../core/files');

    agents.initSessions();
    execution.initQueues();
    host.configureSessionHost({ mcp: () => [], terminate: killProcessTree });

    const mockPath = path.resolve('server/tests/support/mock-acp-agent.mjs');
    const plainAgent = agents.createAgent({
      name: 'Plain sync agent', command: process.execPath, acp_command: process.execPath, acp_args: [mockPath],
    });
    const holdAgent = agents.createAgent({
      name: 'Hold sync agent', command: process.execPath, acp_command: process.execPath, acp_args: [mockPath, '--hold-task-sync'],
    });

    const group = projects.createProject({ kind: 'group', name: 'Stale Group', repo_path: path.join(temporary, 'group') });
    fs.mkdirSync(group.repo_path, { recursive: true });
    const repoA = makeRepo('repo-a', { 'contract.txt': 'contract v1\n', 'a.txt': 'A\n' });
    const repoB = makeRepo('repo-b', { 'b.txt': 'B\n' });
    const repoC = makeRepo('repo-c', { 'c.txt': 'C\n' });
    const projectA = projects.createProject({
      name: 'Repo A', key: 'repo-a', repo_path: repoA, group_id: group.id, default_agent_id: plainAgent.id,
      git_settings: { base_branch: 'main', workspace_ports: ['PORT=3201'] },
    });
    const projectB = projects.createProject({
      name: 'Repo B', key: 'repo-b', repo_path: repoB, group_id: group.id, default_agent_id: holdAgent.id,
      git_settings: { base_branch: 'main', workspace_ports: ['PORT=4201'] },
    });
    const projectC = projects.createProject({
      name: 'Repo C', key: 'repo-c', repo_path: repoC, group_id: group.id, default_agent_id: plainAgent.id,
      git_settings: { base_branch: 'main', workspace_ports: ['PORT=5201'] },
    });

    const beforeStart = 'node -e "const fs=require(\'fs\');'
      + 'fs.writeFileSync(\'before-start.txt\',fs.readFileSync(\'contracts/contract.txt\',\'utf8\'));console.log(\'before-start-ran\')"';
    projects.createGroupRepoLink(group.id, {
      upstream_project_id: projectA.id,
      target_project_id: projectB.id,
      copy_files: [{ from: 'contract.txt', to: 'contracts/contract.txt' }],
      before_start: beforeStart,
    });
    projects.createGroupRepoLink(group.id, {
      upstream_project_id: projectB.id,
      target_project_id: projectC.id,
      copy_files: [{ from: 'b.txt', to: 'leaked-from-b.txt' }],
      before_start: 'node -e "require(\'fs\').writeFileSync(\'leaked-before-start.txt\',\'leak\')"',
    });

    const broadcastEvents: { type: string; [key: string]: unknown }[] = [];
    stopBroadcast = onBroadcast(event => {
      if (event.type === 'multitask:repos_updated') broadcastEvents.push(event);
    });

    let setupCount = 0;
    async function setup(label: string) {
      const index = ++setupCount;
      const parent = tasks.createTask({ project_id: group.id, key: `MT-${index}`, title: `Multitask ${label}` });
      const childA = tasks.createTask({ project_id: projectA.id, key: `A-${index}`, parent_task_id: parent.id });
      const childB = tasks.createTask({ project_id: projectB.id, key: `B-${index}`, parent_task_id: parent.id });
      const childC = tasks.createTask({ project_id: projectC.id, key: `C-${index}`, parent_task_id: parent.id });
      const wsA = await workspaces.createWorkspace(childA.id, { branch: `feature/stale-${index}-a`, base: 'main' });
      const wsB = await workspaces.createWorkspace(childB.id, { branch: `feature/stale-${index}-b`, base: 'main' });
      const wsC = await workspaces.createWorkspace(childC.id, { branch: `feature/stale-${index}-c`, base: 'main' });
      const recordA = tasks.createMultitaskRepo({
        parent_task_id: parent.id, child_task_id: childA.id, project_id: projectA.id, stage_order: 0, position: 0,
      });
      const recordB = tasks.createMultitaskRepo({
        parent_task_id: parent.id, child_task_id: childB.id, project_id: projectB.id, stage_order: 1, position: 0,
      });
      const recordC = tasks.createMultitaskRepo({
        parent_task_id: parent.id, child_task_id: childC.id, project_id: projectC.id, stage_order: 1, position: 1,
      });
      const applied = await workspaces.applyRepoLinksForTarget(childB.id);
      assert.equal(applied.error, '');
      await execution.captureUpstreamSnapshots(childB.id);
      await execution.captureUpstreamSnapshots(childC.id);
      return { parent, childA, childB, childC, wsA, wsB, wsC, recordA, recordB, recordC };
    }

    await t.test('file edit in upstream marks downstream stale, resets approval and fills deltas', async () => {
      const fx = await setup('file edit');
      const approved = await workSync.approveMultitaskRepo(fx.parent.id, fx.childB.id, { approved: true });
      assert.equal(approved.approved, true);
      assert.equal(approved.status, 'approved');
      broadcastEvents.length = 0;

      fs.writeFileSync(path.join(fx.wsA.path, 'contract.txt'), 'contract v2\n');
      await workSync.onWorkspaceRootChanged(fx.wsA.path);

      const repos = await workSync.listMultitaskRepos(fx.parent.id);
      const repoB = repos.find(repo => repo.child_task_id === fx.childB.id)!;
      assert.equal(repoB.stale, true);
      assert.equal(repoB.status, 'stale');
      assert.equal(repoB.approved, false);
      assert.equal(repoB.approved_at, null);
      assert.match(repoB.stale_reason ?? '', /repo-a/);
      assert.equal(repoB.upstream_deltas.length, 1);
      const delta = repoB.upstream_deltas[0];
      assert.equal(delta.upstream_task_id, fx.childA.id);
      assert.equal(delta.upstream_project_id, projectA.id);
      assert.equal(delta.upstream_key, 'repo-a');
      assert.ok(delta.files.includes('contract.txt'));
      assert.match(delta.stat, /contract\.txt/);
      assert.match(delta.diff, /\+contract v2/);
      const repoC = repos.find(repo => repo.child_task_id === fx.childC.id)!;
      assert.equal(repoC.stale, true, 'C also has A as upstream');
      assert.ok(broadcastEvents.some(event => event.taskId === fx.parent.id
        && Array.isArray(event.repos)
        && (event.repos as { child_task_id: string; stale: boolean }[]).some(repo => repo.child_task_id === fx.childB.id && repo.stale)));
    });

    await t.test('watcher reports IDE-style file edits with debounce', async () => {
      const fx = await setup('watcher');
      stopWatcher = subscribeCode(fx.wsA.path, projectA.id, () => {});
      fs.writeFileSync(path.join(fx.wsA.path, 'contract.txt'), 'contract watched\n');
      await until(async () => {
        const repos = await workSync.listMultitaskRepos(fx.parent.id);
        return repos.find(repo => repo.child_task_id === fx.childB.id)?.stale === true;
      }, 'watcher should mark B stale after debounce');
      stopWatcher();
      stopWatcher = undefined;
      const repoB = (await workSync.listMultitaskRepos(fx.parent.id)).find(repo => repo.child_task_id === fx.childB.id)!;
      assert.match(repoB.upstream_deltas[0]?.diff ?? '', /\+contract watched/);
    });

    await t.test('server Git operation in upstream immediately marks downstream stale', async () => {
      const fx = await setup('git action');
      await workSync.approveMultitaskRepo(fx.parent.id, fx.childB.id, { approved: true });
      broadcastEvents.length = 0;
      fs.writeFileSync(path.join(fx.wsA.path, 'contract.txt'), 'contract git\n');
      await executeGitOperation({ projectId: projectA.id, root: fx.wsA.path }, async (_root, options) => {
        await stage(fx.wsA.path, ['contract.txt'], options);
        await commit(fx.wsA.path, { title: 'Update contract' }, () => effectiveGitSettings(projectA.id).values, options);
      });
      const repoB = (await workSync.listMultitaskRepos(fx.parent.id)).find(repo => repo.child_task_id === fx.childB.id)!;
      assert.equal(repoB.stale, true);
      assert.equal(repoB.approved, false);
      assert.match(repoB.upstream_deltas[0]?.diff ?? '', /\+contract git/);
      assert.ok(broadcastEvents.some(event => event.taskId === fx.parent.id));
    });

    await t.test('editing parallel repo B does not mark C stale even with a GroupRepoLink B -> C', async () => {
      const fx = await setup('parallel');
      fs.writeFileSync(path.join(fx.wsB.path, 'b.txt'), 'B changed\n');
      await workSync.onWorkspaceRootChanged(fx.wsB.path);
      const repos = await workSync.listMultitaskRepos(fx.parent.id);
      const repoB = repos.find(repo => repo.child_task_id === fx.childB.id)!;
      const repoC = repos.find(repo => repo.child_task_id === fx.childC.id)!;
      assert.equal(repoB.stale, false);
      assert.equal(repoC.stale, false);
      assert.deepEqual(repoC.upstream_deltas, []);
      assert.equal(fs.existsSync(path.join(fx.wsC.path, 'leaked-from-b.txt')), false);
    });

    await t.test('approve rejects stale and open remarks without force, accepts with force for remarks', async () => {
      const fx = await setup('approve');
      fs.writeFileSync(path.join(fx.wsA.path, 'contract.txt'), 'contract approve\n');
      await workSync.onWorkspaceRootChanged(fx.wsA.path);
      await assert.rejects(
        workSync.approveMultitaskRepo(fx.parent.id, fx.childB.id, { approved: true }),
        errorStatus(409),
      );
      const cleared = await workSync.syncMultitaskRepo(fx.parent.id, fx.childB.id, { mode: 'ignore' });
      assert.equal(cleared.repo.stale, false);
      assert.equal(cleared.repo.status, 'pending');

      const approved = await workSync.approveMultitaskRepo(fx.parent.id, fx.childB.id, { approved: true });
      assert.equal(approved.approved, true);
      assert.equal(approved.status, 'approved');
      assert.ok(approved.approved_at);
      const revoked = await workSync.approveMultitaskRepo(fx.parent.id, fx.childB.id, { approved: false });
      assert.equal(revoked.approved, false);
      assert.equal(revoked.status, 'pending');
      assert.equal(revoked.approved_at, null);

      const reviewService = createReviewService(createCodeReviewRepository(), {}, fx.wsB.id, fx.childB.id);
      await reviewService.addDraft(projectB.id, { scope: 'general', kind: 'fix', text: 'Open remark' }, 'task', fx.childB.id);
      await assert.rejects(
        workSync.approveMultitaskRepo(fx.parent.id, fx.childB.id, { approved: true }),
        errorStatus(409),
      );
      const approvedWithForce = await workSync.approveMultitaskRepo(fx.parent.id, fx.childB.id, { approved: true, force: true });
      assert.equal(approvedWithForce.approved, true);
      assert.equal(approvedWithForce.status, 'approved');
    });

    await t.test('sync ignore updates baselines and clears stale', async () => {
      const fx = await setup('ignore');
      fs.writeFileSync(path.join(fx.wsA.path, 'contract.txt'), 'contract ignore\n');
      await workSync.onWorkspaceRootChanged(fx.wsA.path);
      const before = tasks.listRepoSnapshots(fx.recordB.id)[0];
      const result = await workSync.syncMultitaskRepo(fx.parent.id, fx.childB.id, { mode: 'ignore' });
      assert.equal(result.repo.stale, false);
      assert.equal(result.repo.stale_reason, null);
      assert.equal(result.repo.status, 'pending');
      assert.deepEqual(result.repo.upstream_deltas, []);
      const after = tasks.listRepoSnapshots(fx.recordB.id)[0];
      assert.equal(after.tree_hash, await gitOps.snapshot(fx.wsA.path));
      assert.notEqual(after.tree_hash, before.tree_hash);
      const listed = (await workSync.listMultitaskRepos(fx.parent.id)).find(repo => repo.child_task_id === fx.childB.id)!;
      assert.equal(listed.stale, false);
    });

    await t.test('sync update reapplies links, sends delta, binds captured baseline and keeps newer stale', async () => {
      const fx = await setup('update');
      fs.writeFileSync(path.join(fx.wsA.path, 'contract.txt'), 'contract v2\n');
      await workSync.onWorkspaceRootChanged(fx.wsA.path);
      const stale = await workSync.listMultitaskRepos(fx.parent.id);
      assert.equal(stale.find(repo => repo.child_task_id === fx.childB.id)!.stale, true);

      const pending = workSync.syncMultitaskRepo(fx.parent.id, fx.childB.id, { mode: 'update' });
      const chat = await (async () => {
        await until(() => agents!.listSessions(projectB.id).some(session => session.role === 'task-chat'
          && session.task_id === fx.childB.id && session.status === 'thinking'), 'task-chat should start');
        return agents!.listSessions(projectB.id).find(session => session.role === 'task-chat' && session.task_id === fx.childB.id)!;
      })();
      assert.equal(fs.readFileSync(path.join(fx.wsB.path, 'contracts', 'contract.txt'), 'utf8'), 'contract v2\n');
      assert.equal(fs.readFileSync(path.join(fx.wsB.path, 'before-start.txt'), 'utf8'), 'contract v2\n');
      const userMessage = agents!.history(chat.id).filter(event => event.type === 'user')
        .map(event => String(event.payload.text ?? '')).join('\n');
      assert.match(userMessage, /contract\.txt/);
      assert.match(userMessage, /\+contract v2/);
      await assert.rejects(
        workSync.syncMultitaskRepo(fx.parent.id, fx.childB.id, { mode: 'update' }),
        errorStatus(409),
      );

      const capturedTree = await gitOps.snapshot(fx.wsA.path);
      fs.writeFileSync(path.join(fx.wsA.path, 'contract.txt'), 'contract v3\n');
      await agents!.cancelSession(chat.id);
      const result = await pending;
      assert.equal(result.session_id, chat.id);
      assert.equal(result.repo.stale, true);
      assert.equal(result.repo.status, 'stale');
      assert.equal(result.repo.upstream_deltas.length, 1);
      assert.ok(result.repo.upstream_deltas[0].files.includes('contract.txt'));
      assert.match(result.repo.upstream_deltas[0].diff, /-contract v2/);
      assert.match(result.repo.upstream_deltas[0].diff, /\+contract v3/);
      const stored = tasks.listRepoSnapshots(fx.recordB.id)[0];
      assert.equal(stored.tree_hash, capturedTree, 'baseline is the snapshot captured at the start of the turn');

      const pending2 = workSync.syncMultitaskRepo(fx.parent.id, fx.childB.id, { mode: 'update' });
      await until(() => {
        const session = agents!.listSessions(projectB.id).find(item => item.id === chat.id);
        return session?.status === 'thinking'
          && agents!.history(chat.id).filter(event => event.type === 'user').length >= 2;
      }, 'second task-chat turn should start');
      await agents!.cancelSession(chat.id);
      const result2 = await pending2;
      assert.equal(result2.repo.stale, false);
      assert.deepEqual(result2.repo.upstream_deltas, []);
      assert.equal(tasks.listRepoSnapshots(fx.recordB.id)[0].tree_hash, await gitOps.snapshot(fx.wsA.path));
    });

    await t.test('control refresh keeps stale while the upstream snapshot is unavailable and ignore accepts a closed upstream', async () => {
      const fx = await setup('unavailable');
      fs.writeFileSync(path.join(fx.wsA.path, 'contract.txt'), 'contract unavailable\n');
      await workSync.onWorkspaceRootChanged(fx.wsA.path);
      const stale = await workSync.listMultitaskRepos(fx.parent.id);
      assert.equal(stale.find(repo => repo.child_task_id === fx.childB.id)!.stale, true);

      tasks.updateTask(fx.childA.id, {
        status: 'done',
        closed_at: new Date().toISOString(),
        close_reason: 'done',
      });
      await workspaces.removeWorkspace(fx.wsA.id, { discard: true });

      const afterLoss = await workSync.listMultitaskRepos(fx.parent.id);
      const repoB = afterLoss.find(repo => repo.child_task_id === fx.childB.id)!;
      assert.equal(repoB.stale, true, 'a stale repository must not become fresh without checking its upstream snapshot');
      assert.equal(repoB.status, 'stale');
      await assert.rejects(
        workSync.approveMultitaskRepo(fx.parent.id, fx.childB.id, { approved: true }),
        errorStatus(409),
      );

      const ignored = await workSync.syncMultitaskRepo(fx.parent.id, fx.childB.id, { mode: 'ignore' });
      assert.equal(ignored.repo.stale, false);
      assert.equal(ignored.repo.status, 'pending');
    });
  } finally {
    stopWatcher?.();
    stopBroadcast?.();
    if (agents) await agents.shutdownSessions().catch(() => {});
    closeDb?.();
    assert.ok(temporary.startsWith(path.join(os.tmpdir(), 'plangent-multitask-stale-')));
    fs.rmSync(temporary, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
  }
});
