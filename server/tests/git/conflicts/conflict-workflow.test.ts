import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';

test('conflict cards: threads, failed outcome, sides, auto apply, error retry, result and abort', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-conflict-cards-'));
  const cwd = process.cwd(), mock = path.resolve('server/tests/support/mock-acp-agent.mjs');
  process.chdir(root);
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const { getDb } = await import('../../../infrastructure/db/schema');
  const sessions = await import('../../../core-services').then(() => import('../../../core/agents/sessions/sessions'));
  const host = await import('../../../core-services').then(() => import('../../../core/agents/sessions/host'));
  const { createAgent } = await import('../../../core-services').then(() => import('../../../core/agents'));
  const { createProject, updateProject } = await import('../../../core-services').then(() => import('../../../core/projects'));
  const { gitOperation } = await import('../../../infrastructure/git/operations');
  const conflicts = await import('../../../core-services').then(() => import('../../../core/git/conflicts/index'));
  sessions.initSessions();
  host.configureSessionHost({ mcp: () => [] });
  const agent = await createAgent({ name: 'Mock', command: process.execPath, acp_command: process.execPath, acp_args: [mock] });
  const project = createProject({ name: 'Project', repo_path: path.join(root, 'project') });
  await updateProject(project.id, { git_settings: { conflict_agent_id: agent.id, conflict_mode: 'check', conflict_auto_start: false } });
  const repo = project.repo_path;
  fs.mkdirSync(repo, { recursive: true });
  const git = (...args: string[]) => execFileSync('git', ['-c', 'core.autocrlf=false', ...args], { cwd: repo, encoding: 'utf8', windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] }).trim();
  const write = (file: string, text: string) => fs.writeFileSync(path.join(repo, file), text);
  const waitIdle = async (id: string) => {
    for (let i = 0; i < 200 && ['starting', 'thinking', 'waiting'].includes(sessions.getSession(id).status); i++) await new Promise(resolve => setTimeout(resolve, 50));
  };
  try {
    git('init', '-b', 'main'); git('config', 'user.name', 'Test'); git('config', 'user.email', 'test@example.invalid');
    write('a.txt', 'base\n'); write('b.txt', 'base\n'); git('add', '.'); git('commit', '-m', 'base');
    git('switch', '-c', 'feature'); write('a.txt', 'feature\n'); write('b.txt', 'feature\n'); git('commit', '-am', 'feature work');
    git('switch', 'main'); write('a.txt', 'main\n'); write('b.txt', 'main\n'); git('commit', '-am', 'main work');
    const mainCommit = git('rev-parse', 'HEAD');
    assert.throws(() => git('merge', 'feature'));
    assert.equal((await conflicts.conflictState(project.id)).mode, 'check');

    // Start in check mode: conflicts stay infected until the developer accepts.
    let state = await conflicts.resolveConflicts(project.id, { resolution_mode: 'check' });
    const sessionId = state.session!.id;
    await waitIdle(sessionId);
    assert.equal(state.mode, 'check');
    assert.deepEqual(state.files.map(f => f.note), [null, null]);
    write('a.txt', 'main\nfeature\n');
    await conflicts.reportConflictFile(sessions.getSession(sessionId), { path: 'a.txt', outcome: 'resolved', text: 'Объединил a' });
    await conflicts.reportConflictFile(sessions.getSession(sessionId), { path: 'b.txt', outcome: 'failed', text: 'Не смог безопасно объединить b' });
    state = await conflicts.conflictState(project.id);
    assert.deepEqual(state.files.map(f => f.note?.outcome), ['resolved', 'failed']);
    assert.equal(state.files[0].messages.length, 1);
    assert.equal(state.files[0].messages[0].text, 'Объединил a');
    assert.equal(state.files[1].messages[0].kind, 'failed');
    // Messages survive the next report on the same file instead of being overwritten.
    await conflicts.reportConflictFile(sessions.getSession(sessionId), { path: 'a.txt', outcome: 'resolved', text: 'Уточнил a' });
    state = await conflicts.conflictState(project.id);
    assert.equal(state.files[0].messages.length, 2);
    await assert.rejects(conflicts.continueConflicts(project.id), /Сначала примите все конфликты/);

    // Auto mode applies resolved files, stops on failed ones.
    state = await conflicts.setConflictMode(project.id, 'auto');
    assert.equal(state.mode, 'auto');
    assert.equal(state.files.find(f => f.path === 'a.txt')?.conflicted, false);
    assert.equal(state.files.find(f => f.path === 'b.txt')?.conflicted, true);
    assert.equal(state.operation?.kind, 'merge');
    // Fixing and accepting the failed file lets the automatic pass continue the merge.
    write('b.txt', 'main\nfeature\n');
    state = await conflicts.resolveConflictAction(project.id, { path: 'b.txt', action: 'manual' });
    assert.equal(state.operation, null);
    assert.equal(state.result?.type, 'success');
    assert.match(state.result?.title ?? '', /Merge завершён/);
    assert.deepEqual(state.result?.report.map(r => r.path).sort(), ['a.txt', 'b.txt']);
    assert.equal(state.result?.report.find(r => r.path === 'b.txt')?.note, 'Исправлено вручную — принято в индекс');
    await conflicts.dismissConflictResult(project.id);
    assert.equal((await conflicts.conflictState(project.id)).result, null);

    // Second conflict: error while applying a resolved file, then retry succeeds.
    git('reset', '--hard', mainCommit);
    git('switch', '-c', 'err-branch'); write('a.txt', 'err\n'); git('commit', '-am', 'err work');
    git('switch', 'main'); write('a.txt', 'main err\n'); git('commit', '-am', 'main err');
    assert.throws(() => git('merge', 'err-branch'));
    state = await conflicts.resolveConflicts(project.id, { resolution_mode: 'check' });
    await waitIdle(state.session!.id);
    write('a.txt', 'merged err\n');
    await conflicts.reportConflictFile(sessions.getSession(state.session!.id), { path: 'a.txt', outcome: 'resolved', text: 'Объединил err' });
    // A stale conflict marker after the report makes the automatic accept fail and is kept as an error.
    write('a.txt', '<<<<<<< HEAD\nmain err\n=======\nerr\n>>>>>>> err-branch\n');
    state = await conflicts.setConflictMode(project.id, 'auto');
    assert.match(state.error, /маркер/i);
    assert.equal(state.files.find(f => f.path === 'a.txt')?.conflicted, true);
    assert.ok(state.operation);
    write('a.txt', 'merged err\n');
    state = await conflicts.retryConflicts(project.id);
    assert.equal(state.error, '');
    assert.equal(state.operation, null);
    assert.equal(state.result?.type, 'success');
    await conflicts.dismissConflictResult(project.id);

    // Manual sides work without an agent, and continue records a result for the developer.
    git('reset', '--hard', mainCommit);
    git('switch', '-c', 'side-branch'); write('a.txt', 'theirs\n'); git('commit', '-am', 'theirs');
    git('switch', 'main'); write('a.txt', 'ours\n'); git('commit', '-am', 'ours');
    assert.throws(() => git('merge', 'side-branch'));
    state = await conflicts.resolveConflictAction(project.id, { path: 'a.txt', action: 'theirs' });
    assert.deepEqual(state.files, []);
    assert.equal(fs.readFileSync(path.join(repo, 'a.txt'), 'utf8').trim(), 'theirs');
    state = await conflicts.continueConflicts(project.id);
    assert.equal(state.operation, null);
    assert.equal(state.result?.type, 'success');
    assert.equal(state.result?.report[0].note, 'решено вручную');
    await conflicts.dismissConflictResult(project.id);

    // Abort restores the checkout and leaves a closable result card.
    git('reset', '--hard', mainCommit);
    git('switch', '-c', 'abort-branch'); write('a.txt', 'abort\n'); git('commit', '-am', 'abort');
    git('switch', 'main'); write('a.txt', 'main abort\n'); git('commit', '-am', 'main abort');
    assert.throws(() => git('merge', 'abort-branch'));
    state = await conflicts.conflictState(project.id);
    assert.ok(state.operation);
    state = await conflicts.abortConflicts(project.id);
    assert.equal(state.operation, null);
    assert.equal(state.result?.type, 'aborted');
    assert.match(state.result?.title ?? '', /отменён/);
    assert.deepEqual(state.result?.report, []);
    assert.equal(await gitOperation(repo), null);
    state = await conflicts.dismissConflictResult(project.id);
    assert.equal(state.result, null);
  } finally {
    await host.shutdownSessions();
    getDb().close(); process.chdir(cwd);
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
});
