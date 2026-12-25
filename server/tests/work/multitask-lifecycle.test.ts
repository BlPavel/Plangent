import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import express from 'express';

test('multitask lifecycle: WorkState, repo closing, aggregate close-check, delete, reopen and switch-branch', async t => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-multitask-lifecycle-'));
  process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');
  const git = (cwd: string, ...args: string[]) => {
    assert.ok(!path.relative(temporary, cwd).startsWith('..'));
    return execFileSync('git', ['-c', 'core.autocrlf=false', ...args], {
      cwd, encoding: 'utf8', windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'],
    }).trim();
  };
  const writeFile = (root: string, relative: string, content: string) => {
    const target = path.join(root, ...relative.split('/'));
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, content);
  };

  let closeDb: (() => void) | undefined;
  let agents: typeof import('../../core/agents') | undefined;
  let server: import('node:http').Server | undefined;
  try {
    await import('../../core-services');
    const schema = await import('../../infrastructure/db/schema');
    closeDb = schema.closeDb;
    const projects = await import('../../core/projects');
    const tasks = await import('../../core/tasks');
    const workspaces = await import('../../core/workspaces');
    const execution = await import('../../core/execution');
    const work = await import('../../core/work');
    const actions = await import('../../core/work/actions');
    const mergeRequests = await import('../../core/git/merge-requests');
    const finishRecords = await import('../../infrastructure/db/repositories/git/multitask-finish');
    const { createReviewService } = await import('../../core/review/code/reviews');
    const { createCodeReviewRepository } = await import('../../infrastructure/db/repositories/review/code/service-repository');
    const sessionHelpers = await import('../../core/agents/sessions/sessions');
    const { multitasksRouter } = await import('../../api/http/routes/multitasks');
    const { tasksRouter } = await import('../../api/http/routes/tasks');
    const { workRouter } = await import('../../api/http/routes/work');
    agents = await import('../../core/agents');
    const db = schema.getDb();

    agents.initSessions();
    execution.initQueues();
    const agent = await agents.createAgent({
      name: 'Multitask lifecycle agent',
      command: process.execPath,
      acp_command: process.execPath,
      acp_args: [path.resolve('server/tests/support/mock-acp-agent.mjs')],
    });

    const app = express();
    app.use(express.json());
    app.use('/api/projects/:groupId', multitasksRouter);
    app.use('/api/projects/:projectId/tasks', tasksRouter);
    app.use('/api/projects/:projectId', workRouter);
    server = app.listen(0, '127.0.0.1');
    await once(server, 'listening');
    const base = 'http://127.0.0.1:' + (server.address() as { port: number }).port;
    async function request<T = unknown>(method: string, url: string, body?: unknown) {
      const response = await fetch(base + url, {
        method,
        headers: body === undefined ? undefined : { 'Content-Type': 'application/json' },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      const text = await response.text();
      return { status: response.status, body: (text ? JSON.parse(text) : null) as T };
    }

    let repoCounter = 0;
    let taskCounter = 0;
    const makeRepo = (name: string) => {
      repoCounter += 1;
      const repos = path.join(temporary, 'repos');
      fs.mkdirSync(repos, { recursive: true });
      const remote = path.join(repos, `${name}-${repoCounter}-origin.git`);
      const repo = path.join(repos, `${name}-${repoCounter}`);
      git(repos, 'init', '--bare', remote);
      fs.mkdirSync(repo, { recursive: true });
      git(repo, 'init', '-b', 'main');
      git(repo, 'config', 'user.name', 'Multitask Lifecycle');
      git(repo, 'config', 'user.email', 'multitask-lifecycle@example.invalid');
      git(repo, 'config', 'core.autocrlf', 'false');
      writeFile(repo, 'base.txt', 'base\n');
      git(repo, 'add', '.');
      git(repo, 'commit', '-m', 'Initial fixture');
      git(repo, 'remote', 'add', 'origin', remote);
      git(repo, 'push', '-u', 'origin', 'main');
      return repo;
    };
    const makeFixture = async (label: string, count = 2) => {
      taskCounter += 1;
      const group = projects.createProject({ kind: 'group', name: `Lifecycle ${label}`, repo_path: path.join(temporary, `group-${label}-${taskCounter}`) });
      fs.mkdirSync(group.repo_path, { recursive: true });
      const entries: { project: ReturnType<typeof projects.createProject>; repo: string }[] = [];
      for (let index = 0; index < count; index += 1) {
        const repo = makeRepo(`${label}-${index}`);
        const project = projects.createProject({
          name: `Repo ${label} ${index}`, key: `repo-${label}-${index}`, repo_path: repo, group_id: group.id,
          default_agent_id: agent.id, git_settings: { base_branch: 'main' },
        });
        entries.push({ project, repo });
      }
      const parent = tasks.createTask({ project_id: group.id, key: `MT-${label}-${taskCounter}`, title: `Multitask ${label}` });
      const children = [];
      const childWorkspaces = [];
      const records = [];
      for (let index = 0; index < entries.length; index += 1) {
        const entry = entries[index];
        const child = tasks.createTask({
          project_id: entry.project.id, key: `CH-${label}-${index}-${taskCounter}`, parent_task_id: parent.id,
        });
        const workspace = await workspaces.createWorkspace(child.id, {
          branch: `feature/${label}-${index}-${taskCounter}`, base: 'main',
        });
        const record = tasks.createMultitaskRepo({
          parent_task_id: parent.id, child_task_id: child.id, project_id: entry.project.id,
          stage_order: index, position: index,
        });
        children.push(child);
        childWorkspaces.push(workspace);
        records.push(record);
      }
      return { group, entries, parent, children, workspaces: childWorkspaces, records };
    };

    await t.test('WorkState aggregates child sessions, open remarks, stale repositories and finish status', async () => {
      const fixture = await makeFixture('state', 2);
      const { parent, children, workspaces: childWorkspaces, records } = fixture;
      const queue = execution.getQueue(parent.id, fixture.group.id);
      queue.status = 'finished';
      execution.saveQueue(queue);

      const reviewService = createReviewService(createCodeReviewRepository(), {}, childWorkspaces[0].id, children[0].id);
      await reviewService.addDraft(fixture.entries[0].project.id, { scope: 'general', kind: 'fix', text: 'Open remark' }, 'task', children[0].id);
      let state = work.workEntry(parent.id).state;
      assert.equal(state.counts.remarks, 1);
      assert.equal(state.status, 'fixes');
      assert.equal(state.group, 'attention');
      assert.equal(state.hasBranch, true);

      const session = sessionHelpers.createSession({
        project_id: fixture.entries[1].project.id, task_id: children[1].id, agent_id: agent.id, role: 'executor', policy: 'ask',
      });
      sessionHelpers.updateSession(session.id, { status: 'thinking' });
      state = work.workEntry(parent.id).state;
      assert.equal(state.status, 'running');
      assert.equal(state.stage, 'execution');
      assert.ok(state.counts.agents >= 1);
      sessionHelpers.updateSession(session.id, { status: 'complete' });

      tasks.updateMultitaskRepo(records[1].id, { stale: true, stale_reason: 'Upstream изменён' });
      state = work.workEntry(parent.id).state;
      assert.equal(state.stage, 'check');
      assert.equal(state.group, 'attention');
      assert.match(state.text, /Upstream/);
      tasks.updateMultitaskRepo(records[1].id, { stale: false, stale_reason: null });

      const now = new Date().toISOString();
      finishRecords.insertMultitaskFinishRun({
        id: 'finish-state-' + taskCounter, parent_task_id: parent.id, status: 'waiting', cross_link_mrs: false,
        current_index: 0, items: [{
          child_task_id: children[0].id, project_id: fixture.entries[0].project.id, scenario: 'commits', status: 'waiting',
          finish_run_id: null, finish_run: null, mr_url: null, error: 'Нужно подтверждение завершения',
        }], warnings: [], created_at: now, updated_at: now,
      });
      state = work.workEntry(parent.id).state;
      assert.equal(state.stage, 'check');
      assert.equal(state.status, 'waiting');
      assert.match(state.text, /Нужно подтверждение завершения/);
    });

    await t.test('per-repo close removes its worktree, keeps the branch and auto-closes the parent after the last repo', async () => {
      const fixture = await makeFixture('close', 2);
      const { group, parent, children, workspaces: childWorkspaces } = fixture;
      const sharedDir = await workspaces.sharedDirForMultitask(parent.id);
      assert.equal(fs.existsSync(sharedDir), true);

      const first = await request<{ repo: { status: string }; parent_task: { closed_at: string | null } }>(
        'POST', `/api/projects/${group.id}/tasks/${parent.id}/multitask/repos/${children[0].id}/close`, {},
      );
      assert.equal(first.status, 200);
      assert.equal(first.body.repo.status, 'closed');
      assert.equal(first.body.parent_task.closed_at, null);
      assert.equal(workspaces.activeWorkspace(children[0].id), null);
      assert.equal(fs.existsSync(childWorkspaces[0].path), false);
      assert.ok(git(fixture.entries[0].repo, 'rev-parse', '--verify', 'refs/heads/' + childWorkspaces[0].branch));
      assert.equal(fs.existsSync(sharedDir), true);

      writeFile(childWorkspaces[1].path, 'dirty.txt', 'uncommitted\n');
      const invalid = await request('POST', `/api/projects/${group.id}/tasks/${parent.id}/multitask/repos/${children[1].id}/close`, { discard: 'yes' });
      assert.equal(invalid.status, 400);
      const dirty = await request<{ error: string; blockers: { files: string[] } }>(
        'POST', `/api/projects/${group.id}/tasks/${parent.id}/multitask/repos/${children[1].id}/close`, {},
      );
      assert.equal(dirty.status, 409);
      assert.ok(dirty.body.blockers.files.some(file => file.includes('dirty.txt')));
      assert.ok(workspaces.activeWorkspace(children[1].id));

      const second = await request<{ repo: { status: string }; parent_task: { status: string; closed_at: string | null } }>(
        'POST', `/api/projects/${group.id}/tasks/${parent.id}/multitask/repos/${children[1].id}/close`, { discard: true },
      );
      assert.equal(second.status, 200);
      assert.equal(second.body.repo.status, 'closed');
      assert.equal(second.body.parent_task.status, 'done');
      assert.ok(second.body.parent_task.closed_at);
      assert.equal(fs.existsSync(childWorkspaces[1].path), false);
      assert.equal(fs.existsSync(sharedDir), false);
      assert.ok(git(fixture.entries[1].repo, 'rev-parse', '--verify', 'refs/heads/' + childWorkspaces[1].branch));
    });

    await t.test('aggregated close-check reports every open child worktree and full close removes them', async () => {
      const fixture = await makeFixture('check', 2);
      const { group, parent, children, workspaces: childWorkspaces } = fixture;
      await workspaces.sharedDirForMultitask(parent.id);
      writeFile(childWorkspaces[0].path, 'dirty-a.txt', 'A dirty\n');
      writeFile(childWorkspaces[0].path, 'committed.txt', 'Committed\n');
      git(childWorkspaces[0].path, 'add', 'committed.txt');
      git(childWorkspaces[0].path, 'commit', '-m', 'Unpushed change');
      writeFile(childWorkspaces[1].path, 'dirty-b.txt', 'B dirty\n');

      const check = await request<{
        files: string[]; commits: string[];
        repos: { child_task_id: string; project_id: string; blockers: { files: string[]; commits: string[] } }[];
      }>('GET', `/api/projects/${group.id}/tasks/${parent.id}/close-check`);
      assert.equal(check.status, 200);
      assert.ok(check.body.files.some(file => file.includes('dirty-a.txt')));
      assert.ok(check.body.files.some(file => file.includes('dirty-b.txt')));
      assert.equal(check.body.commits.length, 1);
      assert.equal(check.body.repos.length, 2);
      const repoA = check.body.repos.find(repo => repo.child_task_id === children[0].id)!;
      const repoB = check.body.repos.find(repo => repo.child_task_id === children[1].id)!;
      assert.equal(repoA.project_id, fixture.entries[0].project.id);
      assert.ok(repoA.blockers.files.some(file => file.includes('dirty-a.txt')));
      assert.equal(repoA.blockers.commits.length, 1);
      assert.ok(repoB.blockers.files.some(file => file.includes('dirty-b.txt')));

      const refused = await request<{ blockers: { files: string[] } }>(
        'POST', `/api/projects/${group.id}/tasks/${parent.id}/close`, {},
      );
      assert.equal(refused.status, 409);
      assert.ok(refused.body.blockers.files.length >= 2);
      assert.equal(tasks.getTask(parent.id)?.closed_at, null);
      assert.ok(workspaces.activeWorkspace(children[0].id));
      assert.ok(workspaces.activeWorkspace(children[1].id));
      assert.equal(fs.existsSync(workspaces.sharedDirPath(parent.id)), true);

      const closed = await request<{ status: string }>(
        'POST', `/api/projects/${group.id}/tasks/${parent.id}/close`, { discard: true },
      );
      assert.equal(closed.status, 200);
      assert.equal(closed.body.status, 'done');
      assert.equal(workspaces.activeWorkspace(children[0].id), null);
      assert.equal(workspaces.activeWorkspace(children[1].id), null);
      assert.equal(fs.existsSync(workspaces.sharedDirPath(parent.id)), false);
      assert.equal(fs.existsSync(childWorkspaces[0].path), false);
      assert.equal(fs.existsSync(childWorkspaces[1].path), false);
    });

    await t.test('closing child works individually keeps the parent open until the last child closes', async () => {
      const fixture = await makeFixture('child-close', 2);
      const { group, parent, children, workspaces: childWorkspaces } = fixture;
      const sharedDir = await workspaces.sharedDirForMultitask(parent.id);

      await actions.closeWork(children[0].id);
      assert.equal(tasks.getTask(children[0].id)?.status, 'done');
      assert.equal(tasks.getTask(parent.id)?.closed_at, null);
      assert.equal(fs.existsSync(childWorkspaces[0].path), false);
      assert.equal(fs.existsSync(sharedDir), true);

      await actions.closeWork(children[1].id);
      assert.equal(tasks.getTask(children[1].id)?.status, 'done');
      assert.equal(tasks.getTask(parent.id)?.status, 'done');
      assert.ok(tasks.getTask(parent.id)?.closed_at);
      assert.equal(fs.existsSync(childWorkspaces[1].path), false);
      assert.equal(fs.existsSync(sharedDir), false);
      const check = await request<{ repos: { blockers: { files: string[]; commits: string[] } }[] }>(
        'GET', `/api/projects/${group.id}/tasks/${parent.id}/close-check`,
      );
      assert.equal(check.status, 200);
      assert.deepEqual(check.body.repos, []);
    });

    await t.test('deleting a multitask refuses dirty child worktrees without discard and cleans all children otherwise', async () => {
      const dirtyFixture = await makeFixture('delete-dirty', 2);
      await workspaces.sharedDirForMultitask(dirtyFixture.parent.id);
      writeFile(dirtyFixture.workspaces[1].path, 'dirty.txt', 'Keep me\n');
      const refused = await request<{ blockers: { files: string[] } }>(
        'DELETE', `/api/projects/${dirtyFixture.group.id}/tasks/${dirtyFixture.parent.id}`,
      );
      assert.equal(refused.status, 409);
      assert.ok(refused.body.blockers.files.some(file => file.includes('dirty.txt')));
      assert.ok(tasks.getTask(dirtyFixture.parent.id));
      assert.ok(tasks.getTask(dirtyFixture.children[0].id));
      assert.ok(workspaces.activeWorkspace(dirtyFixture.children[0].id));
      assert.equal(fs.existsSync(workspaces.sharedDirPath(dirtyFixture.parent.id)), true);

      const discarded = await request('DELETE', `/api/projects/${dirtyFixture.group.id}/tasks/${dirtyFixture.parent.id}?discard=1`);
      assert.equal(discarded.status, 204);
      assert.equal(tasks.getTask(dirtyFixture.parent.id), null);
      assert.equal(tasks.getTask(dirtyFixture.children[0].id), null);
      assert.equal(tasks.getTask(dirtyFixture.children[1].id), null);
      assert.equal(fs.existsSync(dirtyFixture.workspaces[0].path), false);
      assert.equal(fs.existsSync(dirtyFixture.workspaces[1].path), false);
      assert.equal(fs.existsSync(workspaces.sharedDirPath(dirtyFixture.parent.id)), false);
      assert.ok(git(dirtyFixture.entries[1].repo, 'rev-parse', '--verify', 'refs/heads/' + dirtyFixture.workspaces[1].branch));

      const cleanFixture = await makeFixture('delete-clean', 1);
      await workspaces.sharedDirForMultitask(cleanFixture.parent.id);
      const removed = await request('DELETE', `/api/projects/${cleanFixture.group.id}/tasks/${cleanFixture.parent.id}`);
      assert.equal(removed.status, 204);
      assert.equal(tasks.getTask(cleanFixture.parent.id), null);
      assert.equal(tasks.getTask(cleanFixture.children[0].id), null);
      assert.equal(fs.existsSync(cleanFixture.workspaces[0].path), false);
      assert.equal(fs.existsSync(workspaces.sharedDirPath(cleanFixture.parent.id)), false);
    });

    await t.test('reopen rejects merged multitask MRs and recreates worktrees of unmerged repositories', async () => {
      const fixture = await makeFixture('reopen', 2);
      const { group, parent, children, workspaces: childWorkspaces } = fixture;
      await workspaces.sharedDirForMultitask(parent.id);
      await actions.closeWork(parent.id);
      assert.equal(tasks.getTask(parent.id)?.status, 'done');
      assert.equal(fs.existsSync(workspaces.sharedDirPath(parent.id)), false);
      const link = JSON.stringify({ iid: 1, url: 'https://host/mr/1', state: 'opened' });
      db.prepare('UPDATE tasks SET mr_link = ? WHERE id = ?').run(link, children[0].id);
      db.prepare('UPDATE tasks SET mr_link = ? WHERE id = ?').run(link, children[1].id);
      const mrs = mergeRequests.taskMrs();
      const originalRefresh = mrs.refresh;
      const states = new Map<string, string>();
      mrs.refresh = (async (_projectId: string, taskId: string) => ({ state: states.get(taskId) ?? 'opened' })) as typeof mrs.refresh;
      try {
        states.set(children[0].id, 'merged');
        states.set(children[1].id, 'merged');
        const allMerged = await request<{ error: string }>(
          'POST', `/api/projects/${group.id}/tasks/${parent.id}/reopen`,
        );
        assert.equal(allMerged.status, 409);
        assert.match(allMerged.body.error, /МР влит/);
        assert.equal(tasks.getTask(parent.id)?.status, 'done');
        assert.equal(fs.existsSync(workspaces.sharedDirPath(parent.id)), false);

        states.set(children[1].id, 'opened');
        const reopened = await request<{ status: string; closed_at: string | null }>(
          'POST', `/api/projects/${group.id}/tasks/${parent.id}/reopen`,
        );
        assert.equal(reopened.status, 200);
        assert.equal(reopened.body.status, 'in_progress');
        assert.equal(reopened.body.closed_at, null);
        assert.equal(tasks.getTask(children[0].id)?.status, 'done');
        assert.equal(workspaces.activeWorkspace(children[0].id), null);
        assert.equal(tasks.getTask(children[1].id)?.status, 'in_progress');
        const restored = workspaces.activeWorkspace(children[1].id);
        assert.ok(restored);
        assert.equal(restored.branch, childWorkspaces[1].branch);
        assert.equal(fs.existsSync(restored.path), true);
        assert.equal(fs.existsSync(workspaces.sharedDirPath(parent.id)), true);
      } finally {
        mrs.refresh = originalRefresh;
      }
    });

    await t.test('child switch-branch works while the multitask queue is stopped and refuses while it is running', async () => {
      const fixture = await makeFixture('branch', 2);
      const { group, parent, children, entries, workspaces: childWorkspaces } = fixture;
      git(entries[1].repo, 'branch', 'alternative');
      const queue = execution.getQueue(parent.id, group.id);
      queue.status = 'running';
      execution.saveQueue(queue);
      const refused = await request<{ error: string }>(
        'POST', `/api/projects/${entries[1].project.id}/tasks/${children[1].id}/switch-branch`, { branch: 'alternative' },
      );
      assert.equal(refused.status, 409);
      assert.equal(workspaces.activeWorkspace(children[1].id)?.branch, childWorkspaces[1].branch);

      queue.status = 'idle';
      execution.saveQueue(queue);
      const switched = await request<{ workspace: { branch: string } }>(
        'POST', `/api/projects/${entries[1].project.id}/tasks/${children[1].id}/switch-branch`, { branch: 'alternative' },
      );
      assert.equal(switched.status, 200);
      assert.equal(switched.body.workspace.branch, 'alternative');
      assert.equal(workspaces.activeWorkspace(children[1].id)?.branch, 'alternative');
      assert.equal(tasks.getTask(children[1].id)?.branch_name, 'alternative');
    });
  } finally {
    if (server) await new Promise<void>(resolve => server!.close(() => resolve()));
    if (agents) await agents.shutdownSessions().catch(() => {});
    closeDb?.();
    assert.ok(temporary.startsWith(path.join(os.tmpdir(), 'plangent-multitask-lifecycle-')));
    fs.rmSync(temporary, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
  }
});
