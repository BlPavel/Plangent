import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';

const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-multitask-links-'));
process.env.PLANGENT_DATA_DIR = path.join(temporary, 'data');

test('multitask upstream env, copy_files, hooks, cleanup and security', async () => {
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
    git(repo, 'config', 'user.name', 'Multitask Test');
    git(repo, 'config', 'user.email', 'multitask@example.invalid');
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
    const projects = await import('../../core/projects/index');
    const tasks = await import('../../core/tasks/index');
    const workspaces = await import('../../core/workspaces/index');

    const group = projects.createProject({ kind: 'group', name: 'Links Group' });
    const repoA = makeRepo('repo-a', {
      'contracts/api.d.ts': 'export interface Api { id: string }\n',
      'contracts/nested/types.d.ts': 'export type Id = string\n',
      'config/app.json': '{"upstream":true}\n',
      'generated/temp.txt': 'temporary\n',
      'generated/nested/other.txt': 'other\n',
      'templates/hello.txt': 'hello\n',
    });
    const repoB = makeRepo('repo-b', {
      'tracked-config.json': '{"base":true}\n',
      'readme.md': 'B\n',
    });
    const repoC = makeRepo('repo-c', { 'own.txt': 'C\n' });

    const projectA = projects.createProject({ name: 'Repo A', key: 'repo-a', repo_path: repoA, group_id: group.id });
    const projectB = projects.createProject({ name: 'Repo B', key: 'repo-b', repo_path: repoB, group_id: group.id });
    const projectC = projects.createProject({ name: 'Repo C', key: 'repo-c', repo_path: repoC, group_id: group.id });
    await projects.updateProject(projectA.id, { git_settings: { workspace_ports: ['PORT=3001', 'VITE_PORT=5173'] } });
    await projects.updateProject(projectB.id, { git_settings: { workspace_ports: ['PORT=4001'] } });

    const parent = tasks.createTask({ project_id: group.id, key: 'M-1', title: 'Multitask' });
    const childA = tasks.createTask({ project_id: projectA.id, key: 'A-1', parent_task_id: parent.id });
    const childB = tasks.createTask({ project_id: projectB.id, key: 'B-1', parent_task_id: parent.id });
    const childC = tasks.createTask({ project_id: projectC.id, key: 'C-1', parent_task_id: parent.id });

    const wsA = await workspaces.createWorkspace(childA.id, { branch: 'feature/a', base: 'main' });
    const wsB = await workspaces.createWorkspace(childB.id, { branch: 'feature/b', base: 'main' });
    const wsC = await workspaces.createWorkspace(childC.id, { branch: 'feature/c', base: 'main' });
    const recordA = tasks.createMultitaskRepo({ parent_task_id: parent.id, child_task_id: childA.id, project_id: projectA.id, stage_order: 0, position: 0 });
    const recordB = tasks.createMultitaskRepo({ parent_task_id: parent.id, child_task_id: childB.id, project_id: projectB.id, stage_order: 1, position: 0 });
    const recordC = tasks.createMultitaskRepo({ parent_task_id: parent.id, child_task_id: childC.id, project_id: projectC.id, stage_order: 1, position: 1 });

    assert.deepEqual(workspaces.resolveUpstreamRepos(parent.id, childB.id).map(record => record.child_task_id), [childA.id]);
    assert.deepEqual(workspaces.resolveUpstreamRepos(parent.id, childC.id).map(record => record.child_task_id), [childA.id]);
    assert.deepEqual(workspaces.resolveUpstreamRepos(parent.id, childA.id), []);

    const beforeStartCommand = 'node -e "const fs=require(\'fs\');'
      + 'const ok=fs.existsSync(\'src/contracts/api.d.ts\')&&fs.existsSync(\'src/contracts/nested/types.d.ts\')&&fs.existsSync(\'config/app.json\');'
      + 'if(!ok){process.exit(3);}'
      + 'const out=[process.env.PLANGENT_SHARED_DIR,process.env.PLANGENT_UPSTREAM_REPO_A_DIR,process.env.PLANGENT_UPSTREAM_REPO_A_BRANCH,'
      + 'process.env.PLANGENT_UPSTREAM_REPO_A_PORT_SLOT,process.env.PLANGENT_UPSTREAM_REPO_A_PORT_PORT,process.env.PLANGENT_UPSTREAM_REPO_A_PORT_VITE_PORT].join(\'|\');'
      + 'fs.writeFileSync(\'before-start.txt\',out);console.log(\'before-start-ran\')"';
    const afterCompleteCommand = 'node -e "const fs=require(\'fs\'),path=require(\'path\');'
      + 'fs.writeFileSync(path.join(process.env.PLANGENT_SHARED_DIR,\'handoff.txt\'),String(fs.existsSync(\'contracts/api.d.ts\')));'
      + 'console.log(\'after-complete-ran\')"';
    const beforeFinishCommand = 'node -e "const fs=require(\'fs\');'
      + 'fs.writeFileSync(\'before-finish.txt\',fs.readFileSync(\'tracked-config.json\',\'utf8\').trim()+\'|\'+fs.existsSync(\'generated/temp.txt\')+\'|\'+process.env.PLANGENT_SHARED_DIR);'
      + 'console.log(\'before-finish-ran\')"';
    const parallelHook = 'node -e "require(\'fs\').writeFileSync(\'parallel-hook.txt\',\'leaked\')"';

    const linkAB = projects.createGroupRepoLink(group.id, {
      upstream_project_id: projectA.id,
      target_project_id: projectB.id,
      copy_files: [
        { from: 'contracts/**/*.d.ts', to: 'src/contracts' },
        { from: 'config/app.json', to: 'config/app.json' },
        { from: 'templates', to: 'src/templates' },
        { from: 'config/app.json', to: 'tracked-config.json', cleanup: true },
        { from: 'generated/**', to: 'generated', cleanup: true },
      ],
      before_start: beforeStartCommand,
      after_complete: afterCompleteCommand,
      before_finish: beforeFinishCommand,
    });
    const linkBC = projects.createGroupRepoLink(group.id, {
      upstream_project_id: projectB.id,
      target_project_id: projectC.id,
      copy_files: [{ from: 'src/contracts/**', to: 'leaked-contracts' }],
      before_start: parallelHook,
      after_complete: parallelHook,
    });

    // Environment includes the shared dir and every upstream repo, but never the parallel one.
    const sharedDir = await workspaces.sharedDirForMultitask(parent.id);
    assert.equal(sharedDir, path.resolve(temporary, 'data', '_multitask', parent.id, 'shared'));
    assert.ok(fs.existsSync(sharedDir));
    const envB = workspaces.workspaceEnv(wsB);
    assert.equal(envB.PLANGENT_SHARED_DIR, sharedDir);
    assert.equal(envB.PLANGENT_PORT_SLOT, String(wsB.port_slot));
    assert.equal(envB.PORT, String(4001 + wsB.port_slot * 10));
    assert.equal(envB.PLANGENT_UPSTREAM_REPO_A_DIR, wsA.path);
    assert.equal(envB.PLANGENT_UPSTREAM_REPO_A_BRANCH, 'feature/a');
    assert.equal(envB.PLANGENT_UPSTREAM_REPO_A_PORT_SLOT, String(wsA.port_slot));
    assert.equal(envB.PLANGENT_UPSTREAM_REPO_A_PORT_PORT, String(3001 + wsA.port_slot * 10));
    assert.equal(envB.PLANGENT_UPSTREAM_REPO_A_PORT_VITE_PORT, String(5173 + wsA.port_slot * 10));
    assert.equal(envB.PLANGENT_UPSTREAM_REPO_B_DIR, undefined);
    assert.equal(envB.PLANGENT_UPSTREAM_REPO_C_DIR, undefined);
    const envC = workspaces.workspaceEnv(wsC);
    assert.equal(envC.PLANGENT_UPSTREAM_REPO_A_DIR, wsA.path);
    assert.equal(envC.PLANGENT_UPSTREAM_REPO_B_DIR, undefined);

    // Apply A -> B: copies by glob/path/directory, then runs before_start with the link environment.
    const applied = await workspaces.applyRepoLinksForTarget(childB.id);
    assert.equal(applied.error, '');
    assert.match(applied.log, /before-start-ran/);
    assert.equal(fs.readFileSync(path.join(wsB.path, 'src/contracts/api.d.ts'), 'utf8'), fs.readFileSync(path.join(wsA.path, 'contracts/api.d.ts'), 'utf8'));
    assert.equal(fs.readFileSync(path.join(wsB.path, 'src/contracts/nested/types.d.ts'), 'utf8'), 'export type Id = string\n');
    assert.equal(fs.readFileSync(path.join(wsB.path, 'config/app.json'), 'utf8'), '{"upstream":true}\n');
    assert.equal(fs.readFileSync(path.join(wsB.path, 'src/templates/hello.txt'), 'utf8'), 'hello\n');
    assert.equal(fs.readFileSync(path.join(wsB.path, 'generated/temp.txt'), 'utf8'), 'temporary\n');
    assert.equal(fs.readFileSync(path.join(wsB.path, 'generated/nested/other.txt'), 'utf8'), 'other\n');
    assert.equal(fs.readFileSync(path.join(wsB.path, 'tracked-config.json'), 'utf8'), '{"upstream":true}\n');
    assert.equal(
      fs.readFileSync(path.join(wsB.path, 'before-start.txt'), 'utf8'),
      [sharedDir, wsA.path, 'feature/a', String(wsA.port_slot),
        String(3001 + wsA.port_slot * 10), String(5173 + wsA.port_slot * 10)].join('|'),
    );
    const cleanupB = tasks.getMultitaskRepoByChildTask(childB.id)!.cleanup_files;
    assert.deepEqual(cleanupB.find(entry => entry.path === 'tracked-config.json'), { path: 'tracked-config.json', tracked: true });
    assert.deepEqual(cleanupB.find(entry => entry.path === 'generated/temp.txt'), { path: 'generated/temp.txt', tracked: false });
    assert.deepEqual(cleanupB.find(entry => entry.path === 'generated/nested/other.txt'), { path: 'generated/nested/other.txt', tracked: false });
    assert.equal(cleanupB.some(entry => !entry.path || /\.git/.test(entry.path)), false);

    // A parallel link B -> C is ignored for C: no copy_files, no before_start, no upstream env or after_complete.
    const appliedC = await workspaces.applyRepoLinksForTarget(childC.id);
    assert.equal(appliedC.error, '');
    assert.equal(fs.existsSync(path.join(wsC.path, 'leaked-contracts')), false);
    assert.equal(fs.existsSync(path.join(wsC.path, 'parallel-hook.txt')), false);
    const afterB = await workspaces.runAfterCompleteHooks(childB.id);
    assert.equal(afterB.error, '');
    assert.equal(fs.existsSync(path.join(wsB.path, 'parallel-hook.txt')), false);
    assert.equal(fs.existsSync(path.join(sharedDir, 'handoff.txt')), false);

    // after_complete runs in the completed upstream repo into PLANGENT_SHARED_DIR.
    const afterA = await workspaces.runAfterCompleteHooks(childA.id);
    assert.equal(afterA.error, '');
    assert.match(afterA.log, /after-complete-ran/);
    assert.equal(fs.readFileSync(path.join(sharedDir, 'handoff.txt'), 'utf8'), 'true');

    // Non-zero hook exits return the collected log and error without throwing.
    projects.updateGroupRepoLink(group.id, linkAB.id, { before_start: 'node -e "console.log(\'hook-fail-output\');process.exit(7)"' });
    const failed = await workspaces.applyRepoLinksForTarget(childB.id);
    assert.equal(failed.ok, false);
    assert.match(failed.error, /before_start/);
    assert.match(failed.error, /code 7/);
    assert.match(failed.log, /hook-fail-output/);
    projects.updateGroupRepoLink(group.id, linkAB.id, { before_start: beforeStartCommand });

    // Cleanup before Finish restores tracked files, removes untracked ones and clears the record before before_finish.
    const cleaned = await workspaces.cleanupLinkFilesAndRunBeforeFinish(childB.id);
    assert.equal(cleaned.error, '');
    assert.match(cleaned.log, /before-finish-ran/);
    assert.equal(fs.readFileSync(path.join(wsB.path, 'tracked-config.json'), 'utf8'), '{"base":true}\n');
    assert.equal(fs.existsSync(path.join(wsB.path, 'generated/temp.txt')), false);
    assert.equal(fs.existsSync(path.join(wsB.path, 'generated/nested/other.txt')), false);
    assert.deepEqual(tasks.getMultitaskRepoByChildTask(childB.id)!.cleanup_files, []);
    assert.equal(fs.readFileSync(path.join(wsB.path, 'before-finish.txt'), 'utf8'), `{"base":true}|false|${sharedDir}`);

    // Symlinks, .git and path traversal are refused even if a malicious link row bypasses project validation.
    const outside = path.join(temporary, 'outside');
    fs.mkdirSync(outside, { recursive: true });
    fs.writeFileSync(path.join(outside, 'secret.txt'), 'secret');
    fs.symlinkSync(outside, path.join(wsA.path, 'linked'), 'junction');
    projects.updateGroupRepoLink(group.id, linkAB.id, { copy_files: [{ from: 'linked/secret.txt', to: 'stolen.txt' }] });
    await assert.rejects(workspaces.applyRepoLinksForTarget(childB.id), /links/i);
    assert.equal(fs.existsSync(path.join(wsB.path, 'stolen.txt')), false);

    const db = schema.getDb();
    const setCopyFiles = (copyFiles: unknown) => db.prepare('UPDATE group_repo_links SET copy_files_json = ? WHERE id = ?')
      .run(JSON.stringify(copyFiles), linkAB.id);
    setCopyFiles([{ from: '.git/config', to: 'stolen.txt' }]);
    await assert.rejects(workspaces.applyRepoLinksForTarget(childB.id), /\.git/i);
    setCopyFiles([{ from: '../outside/secret.txt', to: 'stolen.txt' }]);
    await assert.rejects(workspaces.applyRepoLinksForTarget(childB.id), /escapes/i);
    setCopyFiles([{ from: 'config/app.json', to: '../outside/stolen.txt' }]);
    await assert.rejects(workspaces.applyRepoLinksForTarget(childB.id), /escapes/i);
    setCopyFiles([{ from: 'config/app.json', to: '.git/stolen.txt' }]);
    await assert.rejects(workspaces.applyRepoLinksForTarget(childB.id), /\.git/i);
    assert.equal(fs.existsSync(path.join(outside, 'stolen.txt')), false);
    assert.ok(recordA && recordB && recordC && linkBC);

    await workspaces.removeSharedDir(parent.id);
    assert.equal(fs.existsSync(sharedDir), false);
    assert.equal(fs.existsSync(path.join(temporary, 'data', '_multitask', parent.id)), false);
  } finally {
    closeDb?.();
    assert.ok(temporary.startsWith(path.join(os.tmpdir(), 'plangent-multitask-links-')));
    fs.rmSync(temporary, { recursive: true, force: true });
  }
});
