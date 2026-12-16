import '../../../core-services';
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { getDb } from '../../../infrastructure/db/schema';
import { initializeAgentPresets } from '../../../core/agents/catalog/seed';
import { createProject } from '../../../core/projects';
import { initSessions, createSession } from '../../../core/agents/sessions/sessions';
import { prepareChatGitAction } from '../../../core/git/repo/chat-action';
import { tools } from '../../../api/mcp/tools/git';

function gitAt(cwd: string, ...args: string[]): string {
  return execFileSync('git', ['-c', 'core.autocrlf=false', ...args], {
    cwd, encoding: 'utf8', windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'],
  });
}

test('chat git_action executes the full Git workflow on a real repository', async t => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'plangent-chat-git-'));
  t.after(() => fs.rm(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 }));
  const repo = path.join(root, 'repo');
  await fs.mkdir(repo);
  const git = (...args: string[]) => gitAt(repo, ...args);
  const gitTrim = (...args: string[]) => git(...args).trim();
  const write = (file: string, text: string) => fs.writeFile(path.join(repo, file), text);
  const read = (file: string) => fs.readFile(path.join(repo, file), 'utf8');
  const exists = (file: string) => fs.stat(path.join(repo, file)).then(() => true, () => false);

  git('init', '-b', 'main');
  git('config', 'core.autocrlf', 'false');
  git('config', 'user.name', 'Chat Agent');
  git('config', 'user.email', 'agent@test.invalid');
  await write('file.txt', 'base\n');
  git('add', 'file.txt');
  git('commit', '-m', 'initial');

  initializeAgentPresets();
  const db = getDb();
  initSessions();
  const agent = db.prepare('SELECT id FROM agents LIMIT 1').get() as { id: string };
  const project = createProject({ name: 'Chat Git Actions', repo_path: repo });
  const session = createSession({ project_id: project.id, agent_id: agent.id, role: 'chat', policy: 'allow-edits' });
  const run = async (args: Record<string, unknown>) => {
    const prepared = await prepareChatGitAction(session, args);
    return prepared.execute(new AbortController().signal);
  };

  // The MCP schema advertises every supported action and field.
  const fields = tools.git_action.fields as Record<string, { enum?: string[]; minimum?: number }>;
  assert.deepEqual(fields.action.enum, [
    'commit', 'amend', 'squash', 'stage', 'unstage', 'branch', 'switch', 'fetch', 'pull', 'push',
    'stash', 'discard', 'merge', 'rebase', 'cherry-pick', 'revert', 'reset', 'conflict', 'tag',
  ]);
  assert.deepEqual(fields.branchAction.enum, ['create', 'delete', 'rename']);
  assert.deepEqual(fields.mode.enum, ['soft', 'mixed', 'hard']);
  assert.deepEqual(fields.pullMode.enum, ['fastForward', 'rebase']);
  assert.deepEqual(fields.pushMode.enum, ['normal', 'forceWithLease']);
  assert.deepEqual(fields.conflictAction.enum, ['continue', 'abort']);
  assert.equal(fields.count.minimum, 2);

  // Invalid arguments are rejected before the repository is touched.
  await assert.rejects(prepareChatGitAction(session, { action: 'push', force: true }), /Unexpected/);
  await assert.rejects(prepareChatGitAction(session, { action: 'reset' }), /Invalid mode/);
  await assert.rejects(prepareChatGitAction(session, { action: 'squash', count: 1, title: 'x' }), /Invalid count/);
  await assert.rejects(prepareChatGitAction(session, { action: 'squash', count: 2 }), /Invalid title/);
  await assert.rejects(prepareChatGitAction(session, { action: 'branch', branchAction: 'delete', name: 'x', base: 'main' }), /Unexpected/);
  await assert.rejects(prepareChatGitAction(session, { action: 'branch', branchAction: 'rename', name: 'new' }), /Invalid branch/);
  await assert.rejects(prepareChatGitAction(session, { action: 'branch', branchAction: 'move', name: 'x' }), /Invalid branch action/);
  await assert.rejects(prepareChatGitAction(session, { action: 'conflict', conflictAction: 'skip' }), /Invalid conflict action/);
  await assert.rejects(prepareChatGitAction(session, { action: 'pull', pullMode: 'merge' }), /Invalid pullMode/);
  await assert.rejects(prepareChatGitAction(session, { action: 'push', pushMode: 'force' }), /Invalid pushMode/);
  await assert.rejects(prepareChatGitAction(session, { action: 'cherry-pick' }), /Invalid ref/);
  await assert.rejects(prepareChatGitAction(session, { action: 'reset', ref: 'HEAD', mode: 'hard', unknown: true }), /Unexpected/);

  // Stage, unstage and amend the initial commit.
  await write('staged.txt', 'staged\n');
  await run({ action: 'stage', paths: ['staged.txt'] });
  assert.equal(gitTrim('diff', '--cached', '--name-only'), 'staged.txt');
  await run({ action: 'unstage', paths: ['staged.txt'] });
  assert.equal(gitTrim('diff', '--cached', '--name-only'), '');
  assert.match(gitTrim('status', '--porcelain'), /\?\? staged\.txt/);
  await run({ action: 'stage', paths: ['staged.txt'] });
  await run({ action: 'amend', title: 'Initial amended', body: 'Details' });
  assert.equal(gitTrim('rev-list', '--count', 'HEAD'), '1');
  assert.equal(gitTrim('log', '-1', '--format=%B'), 'Initial amended\n\nDetails');
  assert.deepEqual(gitTrim('show', '--name-only', '--format=', 'HEAD').split(/\r?\n/).sort(), ['file.txt', 'staged.txt']);

  // Several commits, then squash the last two while keeping dirty files.
  for (const [file, text] of [['a.txt', 'a'], ['b.txt', 'b'], ['c.txt', 'c']] as const) {
    await write(file, text + '\n');
    await run({ action: 'commit', paths: [file], title: `add ${file}` });
  }
  assert.equal(gitTrim('rev-list', '--count', 'HEAD'), '4');
  await write('file.txt', 'dirty\n');
  const treeBeforeSquash = gitTrim('rev-parse', 'HEAD^{tree}');
  const squashed = await run({ action: 'squash', count: 2, title: 'Combined work', body: 'Squash body' });
  assert.equal(gitTrim('rev-list', '--count', 'HEAD'), '3');
  assert.equal(gitTrim('log', '-1', '--format=%B'), 'Combined work\n\nSquash body');
  assert.equal(gitTrim('rev-parse', 'HEAD^{tree}'), treeBeforeSquash);
  assert.equal(await read('file.txt'), 'dirty\n');
  assert.equal(gitTrim('diff', '--name-only'), 'file.txt');
  assert.deepEqual(gitTrim('show', '--name-only', '--format=', 'HEAD').split(/\r?\n/).sort(), ['b.txt', 'c.txt']);
  assert.ok(squashed.output);
  await assert.rejects(run({ action: 'squash', count: 99, title: 'too many' }), /Not enough commits/);
  await run({ action: 'discard', paths: ['file.txt'] });
  assert.equal(await read('file.txt'), 'base\n');
  assert.equal(gitTrim('status', '--porcelain'), '');

  // Branch create, rename, delete and forced delete.
  await run({ action: 'branch', name: 'feature/x', base: 'main' });
  assert.equal(gitTrim('branch', '--show-current'), 'feature/x');
  await run({ action: 'branch', branchAction: 'rename', branch: 'feature/x', name: 'feature/y' });
  assert.equal(gitTrim('branch', '--show-current'), 'feature/y');
  assert.throws(() => gitTrim('rev-parse', '--verify', 'refs/heads/feature/x'));
  await run({ action: 'branch', name: 'doomed', base: 'main' });
  await run({ action: 'switch', branch: 'main' });
  await run({ action: 'branch', branchAction: 'delete', name: 'doomed' });
  assert.throws(() => gitTrim('rev-parse', '--verify', 'refs/heads/doomed'));

  await run({ action: 'switch', branch: 'feature/y' });
  await write('unmerged.txt', 'keep\n');
  await run({ action: 'commit', paths: ['unmerged.txt'], title: 'unmerged branch work' });
  await run({ action: 'switch', branch: 'main' });
  await assert.rejects(run({ action: 'branch', branchAction: 'delete', name: 'feature/y' }));
  assert.ok(gitTrim('branch', '--list', 'feature/y'));
  await run({ action: 'branch', branchAction: 'delete', name: 'feature/y', force: true });
  assert.equal(gitTrim('branch', '--list', 'feature/y'), '');

  // Cherry-pick, revert and the three reset modes.
  await run({ action: 'branch', name: 'side', base: 'main' });
  await write('side.txt', 'side\n');
  await run({ action: 'commit', paths: ['side.txt'], title: 'side work' });
  const side = gitTrim('rev-parse', 'HEAD');
  await run({ action: 'switch', branch: 'main' });
  await run({ action: 'cherry-pick', ref: side });
  assert.equal(await read('side.txt'), 'side\n');
  assert.equal(gitTrim('log', '-1', '--format=%s'), 'side work');
  const picked = gitTrim('rev-parse', 'HEAD');
  await run({ action: 'revert', ref: picked });
  assert.equal(await exists('side.txt'), false);
  assert.match(gitTrim('log', '-1', '--format=%s'), /^Revert/);
  const reverted = gitTrim('rev-parse', 'HEAD');

  await write('extra.txt', 'extra\n');
  await run({ action: 'commit', paths: ['extra.txt'], title: 'extra work' });
  const extra = gitTrim('rev-parse', 'HEAD');
  await run({ action: 'reset', mode: 'soft', ref: 'HEAD~1' });
  assert.equal(gitTrim('rev-parse', 'HEAD'), reverted);
  assert.equal(gitTrim('diff', '--cached', '--name-only'), 'extra.txt');
  assert.equal(await read('extra.txt'), 'extra\n');
  await run({ action: 'reset', mode: 'hard', ref: extra });
  assert.equal(gitTrim('rev-parse', 'HEAD'), extra);
  assert.equal(gitTrim('status', '--porcelain'), '');
  assert.equal(await read('extra.txt'), 'extra\n');
  await run({ action: 'reset', mode: 'mixed', ref: 'HEAD~1' });
  assert.equal(gitTrim('rev-parse', 'HEAD'), reverted);
  assert.match(gitTrim('status', '--porcelain'), /\?\? extra\.txt/);
  await run({ action: 'discard', paths: ['extra.txt'] });
  assert.equal(gitTrim('status', '--porcelain'), '');

  // Conflicting merge: abort restores the checkout, continue commits after staging a resolution.
  await run({ action: 'branch', name: 'side2', base: 'main' });
  await write('file.txt', 'side2\n');
  await run({ action: 'commit', paths: ['file.txt'], title: 'side2 change' });
  await run({ action: 'switch', branch: 'main' });
  await write('file.txt', 'main\n');
  await run({ action: 'commit', paths: ['file.txt'], title: 'main change' });
  const conflict = await run({ action: 'merge', branch: 'side2' });
  assert.match(String(conflict.output), /CONFLICT/i);
  assert.equal(await exists('.git/MERGE_HEAD'), true);
  await run({ action: 'conflict', conflictAction: 'abort' });
  assert.equal(await exists('.git/MERGE_HEAD'), false);
  assert.equal(await read('file.txt'), 'main\n');

  const conflictAgain = await run({ action: 'merge', branch: 'side2' });
  assert.match(String(conflictAgain.output), /CONFLICT/i);
  assert.equal(await exists('.git/MERGE_HEAD'), true);
  await write('file.txt', 'resolved\n');
  await run({ action: 'stage', paths: ['file.txt'] });
  await run({ action: 'conflict', conflictAction: 'continue' });
  assert.equal(await exists('.git/MERGE_HEAD'), false);
  assert.equal(await read('file.txt'), 'resolved\n');
  assert.match(gitTrim('log', '-1', '--format=%s'), /Merge branch '.*side2'/);
  assert.equal(gitTrim('status', '--porcelain'), '');

  // Push, force-with-lease and pull --rebase against a real local remote.
  const remote = path.join(root, 'origin.git');
  gitAt(root, 'init', '--bare', remote);
  gitAt(remote, 'symbolic-ref', 'HEAD', 'refs/heads/main');
  git('remote', 'add', 'origin', remote);
  await run({ action: 'push' });
  const pushed = gitTrim('rev-parse', 'HEAD');
  assert.equal(gitAt(remote, 'rev-parse', 'refs/heads/main').trim(), pushed);

  await run({ action: 'reset', mode: 'hard', ref: 'HEAD~1' });
  await write('force.txt', 'force\n');
  await run({ action: 'commit', paths: ['force.txt'], title: 'rewritten history' });
  await assert.rejects(run({ action: 'push' }));
  await run({ action: 'push', pushMode: 'forceWithLease' });
  const forced = gitTrim('rev-parse', 'HEAD');
  assert.equal(gitAt(remote, 'rev-parse', 'refs/heads/main').trim(), forced);

  const other = path.join(root, 'other');
  gitAt(root, 'clone', remote, other);
  gitAt(other, 'config', 'user.name', 'Other');
  gitAt(other, 'config', 'user.email', 'other@test.invalid');
  await fs.writeFile(path.join(other, 'remote.txt'), 'remote\n');
  gitAt(other, 'add', 'remote.txt');
  gitAt(other, 'commit', '-m', 'remote work');
  gitAt(other, 'push', 'origin', 'main');
  const remoteHead = gitAt(other, 'rev-parse', 'HEAD').trim();

  await write('local.txt', 'local\n');
  await run({ action: 'commit', paths: ['local.txt'], title: 'local work' });
  await run({ action: 'pull', pullMode: 'rebase' });
  assert.equal(gitTrim('rev-list', '--count', `${remoteHead}..HEAD`), '1');
  assert.equal(gitTrim('rev-list', '--count', `HEAD..${remoteHead}`), '0');
  assert.equal(await read('remote.txt'), 'remote\n');
  assert.equal(await read('local.txt'), 'local\n');
});
