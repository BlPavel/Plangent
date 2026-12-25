import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import type { RequestPermissionRequest } from '../../../models/acp';

test('developer merge/rebase: detection, blocked writes, agent tools, edit scope and closing', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-conflicts-'));
  const cwd = process.cwd(), mock = path.resolve('server/tests/support/mock-acp-agent.mjs');
  process.chdir(root);
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const { getDb } = await import('../../../infrastructure/db/schema');
  const sessions = await import('../../../core-services').then(() => import('../../../core/agents/sessions/sessions'));
  const host = await import('../../../core-services').then(() => import('../../../core/agents/sessions/host'));
  const { createAgent } = await import('../../../core-services').then(() => import('../../../core/agents'));
  const { createProject, updateProject } = await import('../../../core-services').then(() => import('../../../core/projects'));
  const { permissionDecision } = await import('../../../core-services').then(() => import('../../../core/agents/sessions/permissions'));
  const { allowed } = await import('../../../core-services').then(() => import('../../../api/mcp/server'));
  const { gitOperation, conflictedFiles } = await import('../../../infrastructure/git/operations');
  const { commit, switchBranch, stage, assertNoGitOperation, GitOperationError } = await import('../../../core-services').then(() => import('../../../core/git/repo/git-write'));
  const { defaultGitSettings } = await import('../../../core-services').then(() => import('../../../core/settings/git-settings'));
  const conflicts = await import('../../../core-services').then(() => import('../../../core/git/conflicts/index'));
  sessions.initSessions();
  host.configureSessionHost({ mcp: () => [] });
  const agent = await createAgent({ name: 'Mock', command: process.execPath, acp_command: process.execPath, acp_args: [mock] });
  const project = createProject({ name: 'Project', repo_path: path.join(root, 'project') });
  const repo = project.repo_path;
  fs.mkdirSync(repo, { recursive: true });
  const git = (...args: string[]) => execFileSync('git', ['-c', 'core.autocrlf=false', ...args], { cwd: repo, encoding: 'utf8', windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] }).trim();
  const write = (file: string, text: string) => fs.writeFileSync(path.join(repo, file), text);
  const waitIdle = async (id: string) => {
    for (let i = 0; i < 200 && ['starting', 'thinking'].includes(sessions.getSession(id).status); i++) await new Promise(resolve => setTimeout(resolve, 50));
  };
  try {
    git('init', '-b', 'main'); git('config', 'user.name', 'Test'); git('config', 'user.email', 'test@example.invalid');
    write('a.txt', 'base\n'); write('b.txt', 'base\n'); git('add', '.'); git('commit', '-m', 'base');
    git('switch', '-c', 'feature'); write('a.txt', 'feature\n'); write('b.txt', 'feature\n'); git('commit', '-am', 'feature work');
    git('switch', 'main'); write('a.txt', 'main\n'); write('b.txt', 'main\n'); git('commit', '-am', 'main work');
    assert.equal(await gitOperation(repo), null);

    // A rebase stops on its commit: the developer's commit is "theirs", the base is "ours".
    git('switch', 'feature');
    assert.throws(() => git('rebase', 'main'));
    const rebase = await gitOperation(repo);
    assert.equal(rebase?.kind, 'rebase'); assert.equal(rebase?.branch, 'feature'); assert.equal(rebase?.onto?.name, 'main');
    assert.deepEqual(rebase?.step, { done: 1, total: 1 }); assert.equal(rebase?.commit?.subject, 'feature work');
    git('rebase', '--abort');

    git('switch', 'main');
    assert.throws(() => git('merge', 'feature'));
    const merge = await gitOperation(repo);
    assert.equal(merge?.kind, 'merge'); assert.equal(merge?.branch, 'main'); assert.equal(merge?.commit?.name, 'feature');
    assert.deepEqual((await conflictedFiles(repo)).map(f => f.path + ':' + f.code), ['a.txt:UU', 'b.txt:UU']);

    // Plangent waits for the developer: no commit, switch or finish meanwhile; staging still marks a file resolved.
    const inProgress = (e: unknown) => e instanceof GitOperationError && e.code === 'operation_in_progress';
    await assert.rejects(assertNoGitOperation(repo), inProgress);
    await assert.rejects(commit(repo, { title: 'x' }, () => defaultGitSettings), inProgress);
    await assert.rejects(switchBranch(repo, 'feature'), inProgress);

    let state = await conflicts.conflictState(project.id);
    assert.equal(state.session, null); assert.deepEqual(state.files.map(f => f.conflicted), [true, true]);
    await assert.rejects(conflicts.resolveConflicts(project.id), /агента для конфликтов/);
    await assert.rejects(conflicts.resolveConflicts(project.id, { agent_id: 'missing-agent' }), /не найден/);
    const explicit = await createAgent({ name: 'Explicit', command: process.execPath, acp_command: process.execPath, acp_args: [mock] });
    await updateProject(project.id, { git_settings: { conflict_agent_id: agent.id } });
    state = await conflicts.resolveConflicts(project.id, { agent_id: explicit.id, effort: 'high', config: { effort: 'low' } });
    const id = state.session!.id;
    await waitIdle(id);
    let session = sessions.getSession(id);
    assert.equal(session.role, 'conflict-resolver'); assert.equal(session.policy, 'allow-edits');
    assert.equal(session.agent_id, explicit.id);
    assert.equal(session.metadata.reasoningEffort, 'high');
    assert.deepEqual(session.metadata.preferredConfig, { effort: 'low' });
    assert.deepEqual(session.metadata.conflict_paths, ['a.txt', 'b.txt']);
    assert.deepEqual(allowed(session), ['get_conflicts', 'report_conflict_file']);

    const brief = await conflicts.conflictBrief(session);
    assert.match(brief.sides.ours, /main/); assert.match(brief.sides.theirs, /feature/);
    assert.deepEqual(brief.files.map(f => f.meaning), ['изменён с обеих сторон', 'изменён с обеих сторон']);

    // Only conflicted files, and "resolved" only without markers.
    await assert.rejects(conflicts.reportConflictFile(session, { path: 'a.txt', outcome: 'resolved', text: 'merged' }), /маркеры/);
    await assert.rejects(conflicts.reportConflictFile(session, { path: 'c.txt', outcome: 'question', text: '?' }), /не конфликтный/);
    write('a.txt', 'main\nfeature\n');
    await conflicts.reportConflictFile(session, { path: path.join(repo, 'a.txt'), outcome: 'resolved', text: 'Обе строки' });
    await conflicts.reportConflictFile(session, { path: 'b.txt', outcome: 'question', text: 'Чью версию оставить?' });
    state = await conflicts.conflictState(project.id);
    assert.deepEqual(state.files.map(f => [f.path, f.note?.outcome, f.note?.answer_sent]), [['a.txt', 'resolved', false], ['b.txt', 'question', false]]);

    // Answers go with the next turn of the same session; only questions can be answered.
    await assert.rejects(conflicts.resolveConflicts(project.id, { answers: { 'a.txt': 'x' } }), /не спрашивал/);
    state = await conflicts.resolveConflicts(project.id, { answers: { 'b.txt': 'main' } });
    assert.equal(state.session!.id, id);
    await waitIdle(id);
    assert.deepEqual([state.files[1].note?.answer, (await conflicts.conflictState(project.id)).files[1].note?.answer_sent], ['main', true]);
    assert.deepEqual((await conflicts.conflictBrief(sessions.getSession(id))).answers, [{ path: 'b.txt', question: 'Чью версию оставить?', answer: 'main' }]);
    // A new report about the file replaces the question together with the answer.
    write('b.txt', 'main\n');
    await conflicts.reportConflictFile(sessions.getSession(id), { path: 'b.txt', outcome: 'resolved', text: 'Оставил main' });
    assert.equal((await conflicts.conflictState(project.id)).files[1].note?.answer, '');

    // The agent may edit any file in the worktree, including non-conflicted files affected by the resolution.
    session = sessions.getSession(id);
    const scope = { writable: [repo] };
    const call = (kind: string, title: string, file?: string): RequestPermissionRequest => ({ sessionId: 's', options: [], toolCall: { toolCallId: 't', kind: kind as 'edit', title,
      ...(file ? { locations: [{ path: file }], content: [{ type: 'diff' as const, path: file, oldText: '', newText: 'x' }] } : {}) } });
    assert.equal(permissionDecision('allow-edits', call('edit', 'Write', path.join(repo, 'a.txt')), undefined, scope, 'conflict-resolver'), 'allow');
    assert.equal(permissionDecision('allow-edits', call('edit', 'Write', 'b.txt'), undefined, scope, 'conflict-resolver'), 'allow');
    assert.equal(permissionDecision('allow-edits', call('edit', 'Write', path.join(repo, 'c.txt')), undefined, scope, 'conflict-resolver'), 'allow');
    assert.equal(permissionDecision('allow-edits', call('edit', 'Write', path.join(repo, '..', 'outside.txt')), undefined, scope, 'conflict-resolver'), 'deny');
    assert.equal(permissionDecision('allow-edits', call('delete', 'Delete', path.join(repo, 'a.txt')), undefined, scope, 'conflict-resolver'), 'deny');
    assert.equal(permissionDecision('allow-edits', call('execute', 'git show :2:a.txt'), undefined, scope, 'conflict-resolver'), 'allow');
    assert.equal(permissionDecision('allow-edits', call('execute', 'git add a.txt'), undefined, scope, 'conflict-resolver'), 'deny');
    assert.equal(permissionDecision('allow-edits', call('execute', 'npm install'), undefined, scope, 'conflict-resolver'), 'deny');
    assert.equal(permissionDecision('allow-edits', call('read', 'Read a.txt'), undefined, scope, 'conflict-resolver'), 'allow');
    assert.equal(permissionDecision('allow-edits', call('edit', 'Write', path.join(repo, 'c.txt')), [{ id: 'r', kind: 'write_file', pattern: 'c.txt', matchMode: 'glob', action: 'ask', title: 'C file' }], scope, 'conflict-resolver'), 'ask');

    // The developer stages (accepts) and concludes the merge: the agent is closed.
    write('b.txt', 'main\n');
    await stage(repo, ['a.txt', 'b.txt']);
    assert.deepEqual((await conflicts.conflictState(project.id)).files.map(f => f.conflicted), [false, false]);
    git('commit', '--no-edit');
    state = await conflicts.conflictState(project.id);
    assert.equal(state.operation, null);
    assert.equal(sessions.getSession(id).status, 'complete');
    await assert.rejects(conflicts.conflictBrief(sessions.getSession(id)), /завершена/);
  } finally {
    await host.shutdownSessions();
    getDb().close(); process.chdir(cwd);
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
});
