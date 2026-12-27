import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import Database from 'better-sqlite3';

const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-task-workspaces-'));
process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');

test('workspace migration on fresh and existing databases', async () => {
  const { migrate } = await import('../../infrastructure/db/schema');
  for (const existing of [false, true]) {
    const db = new Database(':memory:');
    db.pragma('foreign_keys = ON');
    try {
      if (existing) {
        migrate(db);
        db.exec('DROP TABLE workspaces');
      }
      migrate(db);
      db.exec(`INSERT INTO projects(id,name,repo_path,kind) VALUES ('p','P','/p','project'),('g','G','/g','group');
        INSERT INTO tasks(id,project_id,key) VALUES ('t','p','T'),('t2','p','T2'),('gt','g','G');`);
      const insert = db.prepare(`INSERT INTO workspaces(id,project_id,task_id,branch,base_branch,path,status) VALUES (?,?,?,?, 'main','/w','ready')`);
      insert.run('w', 'p', 't', 'feature');
      assert.throws(() => insert.run('w2', 'p', 't2', 'feature'), /UNIQUE/);
      assert.throws(() => insert.run('w2', 'p', 't', 'other'), /UNIQUE/);
      assert.throws(() => insert.run('gw', 'g', 'gt', 'group'), /ordinary project/);
      assert.throws(() => insert.run('gw', 'p', 'gt', 'group'), /ordinary project/);
      migrate(db);
      assert.equal((db.prepare('SELECT status FROM workspaces WHERE id=?').get('w') as { status: string }).status, 'ready');
      db.exec("UPDATE workspaces SET status='removed' WHERE id='w'");
      insert.run('w2', 'p', 't', 'feature');
      assert.deepEqual(db.pragma('foreign_key_check'), []);
    } finally { db.close(); }
  }
});

