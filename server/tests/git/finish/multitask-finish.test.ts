import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import type { FinishOptions, FinishRun, MultitaskFinishRepoPlan } from '../../../../contracts';

test('multitask finish: guards, ordered chain, pause/continue, skip finalization and finish options', async t => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-multitask-finish-'));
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
  const waitUntil = async (check: () => boolean, message = 'timed out', timeout = 10_000) => {
    const deadline = Date.now() + timeout;
    while (!check()) {
      assert.ok(Date.now() < deadline, message);
      await new Promise(resolve => setTimeout(resolve, 20));
    }
  };
  const errorStatus = (status: number) => (error: unknown) =>
    error instanceof Error && (error as { status?: number }).status === status;

  let closeDb: (() => void) | undefined;
  let agents: typeof import('../../../core/agents') | undefined;
  let restoreMocks: (() => void) | undefined;
  try {
    await import('../../../core-services');
    const { initializeAgentPresets } = await import('../../../core/agents/catalog/seed');
    initializeAgentPresets();
    const schema = await import('../../../infrastructure/db/schema');
    closeDb = schema.closeDb;
    const helpers = await import('../../../core/agents/sessions/sessions');
    agents = await import('../../../core/agents');
    const projects = await import('../../../core/projects');
    const tasks = await import('../../../core/tasks');
    const workspaces = await import('../../../core/workspaces');
    const execution = await import('../../../core/execution');
    const workSync = await import('../../../core/work');
    const finish = await import('../../../core/git/finish');
    const finishStore = await import('../../../core/git/finish/store');
    const finishMain = await import('../../../core/git/finish/index');
    const multis = await import('../../../core/git/finish/multitask');
    const mergeRequests = await import('../../../core/git/merge-requests');

    agents.initSessions();
    execution.initQueues();
    const db = schema.getDb();
    const agentRow = db.prepare('SELECT id FROM agents LIMIT 1').get() as { id: string } | undefined;
    assert.ok(agentRow, 'agent preset must be seeded');

    let repoCounter = 0;
    const makeRepo = (name: string, files: Record<string, string> = { 'a.txt': 'base\n' }) => {
      repoCounter += 1;
      const parent = path.join(temporary, 'repos');
      fs.mkdirSync(parent, { recursive: true });
      const remote = path.join(parent, `${name}-${repoCounter}-origin.git`);
      const repo = path.join(parent, `${name}-${repoCounter}`);
      git(parent, 'init', '--bare', remote);
      fs.mkdirSync(repo, { recursive: true });
      git(repo, 'init', '-b', 'main');
      git(repo, 'config', 'user.name', 'Multitask Finish');
      git(repo, 'config', 'user.email', 'multitask-finish@example.invalid');
      git(repo, 'config', 'core.autocrlf', 'false');
      for (const [relative, content] of Object.entries(files)) writeFile(repo, relative, content);
      git(repo, 'add', '.');
      git(repo, 'commit', '-m', 'Initial fixture');
      git(repo, 'remote', 'add', 'origin', remote);
      git(repo, 'push', '-u', 'origin', 'main');
      return repo;
    };
    const makeFixture = (tag: string, count = 3) => {
      const group = projects.createProject({ kind: 'group', name: 'Multitask Finish Group ' + tag, repo_path: path.join(temporary, 'group-' + tag) });
      fs.mkdirSync(group.repo_path, { recursive: true });
      const entries: { project: ReturnType<typeof projects.createProject>; repo: string }[] = [];
      for (let index = 0; index < count; index += 1) {
        const letter = String.fromCharCode(97 + index);
        const repo = makeRepo(`${tag}-${letter}`, { [`${letter}.txt`]: `${letter} base\n`, 'contract.txt': 'contract v1\n' });
        const project = projects.createProject({
          name: `Repo ${tag} ${letter}`, key: `repo-${tag}-${letter}`, repo_path: repo, group_id: group.id,
          default_agent_id: agentRow!.id, git_settings: { base_branch: 'main' },
        });
        entries.push({ project, repo });
      }
      return { group, entries };
    };
    let taskCounter = 0;
    const setupTask = async (fixture: ReturnType<typeof makeFixture>, stages: number[], withSnapshots = true) => {
      taskCounter += 1;
      const index = taskCounter;
      const parent = tasks.createTask({ project_id: fixture.group.id, key: `MT-FIN-${index}`, title: `Multitask finish ${index}` });
      const children = [];
      const activeWorkspaces = [];
      const repoRecords = [];
      for (let i = 0; i < fixture.entries.length; i += 1) {
        const entry = fixture.entries[i];
        const child = tasks.createTask({ project_id: entry.project.id, key: `FIN-${index}-${i}`, parent_task_id: parent.id });
        const workspace = await workspaces.createWorkspace(child.id, { branch: `feature/fin-${index}-${i}`, base: 'main' });
        const record = tasks.createMultitaskRepo({
          parent_task_id: parent.id, child_task_id: child.id, project_id: entry.project.id,
          stage_order: stages[i] ?? 0, position: i,
        });
        children.push(child);
        activeWorkspaces.push(workspace);
        repoRecords.push(record);
      }
      if (withSnapshots) for (const child of children) await execution.captureUpstreamSnapshots(child.id);
      return { parent, children, workspaces: activeWorkspaces, records: repoRecords };
    };
    const approveAll = async (setup: Awaited<ReturnType<typeof setupTask>>) => {
      for (const child of setup.children) await workSync.approveMultitaskRepo(setup.parent.id, child.id, { approved: true });
    };
    const plansFor = (
      setup: Awaited<ReturnType<typeof setupTask>>,
      scenarios: MultitaskFinishRepoPlan['scenario'][],
    ): MultitaskFinishRepoPlan[] => setup.children.map((child, index) => ({
      child_task_id: child.id,
      project_id: setup.records[index].project_id,
      scenario: scenarios[index] ?? scenarios[scenarios.length - 1] ?? 'commits',
    }));

    const finishService = finish.finishes();
    const mrService = mergeRequests.taskMrs();
    const originalStart = finishService.start;
    const originalUpdateMr = mrService.updateMergeRequest;
    const startCalls: { projectId: string; input: FinishOptions }[] = [];
    const updateMrCalls: { projectId: string; taskId: string; input: { title?: string; description?: string } }[] = [];
    let startHandler: (projectId: string, input: FinishOptions) => Promise<FinishRun | null> = async () => {
      throw new Error('Unexpected finish start');
    };
    let updateMrHandler: (projectId: string, taskId: string, input: { title?: string; description?: string }) => Promise<unknown> = async () => ({});
    finishService.start = ((projectId: string, input: FinishOptions) => {
      startCalls.push({ projectId, input });
      return startHandler(projectId, input);
    }) as typeof finishService.start;
    mrService.updateMergeRequest = ((projectId: string, taskId: string, input: { title?: string; description?: string }) => {
      updateMrCalls.push({ projectId, taskId, input });
      return updateMrHandler(projectId, taskId, input);
    }) as typeof mrService.updateMergeRequest;
    const restoreServices = () => {
      finishService.start = originalStart;
      mrService.updateMergeRequest = originalUpdateMr;
    };
    restoreMocks = restoreServices;

    const fakeFinish = (
      projectId: string,
      input: FinishOptions,
      status: FinishRun['status'],
      extra: Partial<FinishRun> = {},
    ): FinishRun => {
      const workspace = input.task_id ? workspaces.activeWorkspace(input.task_id) : null;
      const now = new Date().toISOString();
      return finishStore.insertFinish({
        id: randomUUID(),
        project_id: projectId,
        task_id: input.task_id ?? null,
        workspace_id: workspace?.id ?? null,
        scenario: (input.scenario === 'nothing' ? 'commits' : input.scenario) as FinishRun['scenario'],
        options: input,
        base_head: 'a'.repeat(40),
        branch: workspace?.branch ?? 'feature',
        snapshot_tree: 'b'.repeat(40),
        stage: status === 'complete' ? 'done' : status === 'running' ? 'commits' : 'confirmation',
        status,
        commits: [],
        session_id: null,
        note: '',
        error: '',
        output: '',
        pushed: status === 'complete',
        mr_url: null,
        mr_draft: null,
        hook_changes: [],
        created_at: now,
        updated_at: now,
        ...extra,
      });
    };

    await t.test('start refuses unapproved and stale repositories, including skip plans', async () => {
      const fixture = makeFixture('guard', 2);
      const setup = await setupTask(fixture, [0, 1]);
      const plans = plansFor(setup, ['commits', 'skip']);
      await assert.rejects(multis.startMultitaskFinish(setup.parent.id, { cross_link_mrs: true, repos: plans }), errorStatus(409));
      assert.equal(multis.getActiveMultitaskFinish(setup.parent.id), null);
      await approveAll(setup);
      writeFile(setup.workspaces[0].path, 'a.txt', 'changed upstream\n');
      await assert.rejects(multis.startMultitaskFinish(setup.parent.id, { cross_link_mrs: true, repos: plans }), errorStatus(409));
      assert.equal(multis.getActiveMultitaskFinish(setup.parent.id), null);
      assert.equal(startCalls.length, 0);
    });

    await t.test('shuffled plans run in stored order, clean links before commit and cross-link early MRs non-fatally', async () => {
      startCalls.length = 0;
      updateMrCalls.length = 0;
      const fixture = makeFixture('order', 3);
      const setup = await setupTask(fixture, [0, 1, 2], false);
      projects.createGroupRepoLink(fixture.group.id, {
        upstream_project_id: setup.records[0].project_id,
        target_project_id: setup.records[1].project_id,
        copy_files: [{ from: 'contract.txt', to: 'contracts/contract.txt', cleanup: true }],
        after_complete: '', before_start: '', before_finish: '',
      });
      const applied = await workspaces.applyRepoLinksForTarget(setup.children[1].id);
      assert.equal(applied.ok, true);
      const copied = path.join(setup.workspaces[1].path, 'contracts', 'contract.txt');
      assert.equal(fs.existsSync(copied), true);
      for (const child of setup.children) await execution.captureUpstreamSnapshots(child.id);
      await approveAll(setup);
      const urls = ['https://host/mr/a', 'https://host/mr/b', 'https://host/mr/c'];
      startHandler = async (projectId, input) => {
        const index = fixture.entries.findIndex(entry => entry.project.id === projectId);
        if (index === 1) assert.equal(fs.existsSync(copied), false, 'cleanup=true files are removed before finish starts');
        return fakeFinish(projectId, input, 'complete', {
          scenario: 'full',
          mr_url: urls[index],
          mr_draft: { title: `MR ${index}`, description: `Description ${index}` },
        });
      };
      updateMrHandler = async (_projectId, taskId) => {
        if (taskId === setup.children[1].id) throw new Error('host rejected update');
        return {} as never;
      };
      const shuffled = plansFor(setup, ['full', 'full', 'full']).reverse();
      const run = await multis.startMultitaskFinish(setup.parent.id, { cross_link_mrs: true, repos: shuffled });
      assert.equal(run.status, 'complete');
      assert.deepEqual(run.items.map(item => item.child_task_id), setup.children.map(child => child.id));
      assert.deepEqual(startCalls.map(call => call.projectId), fixture.entries.map(entry => entry.project.id));
      assert.ok(startCalls.every(call => call.input.skipAutoClose === true));
      assert.match(startCalls[1].input.upstreamMrLinks ?? '', /https:\/\/host\/mr\/a/);
      assert.match(startCalls[2].input.upstreamMrLinks ?? '', /https:\/\/host\/mr\/a/);
      assert.match(startCalls[2].input.upstreamMrLinks ?? '', /https:\/\/host\/mr\/b/);
      assert.equal(updateMrCalls.length, 2);
      const firstUpdate = updateMrCalls.find(call => call.taskId === setup.children[0].id)!;
      assert.match(firstUpdate.input.description ?? '', /Description 0/);
      for (const url of urls) assert.ok(firstUpdate.input.description?.includes(url), 'full chain links are appended');
      assert.ok(run.warnings.some(warning => /host rejected update/.test(warning)));
      assert.ok(run.warnings.some(warning => warning.includes(urls[1])));
      assert.equal(tasks.getTask(setup.children[0].id)?.closed_at !== null, true);
      assert.equal(tasks.getTask(setup.parent.id)?.status, 'done');
    });

    await t.test('pause on the second repository keeps the first worktree open and continue resumes from the second', async () => {
      startCalls.length = 0;
      const fixture = makeFixture('pause', 3);
      const setup = await setupTask(fixture, [0, 1, 2]);
      await approveAll(setup);
      let secondFinishId = '';
      startHandler = async (projectId, input) => {
        if (projectId === fixture.entries[0].project.id) {
          return fakeFinish(projectId, input, 'complete', { scenario: 'commits', pushed: false });
        }
        if (projectId === fixture.entries[1].project.id) {
          const running = fakeFinish(projectId, input, 'running', { scenario: 'commits' });
          secondFinishId = running.id;
          return running;
        }
        return fakeFinish(projectId, input, 'complete', { scenario: 'commits', pushed: false });
      };
      const pending = multis.startMultitaskFinish(setup.parent.id, {
        cross_link_mrs: false,
        repos: plansFor(setup, ['commits', 'commits', 'commits']),
      });
      await waitUntil(() => startCalls.length === 2 && !!secondFinishId, 'second finish should start');
      finishStore.updateFinish(secondFinishId, { status: 'waiting', stage: 'confirmation' });
      const paused = await pending;
      assert.equal(paused.status, 'waiting');
      assert.equal(paused.current_index, 1);
      assert.equal(paused.items[0].status, 'complete');
      assert.equal(paused.items[1].status, 'waiting');
      assert.equal(paused.items[2].status, 'queued');
      assert.equal(startCalls.length, 2);
      assert.equal(fs.existsSync(setup.workspaces[0].path), true, 'first worktree stays open while the chain is paused');
      assert.equal(tasks.getTask(setup.children[0].id)?.closed_at, null);

      finishStore.updateFinish(secondFinishId, { status: 'complete', stage: 'done', pushed: true, mr_url: 'https://host/mr/b' });
      const continued = await multis.continueMultitaskFinish(setup.parent.id, paused.id);
      assert.equal(continued.status, 'complete');
      assert.deepEqual(startCalls.map(call => call.projectId), fixture.entries.map(entry => entry.project.id));
      assert.ok(continued.items.every(item => item.status === 'complete'));
      assert.equal(tasks.getTask(setup.parent.id)?.status, 'done');
      assert.equal(fs.existsSync(setup.workspaces[0].path), false);
      assert.equal(fs.existsSync(workspaces.sharedDirPath(setup.parent.id)), false);
    });

    await t.test('clean skip closes with the parent; dirty skip stays open with a warning', async () => {
      startCalls.length = 0;
      const cleanFixture = makeFixture('skip-clean', 1);
      const clean = await setupTask(cleanFixture, [0]);
      await approveAll(clean);
      startHandler = async () => { throw new Error('skip repositories must not start finish'); };
      const cleanRun = await multis.startMultitaskFinish(clean.parent.id, {
        cross_link_mrs: false,
        repos: plansFor(clean, ['skip']),
      });
      assert.equal(cleanRun.status, 'complete');
      assert.equal(cleanRun.items[0].status, 'skipped');
      assert.deepEqual(cleanRun.warnings, []);
      assert.equal(startCalls.length, 0);
      assert.equal(tasks.getTask(clean.children[0].id)?.status, 'done');
      assert.equal(tasks.getTask(clean.parent.id)?.status, 'done');
      assert.equal(fs.existsSync(workspaces.sharedDirPath(clean.parent.id)), false);
      assert.equal(fs.existsSync(clean.workspaces[0].path), false);

      startCalls.length = 0;
      const dirtyFixture = makeFixture('skip-dirty', 1);
      const dirty = await setupTask(dirtyFixture, [0]);
      writeFile(dirty.workspaces[0].path, 'dirty-untracked.txt', 'work in progress\n');
      await approveAll(dirty);
      const dirtyRun = await multis.startMultitaskFinish(dirty.parent.id, {
        cross_link_mrs: false,
        repos: plansFor(dirty, ['skip']),
      });
      assert.equal(dirtyRun.status, 'complete');
      assert.equal(dirtyRun.warnings.length, 1);
      assert.match(dirtyRun.warnings[0], /skip/i);
      assert.equal(tasks.getTask(dirty.children[0].id)?.closed_at, null);
      assert.equal(tasks.getTask(dirty.parent.id)?.closed_at, null);
      assert.equal(fs.existsSync(dirty.workspaces[0].path), true);
      assert.equal(fs.existsSync(workspaces.sharedDirPath(dirty.parent.id)), true);
      assert.equal(startCalls.length, 0);
    });

    await t.test('finish service keeps work open with skipAutoClose and includes upstream MR links in the draft', async () => {
      const fixture = makeFixture('options', 1);
      const setup = await setupTask(fixture, [0], false);
      writeFile(setup.workspaces[0].path, 'a.txt', 'changed finish\n');
      const created: { input: { title?: string; description?: string } }[] = [];
      const prompt = async (sessionId: string) => { helpers.updateSession(sessionId, { status: 'ready' }); };
      const service = finishMain.createFinishService({
        prompt,
        close: async () => {},
        resolve: async () => ({}) as never,
        mrs: {
          preview: async () => ({
            head: 'a'.repeat(40), task_id: setup.children[0].id, connection_id: 'c', project_path: 'g/p',
            source_branch: 'feature', target_branch: 'main', title: 'default', description: 'Template body',
          }),
          create: async (_projectId, input) => {
            created.push({ input });
            return { web_url: 'https://host/mr/new' } as never;
          },
        },
      });
      const links = '<!-- plangent:upstream-mr-links -->\n## Upstream MR\n- @repo-a: https://host/mr/upstream';
      const run = (await service.start(fixture.entries[0].project.id, {
        scenario: 'full', task_id: setup.children[0].id, targetBranch: 'main',
        skipAutoClose: true, upstreamMrLinks: links,
      }))!;
      assert.equal(run.options.skipAutoClose, true);
      const context = await service.context(run.id);
      assert.match(context.mr?.template?.description ?? '', /https:\/\/host\/mr\/upstream/);
      await service.setCommits(run.id, [{ files: ['a.txt'], title: 'Change a' }], true);
      await service.setMergeRequest(run.id, 'Title', 'Body');
      assert.match(finishStore.getFinish(run.id).mr_draft?.description ?? '', /Body/);
      assert.match(finishStore.getFinish(run.id).mr_draft?.description ?? '', /https:\/\/host\/mr\/upstream/);
      await service.finishCommits(run.id);
      const accepted = await service.accept(run.id);
      assert.equal(accepted.status, 'complete');
      assert.match(created[0]?.input.description ?? '', /https:\/\/host\/mr\/upstream/);
      assert.equal(tasks.getTask(setup.children[0].id)?.closed_at, null, 'skipAutoClose leaves the work open');
      assert.ok(workspaces.activeWorkspace(setup.children[0].id));
      assert.equal(git(setup.workspaces[0].path, 'log', '-1', '--format=%s'), 'Change a');
    });

    await t.test('finish service keeps close behavior for single runs', async () => {
      const fixture = makeFixture('single', 1);
      const setup = await setupTask(fixture, [0], false);
      writeFile(setup.workspaces[0].path, 'a.txt', 'changed single\n');
      const service = finishMain.createFinishService({
        prompt: async (sessionId: string) => { helpers.updateSession(sessionId, { status: 'ready' }); },
        close: async () => {},
        resolve: async () => ({}) as never,
      });
      const run = (await service.start(fixture.entries[0].project.id, {
        scenario: 'commits', task_id: setup.children[0].id, autoContinue: true,
      }))!;
      await service.setCommits(run.id, [{ files: ['a.txt'], title: 'Single change' }], true);
      const completed = await service.finishCommits(run.id);
      assert.equal(completed.status, 'complete');
      await waitUntil(() => tasks.getTask(setup.children[0].id)?.status === 'done', 'single finish closes the work');
      await waitUntil(() => !fs.existsSync(setup.workspaces[0].path), 'single finish removes the worktree');
    });

    await t.test('concurrent starts reserve one active chain atomically', async () => {
      startCalls.length = 0;
      const fixture = makeFixture('concurrent', 2);
      const setup = await setupTask(fixture, [0, 1]);
      await approveAll(setup);
      startHandler = async (projectId, input) => fakeFinish(projectId, input, 'waiting', { stage: 'confirmation' });
      const [first, second] = await Promise.allSettled([
        multis.startMultitaskFinish(setup.parent.id, { cross_link_mrs: false, repos: plansFor(setup, ['commits', 'commits']) }),
        multis.startMultitaskFinish(setup.parent.id, { cross_link_mrs: false, repos: plansFor(setup, ['commits', 'commits']) }),
      ]);
      const fulfilled = [first, second].filter(result => result.status === 'fulfilled');
      const rejected = [first, second].filter(result => result.status === 'rejected') as PromiseRejectedResult[];
      assert.equal(fulfilled.length, 1);
      assert.equal(rejected.length, 1);
      assert.ok(errorStatus(409)(rejected[0].reason));
      assert.equal(startCalls.length, 1, 'the second start must not launch another child finish');
      assert.ok(multis.getActiveMultitaskFinish(setup.parent.id));
    });

    await t.test('cancel keeps the chain active while a child push or MR is running', async () => {
      startCalls.length = 0;
      const fixture = makeFixture('cancel-running', 2);
      const setup = await setupTask(fixture, [0, 1]);
      await approveAll(setup);
      let secondFinishId = '';
      startHandler = async (projectId, input) => {
        if (fixture.entries[0].project.id === projectId) {
          return fakeFinish(projectId, input, 'complete', { scenario: 'commits', pushed: false });
        }
        const running = fakeFinish(projectId, input, 'waiting', { scenario: 'push', stage: 'confirmation' });
        secondFinishId = running.id;
        return running;
      };
      const waiting = await multis.startMultitaskFinish(setup.parent.id, { cross_link_mrs: false, repos: plansFor(setup, ['commits', 'push']) });
      assert.equal(waiting.status, 'waiting');
      assert.ok(secondFinishId);
      finishStore.updateFinish(secondFinishId, { status: 'running', stage: 'push' });
      await assert.rejects(
        multis.cancelMultitaskFinish(setup.parent.id, waiting.id),
        (error: unknown) => errorStatus(409)(error) && /push/i.test((error as Error).message),
      );
      const stillActive = multis.getActiveMultitaskFinish(setup.parent.id);
      assert.ok(stillActive, 'the chain stays active while push is running');
      assert.equal(stillActive.status, 'waiting');
      assert.equal(stillActive.items[1].status, 'waiting');
      finishStore.updateFinish(secondFinishId, { status: 'waiting', stage: 'confirmation' });
      const cancelled = await multis.cancelMultitaskFinish(setup.parent.id, waiting.id);
      assert.equal(cancelled.status, 'cancelled');
      assert.equal(cancelled.items[1].status, 'cancelled');
    });

    await t.test('finalization refuses to discard late files in a completed repo and leaves worktrees open', async () => {
      startCalls.length = 0;
      const fixture = makeFixture('late-dirty', 2);
      const setup = await setupTask(fixture, [0, 1]);
      await approveAll(setup);
      let secondFinishId = '';
      startHandler = async (projectId, input) => {
        if (fixture.entries[0].project.id === projectId) {
          return fakeFinish(projectId, input, 'complete', { scenario: 'commits', pushed: false });
        }
        const running = fakeFinish(projectId, input, 'waiting', { scenario: 'commits', stage: 'confirmation' });
        secondFinishId = running.id;
        return running;
      };
      const waiting = await multis.startMultitaskFinish(setup.parent.id, { cross_link_mrs: false, repos: plansFor(setup, ['commits', 'commits']) });
      assert.equal(waiting.status, 'waiting');
      writeFile(setup.workspaces[0].path, 'late-edit.txt', 'keep me\n');
      finishStore.updateFinish(secondFinishId, { status: 'complete', stage: 'done', pushed: true });
      const completed = await multis.continueMultitaskFinish(setup.parent.id, waiting.id);
      assert.equal(completed.status, 'complete');
      assert.ok(completed.warnings.some(warning => /не закрыт|незакоммиченные/i.test(warning)), 'warning explains why the repo stayed open');
      assert.equal(tasks.getTask(setup.children[0].id)?.closed_at, null);
      assert.equal(tasks.getTask(setup.parent.id)?.closed_at, null);
      assert.equal(fs.existsSync(path.join(setup.workspaces[0].path, 'late-edit.txt')), true);
      assert.equal(fs.existsSync(workspaces.sharedDirPath(setup.parent.id)), true);
    });
  } finally {
    restoreMocks?.();
    if (agents) await agents.shutdownSessions().catch(() => {});
    closeDb?.();
    fs.rmSync(temporary, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
  }
});