test('workspace lifecycle, preparation, roots, permissions and library', async t => {
  const { initializeAgentPresets } = await import('../../core-services').then(() => import('../../core/settings'));
  initializeAgentPresets();
  // All mutating Git commands in this test are confined to disposable repositories.
  const git = (cwd: string, ...args: string[]) => {
    assert.ok(path.relative(temporary, cwd) && !path.relative(temporary, cwd).startsWith('..'));
    return execFileSync('git', args, { cwd, encoding: 'utf8', windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] }).trim();
  };
  const { getDb } = await import('../../infrastructure/db/schema');
  const projects = await import('../../core-services').then(() => import('../../core/projects'));
  const tasks = await import('../../core-services').then(() => import('../../core/tasks'));
  const workspaces = await import('../../core-services').then(() => import('../../core/workspaces/index'));
  const { prepareWorkspace, runSetupCommand, copyWorkspaceFiles } = await import('../../core-services').then(() => import('../../core/workspaces/prepare'));
  const { createSession, initSessions } = await import('../../core-services').then(() => import('../../core/agents/sessions/sessions'));
  const { permissionDecision } = await import('../../core-services').then(() => import('../../core/agents/sessions/permissions'));
  const { validateGitSettings } = await import('../../core-services').then(() => import('../../core/settings/git-settings'));
  initSessions();
  let n = 0;
  function fixture() {
    const prefix = path.join(temporary, String(++n));
    fs.mkdirSync(prefix);
    const remote = path.join(prefix, 'origin.git');
    git(prefix, 'init', '--bare', remote);
    const repo = path.join(prefix, 'repo');
    fs.mkdirSync(repo);
    git(repo, 'init', '-b', 'main');
    git(repo, 'config', 'user.name', 'Workspace Test');
    git(repo, 'config', 'user.email', 'workspace@example.invalid');
    fs.writeFileSync(path.join(repo, 'tracked.txt'), 'base');
    fs.writeFileSync(path.join(repo, '.gitignore'), '.env\nsetup.txt\n');
    git(repo, 'add', '.');
    git(repo, 'commit', '-m', 'Initial fixture');
    git(repo, 'remote', 'add', 'origin', remote);
    git(repo, 'push', '-u', 'origin', 'main');
    const project = projects.createProject({ name: 'Workspace ' + n, repo_path: repo });
    const task = tasks.createTask({ project_id: project.id, key: 'T-' + n });
    return { repo, project, task };
  }
  try {
    await t.test('create a new branch, reuse a free branch, reserve branches and recreate', async () => {
      const { repo, project, task } = fixture();
      assert.equal(workspaces.rootForTask(task.id), repo);
      assert.throws(() => workspaces.workspaceFolder(project, '../escape'));
      const created = await workspaces.createWorkspace(task.id, { branch: 'feature/new', base: 'main' });
      assert.equal(created.path, path.join(temporary, 'data', 'workspaces', project.id, task.key));
      assert.equal(created.status, 'ready');
      assert.equal(git(created.path, 'branch', '--show-current'), 'feature/new');
      assert.equal(git(repo, 'branch', '--show-current'), 'main');
      assert.equal(workspaces.rootForTask(task.id), created.path);
      const other = tasks.createTask({ project_id: project.id, key: 'Other' });
      await assert.rejects(workspaces.createWorkspace(other.id, { branch: 'feature/new', base: 'main' }), /already|уже/);
      await assert.rejects(workspaces.createWorkspace(other.id, { branch: 'main', base: 'main' }), /уже/);
      const recreated = await workspaces.recreateWorkspace(created.id);
      assert.equal(recreated.branch, created.branch);
      assert.equal(recreated.status, 'ready');
      await workspaces.removeWorkspace(recreated.id);
      assert.equal(workspaces.rootForTask(task.id), repo);
      assert.ok(git(repo, 'show-ref', '--verify', 'refs/heads/feature/new'));
      const reused = await workspaces.createWorkspace(task.id, { branch: 'feature/new', base: 'main' });
      assert.equal(reused.status, 'ready');
    });
    await t.test('readonly workspaces are detached, skip preparation and remove cleanly', async () => {
      const { repo, project, task } = fixture();
      fs.writeFileSync(path.join(repo, '.env'), 'SECRET=readonly');
      fs.mkdirSync(path.join(repo, 'node_modules'), { recursive: true });
      await projects.updateProject(project.id, { git_settings: {
        workspace_copy_files: ['.env'],
        workspace_link_dirs: ['node_modules'],
        workspace_setup_command: 'node -e "require(\'fs\').writeFileSync(\'setup.txt\',\'must not run\')"',
      } });
      const base = git(repo, 'rev-parse', 'HEAD');
      const branchesBefore = git(repo, 'for-each-ref', '--format=%(refname)', 'refs/heads');
      const created = await workspaces.createReadonlyWorkspace(task.id, { baseRef: 'main' });
      assert.equal(created.mode, 'readonly');
      assert.equal(created.branch, '');
      assert.equal(created.base_branch, 'main');
      assert.equal(created.port_slot, 0);
      assert.equal(created.setup_done, 1);
      assert.equal(created.status, 'ready');
      assert.equal(created.path, path.join(temporary, 'data', 'workspaces', project.id, task.key));
      assert.equal(git(created.path, 'rev-parse', 'HEAD'), base);
      assert.equal(git(created.path, 'rev-parse', '--abbrev-ref', 'HEAD'), 'HEAD');
      assert.equal(git(repo, 'for-each-ref', '--format=%(refname)', 'refs/heads'), branchesBefore);
      assert.equal(workspaces.activeWorkspace(task.id)?.id, created.id);
      assert.equal(workspaces.rootForTask(task.id), created.path);

      // Neither setup call may copy files, link dependencies or run the setup command.
      await workspaces.ensureWorkspaceSetup(task.id);
      const prepared = await prepareWorkspace(created.id);
      assert.equal(prepared.status, 'ready');
      assert.equal(prepared.setup_done, 1);
      assert.equal(prepared.port_slot, 0);
      assert.ok(!fs.existsSync(path.join(created.path, '.env')));
      assert.ok(!fs.existsSync(path.join(created.path, 'node_modules')));
      assert.ok(!fs.existsSync(path.join(created.path, 'setup.txt')));
      assert.deepEqual((await workspaces.removalBlockers(created.id)).files, []);

      // Several readonly workspaces of one project coexist because none owns a branch.
      const secondTask = tasks.createTask({ project_id: project.id, key: 'Readonly-' + n });
      const second = await workspaces.createReadonlyWorkspace(secondTask.id, { baseRef: base });
      assert.equal(second.mode, 'readonly');
      assert.equal(second.port_slot, 0);
      assert.equal(second.setup_done, 1);

      // Recreation keeps the detached readonly shape and the same base ref.
      const recreated = await workspaces.recreateWorkspace(created.id, { discard: true });
      assert.equal(recreated.mode, 'readonly');
      assert.equal(recreated.status, 'ready');
      assert.equal(recreated.setup_done, 1);
      assert.equal(recreated.port_slot, 0);
      assert.equal(git(recreated.path, 'rev-parse', 'HEAD'), base);
      assert.equal(git(repo, 'for-each-ref', '--format=%(refname)', 'refs/heads'), branchesBefore);

      // Uncommitted files in a readonly worktree go away with discard and leave no branch.
      fs.writeFileSync(path.join(recreated.path, 'left.txt'), 'discard me');
      await workspaces.removeWorkspace(recreated.id, { discard: true });
      assert.ok(!fs.existsSync(recreated.path));
      assert.equal(workspaces.activeWorkspace(task.id), null);
      assert.equal(git(repo, 'for-each-ref', '--format=%(refname)', 'refs/heads'), branchesBefore);
      await workspaces.removeWorkspace(second.id, { discard: true });
      assert.ok(!fs.existsSync(second.path));
      assert.equal(git(repo, 'for-each-ref', '--format=%(refname)', 'refs/heads'), branchesBefore);
    });
    await t.test('other Windows drives use the Plangent folder', { skip: process.platform !== 'win32' }, () => {
      const otherDrive = path.parse(temporary).root.toLowerCase() === 'z:\\' ? 'Y:\\' : 'Z:\\';
      const project = { id: 'project', repo_path: path.join(otherDrive, 'repos', 'project') };
      assert.equal(workspaces.workspaceFolder(project, 'T-1'), path.join(temporary, '.plangent-workspaces', project.id, 'T-1'));
    });
    await t.test('recreating a legacy workspace removes the old folder and keeps its branch', async () => {
      const { createWorktree } = await import('../../infrastructure/git/operations');
      const { task, project, repo } = fixture();
      const branch = 'feature/legacy';
      const destination = path.resolve(repo, '..', '.plangent-workspaces', project.id, task.key);
      await createWorktree(repo, { destination, source: { new: { branch, base: 'main' } } });
      const legacy = workspaces.insertWorkspace({ project_id: project.id, task_id: task.id, branch, base_branch: 'main', path: destination });
      workspaces.updateWorkspace(legacy.id, { status: 'ready' });
      const recreated = await workspaces.recreateWorkspace(legacy.id);
      assert.equal(recreated.path, path.join(temporary, 'data', 'workspaces', project.id, task.key));
      assert.equal(git(recreated.path, 'branch', '--show-current'), branch);
      assert.ok(!fs.existsSync(destination));
    });
    await t.test('only uncommitted files require discard; recreation and removal preserve unpushed commits', async () => {
      const { task, repo } = fixture();
      const created = await workspaces.createWorkspace(task.id, { branch: 'feature/dirty', base: 'main' });
      fs.writeFileSync(path.join(created.path, 'tracked.txt'), 'change');
      fs.writeFileSync(path.join(created.path, 'new.txt'), 'new');
      // Git-ignored files (a copied .env, dependencies) go with the folder and are not reported.
      fs.appendFileSync(path.join(repo, '.git', 'info', 'exclude'), '\n*.log\n');
      fs.writeFileSync(path.join(created.path, 'local.log'), 'ignored');
      await assert.rejects(workspaces.removeWorkspace(created.id), (error: unknown) => error instanceof workspaces.WorkspaceRemovalError && error.blockers.files.length === 2);
      git(created.path, 'add', '.');
      git(created.path, 'commit', '-m', 'Unpushed fixture');
      const head = git(created.path, 'rev-parse', 'HEAD');
      assert.deepEqual((await workspaces.removalBlockers(created.id)).commits, [head]);
      const recreated = await workspaces.recreateWorkspace(created.id);
      assert.equal(git(recreated.path, 'rev-parse', 'HEAD'), head);
      await workspaces.removeWorkspace(recreated.id, { discard: true });
      assert.equal(workspaces.activeWorkspace(task.id), null);
      assert.equal(git(repo, 'rev-parse', 'refs/heads/feature/dirty'), head);
      assert.ok(!fs.existsSync(recreated.path));
    });
    await t.test('a half-removed folder no longer blocks removal and recreation', async () => {
      const { task, repo } = fixture();
      const created = await workspaces.createWorkspace(task.id, { branch: 'feature/half', base: 'main' });
      // What a removal interrupted by a locked file leaves: git dropped the worktree, some files stayed.
      fs.rmSync(path.join(repo, '.git', 'worktrees', path.basename(created.path)), { recursive: true, force: true });
      fs.rmSync(path.join(created.path, '.git'));
      fs.writeFileSync(path.join(created.path, 'left.txt'), 'leftover');
      fs.writeFileSync(path.join(repo, 'main-change.txt'), 'not the workspace');
      assert.deepEqual((await workspaces.removalBlockers(created.id)).files, []);
      const recreated = await workspaces.recreateWorkspace(created.id);
      assert.ok(!fs.existsSync(path.join(recreated.path, 'left.txt')));
      assert.equal(git(recreated.path, 'branch', '--show-current'), 'feature/half');
      assert.equal(workspaces.activeWorkspace(task.id)?.id, recreated.id);
      assert.equal(fs.readFileSync(path.join(recreated.path, 'tracked.txt'), 'utf8'), 'base');
      assert.equal(fs.readFileSync(path.join(repo, 'main-change.txt'), 'utf8'), 'not the workspace');
      fs.rmSync(path.join(recreated.path, '.git'));
      await workspaces.removeWorkspace(recreated.id);
      assert.ok(!fs.existsSync(recreated.path));
      assert.equal(workspaces.activeWorkspace(task.id), null);
    });
    await t.test('fetch failures remain visible before a folder exists and can be retried', async () => {
      for (const existing of [false, true]) {
        const { repo, task } = fixture();
        const branch = existing ? 'feature/existing' : 'feature/new';
        if (existing) git(repo, 'branch', branch);
        const remote = git(repo, 'remote', 'get-url', 'origin');
        git(repo, 'remote', 'set-url', 'origin', path.join(path.dirname(repo), 'missing-origin.git'));
        await assert.rejects(workspaces.createWorkspace(task.id, { branch, base: 'main' }), /Git operation failed/);
        const failed = workspaces.activeWorkspace(task.id)!;
        assert.equal(failed.status, 'failed');
        assert.match(failed.error, /missing-origin\.git/);
        assert.equal(fs.existsSync(failed.path), false);
        assert.throws(() => workspaces.assertTaskWorkspaceReady(task.id), /missing-origin\.git/);
        git(repo, 'remote', 'set-url', 'origin', remote);
        const retried = await workspaces.recreateWorkspace(failed.id);
        assert.equal(retried.status, 'ready');
        assert.equal(retried.branch, branch);
      }
    });
    await t.test('new work starts from fetched origin base and preserves main-folder edits', async () => {
      const { repo, task } = fixture();
      const writer = path.join(path.dirname(repo), 'writer');
      git(path.dirname(repo), 'clone', '--branch', 'main', git(repo, 'remote', 'get-url', 'origin'), writer);
      fs.writeFileSync(path.join(writer, 'tracked.txt'), 'remote update');
      git(writer, 'add', '.');
      git(writer, '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-m', 'Remote update');
      git(writer, 'push', 'origin', 'main');
      fs.writeFileSync(path.join(repo, 'tracked.txt'), 'main folder edit');
      const created = await workspaces.createWorkspace(task.id, { branch: 'feature/fresh', base: 'main' });
      assert.equal(git(created.path, 'rev-parse', 'HEAD'), git(writer, 'rev-parse', 'HEAD'));
      assert.equal(fs.readFileSync(path.join(repo, 'tracked.txt'), 'utf8'), 'main folder edit');
    });
    await t.test('library instructions are prepared and updated in active worktrees', async () => {
      const { project, task, repo } = fixture();
      const library = await import('../../core-services').then(() => import('../../core/settings'));
      const item = await library.saveLibraryItem({ type: 'main', slug: 'workspace-test', title: 'Workspace instructions', scope: 'project', targets: [project.id], content: 'Initial instructions' });
      const created = await workspaces.createWorkspace(task.id, { branch: 'feature/library', base: 'main' });
      assert.match(fs.readFileSync(path.join(created.path, 'AGENTS.md'), 'utf8'), /Initial instructions/);
      await library.saveLibraryItem({ content: 'Updated instructions' }, { id: item.id });
      await library.syncAllInstructions();
      for (const root of [repo, created.path]) assert.match(fs.readFileSync(path.join(root, 'AGENTS.md'), 'utf8'), /Updated instructions/);
      await library.removeLibraryItem(item.id);
      for (const root of [repo, created.path]) assert.ok(!fs.existsSync(path.join(root, 'AGENTS.md')));
    });
    await t.test('tracked CRLF CLAUDE.md and AGENTS.md stay clean after sync and watched workspaces remove cleanly', async () => {
      const { project, task, repo } = fixture();
      const library = await import('../../core-services').then(() => import('../../core/settings'));
      const { subscribeCode } = await import('../../core/files');
      git(repo, 'config', 'core.autocrlf', 'false');
      const body = 'Line one\nLine two';
      const tracked = '<!-- plangent:main:start -->\r\nLine one\r\nLine two\r\n<!-- plangent:main:end -->\r\n';
      fs.writeFileSync(path.join(repo, 'AGENTS.md'), tracked);
      fs.writeFileSync(path.join(repo, 'CLAUDE.md'), tracked);
      git(repo, 'add', 'AGENTS.md', 'CLAUDE.md');
      git(repo, 'commit', '-m', 'Track main instructions with CRLF');
      git(repo, 'push', 'origin', 'main');
      await library.saveLibraryItem({ type: 'main', slug: 'main', title: 'Main', scope: 'project', targets: [project.id], content: body });
      const created = await workspaces.createWorkspace(task.id, { branch: 'feature/crlf-watch', base: 'main' });
      await library.syncAllInstructions();
      assert.equal(fs.readFileSync(path.join(created.path, 'AGENTS.md'), 'utf8'), tracked);
      assert.equal(fs.readFileSync(path.join(created.path, 'CLAUDE.md'), 'utf8'), tracked);
      assert.equal(git(created.path, 'status', '--porcelain'), '');
      assert.deepEqual((await workspaces.removalBlockers(created.id)).files, []);
      // Active watcher on the workspace folder (e.g. open Проверка tab) must not block removal with EBUSY.
      const stop = subscribeCode(created.path, project.id, () => {}, created.id);
      try {
        await workspaces.removeWorkspace(created.id);
        assert.ok(!fs.existsSync(created.path));
        assert.equal(workspaces.activeWorkspace(task.id), null);
      } finally {
        stop();
      }
    });
    await t.test('copy globs, command, failure, readiness gate and session permissions', async () => {
      const { repo, project, task } = fixture();
      fs.writeFileSync(path.join(repo, '.env'), 'TOKEN=fixture');
      await projects.updateProject(project.id, { git_settings: { workspace_copy_files: ['.env'],
        workspace_setup_command: 'node -e "require(\'fs\').writeFileSync(\'setup.txt\',process.env.SETUP_VALUE);console.log(\'setup complete\')"' }, config: { extra_env: { SETUP_VALUE: 'configured' } } });
      const pending = await workspaces.createWorkspace(task.id, { branch: 'feature/setup', base: 'main' });
      // Creating the workspace is quick; files and the setup command wait until the work starts.
      assert.equal(pending.status, 'ready'); assert.equal(pending.setup_done, 0);
      assert.ok(!fs.existsSync(path.join(pending.path, '.env')) && !fs.existsSync(path.join(pending.path, 'setup.txt')));
      await Promise.all([workspaces.ensureWorkspaceSetup(task.id), workspaces.ensureWorkspaceSetup(task.id)]);
      const created = workspaces.getWorkspace(pending.id);
      assert.equal(created.status, 'ready'); assert.equal(created.setup_done, 1);
      assert.equal(fs.readFileSync(path.join(created.path, '.env'), 'utf8'), 'TOKEN=fixture');
      assert.equal(fs.readFileSync(path.join(created.path, 'setup.txt'), 'utf8'), 'configured');
      assert.match(created.setup_log, /setup complete/);
      assert.match(created.setup_log, /Copied/);
      const { listAgents } = await import('../../core-services').then(() => import('../../core/agents'));
      const session = createSession({ project_id: project.id, task_id: task.id, agent_id: listAgents()[0].id, role: 'executor', policy: 'allow-edits' });
      assert.equal(await workspaces.rootForSession(session), created.path);
      // An errand has no task files: a missing folder is not offered to the agent (it would refuse to start).
      assert.deepEqual(await workspaces.writableRootsForSession(session), [created.path]);
      fs.mkdirSync(path.join(repo, '.plangent', task.key), { recursive: true });
      const roots = await workspaces.writableRootsForSession(session);
      assert.deepEqual(roots, [created.path, path.join(repo, '.plangent', task.key)]);
      const decision = (file: string) => permissionDecision('allow-edits', { sessionId: session.id, options: [], toolCall: { toolCallId: 'test', title: 'edit', kind: 'edit', locations: [{ path: file }] } }, [], { writable: roots, restrictWrites: true });
      assert.equal(decision(path.join(created.path, 'tracked.txt')), 'allow');
      assert.equal(decision(path.join(repo, 'tracked.txt')), 'deny');
      assert.equal(decision(path.join(repo, '.plangent', task.key, 'plan.md')), 'allow');
      assert.equal(decision(path.join(repo, '.plangent', 'Other', 'plan.md')), 'deny');
      await projects.updateProject(project.id, { git_settings: { workspace_setup_command: 'node -e "process.exit(7)"' } });
      assert.equal((await prepareWorkspace(created.id)).status, 'failed');
      assert.throws(() => workspaces.assertTaskWorkspaceReady(task.id), /code 7/);
      await assert.rejects(runSetupCommand('node -e "setInterval(()=>{},1000)"', created.path, process.env, () => {}, 100), /timed out/);
      const abort = new AbortController();
      abort.abort();
      await assert.rejects(async () => runSetupCommand('node -e ""', created.path, process.env, () => {}, 1000, abort.signal));
      assert.throws(() => validateGitSettings({ workspace_copy_files: ['../outside'] }));
      const outside = path.join(temporary, 'outside');
      fs.mkdirSync(outside);
      fs.writeFileSync(path.join(outside, 'secret'), 'outside');
      fs.symlinkSync(outside, path.join(repo, 'linked'), 'junction');
      await assert.rejects(copyWorkspaceFiles(repo, created.path, ['linked/**'], () => {}), /links/);
      await copyWorkspaceFiles(repo, created.path, ['.env*'], () => {});
      fs.mkdirSync(path.join(repo, 'configs', 'nested'), { recursive: true });
      fs.writeFileSync(path.join(repo, 'configs', 'a.json'), '{}');
      fs.writeFileSync(path.join(repo, 'configs', 'nested', 'b.json'), '{}');
      fs.writeFileSync(path.join(repo, 'configs', 'nested', 'skip.txt'), 'skip');
      await copyWorkspaceFiles(repo, created.path, ['configs/**/*.json'], () => {});
      assert.ok(fs.existsSync(path.join(created.path, 'configs', 'a.json')));
      assert.ok(fs.existsSync(path.join(created.path, 'configs', 'nested', 'b.json')));
      assert.ok(!fs.existsSync(path.join(created.path, 'configs', 'nested', 'skip.txt')));
    });
    await t.test('dependency folders are hard-linked; each workspace gets its own ports', async () => {
      const { repo, project, task } = fixture();
      const modules = path.join(repo, 'node_modules');
      fs.mkdirSync(path.join(modules, 'pkg', 'build', 'Release'), { recursive: true });
      fs.mkdirSync(path.join(modules, '.cache'));
      fs.mkdirSync(path.join(repo, 'packages', 'local'), { recursive: true });
      fs.writeFileSync(path.join(modules, 'pkg', 'index.js'), 'module.exports = 1');
      fs.writeFileSync(path.join(modules, 'pkg', 'addon.node'), 'binary');
      fs.writeFileSync(path.join(modules, 'pkg', 'build', 'Release', 'obj.o'), 'object');
      fs.writeFileSync(path.join(modules, '.package-lock.json'), '{}');
      fs.writeFileSync(path.join(modules, '.cache', 'entry'), 'cache');
      fs.symlinkSync(path.join(repo, 'packages', 'local'), path.join(modules, 'local'), 'junction');
      await projects.updateProject(project.id, { git_settings: { workspace_link_dirs: ['node_modules'], workspace_ports: ['PORT=3001', 'VITE_PORT=5173'],
        workspace_setup_command: 'node -e "require(\'fs\').writeFileSync(\'ports.txt\',process.env.PORT+\' \'+process.env.VITE_PORT+\' \'+process.env.PLANGENT_PORT_SLOT)"' } });
      await workspaces.createWorkspace(task.id, { branch: 'feature/linked', base: 'main' });
      await workspaces.ensureWorkspaceSetup(task.id);
      const created = workspaces.activeWorkspace(task.id)!;
      assert.equal(created.status, 'ready', created.error);
      const linked = path.join(created.path, 'node_modules');
      assert.equal(fs.statSync(path.join(linked, 'pkg', 'index.js')).nlink, 2);
      for (const own of ['pkg/addon.node', 'pkg/build/Release/obj.o', '.package-lock.json']) assert.equal(fs.statSync(path.join(linked, own)).nlink, 1, own);
      assert.ok(!fs.existsSync(path.join(linked, '.cache')));
      assert.equal(path.resolve(path.dirname(path.join(linked, 'local')), fs.readlinkSync(path.join(linked, 'local'))).replace(/[\\/]+$/, ''), path.join(created.path, 'packages', 'local'));
      fs.unlinkSync(path.join(linked, 'pkg', 'index.js'));
      assert.equal(fs.readFileSync(path.join(modules, 'pkg', 'index.js'), 'utf8'), 'module.exports = 1');
      assert.throws(() => validateGitSettings({ workspace_link_dirs: ['node_*'] }));
      assert.throws(() => validateGitSettings({ workspace_ports: ['PORT=abc'] }));

      const slot = created.port_slot;
      assert.ok(slot >= 1);
      assert.equal(fs.readFileSync(path.join(created.path, 'ports.txt'), 'utf8'), `${3001 + slot * 10} ${5173 + slot * 10} ${slot}`);
      assert.deepEqual(workspaces.workspaceEnv(created), { PLANGENT_PORT_SLOT: String(slot), PORT: String(3001 + slot * 10), VITE_PORT: String(5173 + slot * 10) });
      const other = tasks.createTask({ project_id: project.id, key: 'Ports' });
      const second = await workspaces.createWorkspace(other.id, { branch: 'feature/ports', base: 'main' });
      assert.notEqual(second.port_slot, slot);
      assert.equal((await workspaces.recreateWorkspace(created.id, { discard: true })).port_slot, slot);
    });
    await t.test('group tasks keep their existing roots and cannot get worktrees', async () => {
      const group = projects.createProject({ kind: 'group', name: 'Group' });
      const task = tasks.createTask({ project_id: group.id, key: 'GROUP-1' });
      assert.equal(workspaces.rootForTask(task.id), group.repo_path);
      await assert.rejects(workspaces.createWorkspace(task.id, { branch: 'feature/group', base: 'main' }), /ordinary project/);
    });
  } finally {
    getDb().close();
    // The test owns this exact temporary folder, never the active repository.
    assert.ok(temporary.startsWith(path.join(os.tmpdir(), 'plangent-task-workspaces-')));
    fs.rmSync(temporary, { recursive: true, force: true });
  }
});
