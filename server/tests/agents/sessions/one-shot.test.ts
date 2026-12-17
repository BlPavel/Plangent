import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

test('commit generation stays separate from user chats', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-one-shot-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const { getDb } = await import('../../../infrastructure/db/schema');
  const sessions = await import('../../../core-services').then(() => import('../../../core/agents/sessions/sessions'));
  const host = await import('../../../core-services').then(() => import('../../../core/agents/sessions/acp-host'));
  const { oneShot } = await import('../../../core-services').then(() => import('../../../core/agents/sessions/one-shot'));
  const { createAgent } = await import('../../../core-services').then(() => import('../../../core/agents/catalog'));
  const { createProject } = await import('../../../core-services').then(() => import('../../../core/projects'));
  const { createTask } = await import('../../../core-services').then(() => import('../../../core/tasks'));
  const { insertWorkspace, updateWorkspace } = await import('../../../core-services').then(() => import('../../../core/workspaces/store'));
  const { killProcessTree } = await import('../../../infrastructure/terminal/adapter');
  sessions.initSessions();
  host.configureSessionHost({ mcp: () => [], terminate: killProcessTree });
  const agent = createAgent({ name: 'Mock', command: process.execPath, acp_command: process.execPath,
    acp_args: [path.resolve('server/tests/support/mock-acp-agent.mjs')] });
  const project = createProject({ name: 'Test', repo_path: root });
  const chat = sessions.createSession({ project_id: project.id, agent_id: agent.id, role: 'chat', policy: 'ask' });
  sessions.addEvent(chat.id, 'user', { text: 'My chat message' });
  try {
    assert.equal(await oneShot(project.id, { agentId: agent.id }, 'Write a commit message'), 'hello world');
    const all = sessions.listSessions(project.id);
    assert.deepEqual(all.filter(s => s.role === 'chat').map(s => s.id), [chat.id]);
    const generated = all.find(s => s.id !== chat.id)!;
    assert.equal(generated.role, 'committer');
    assert.equal(generated.policy, 'read-only');
    assert.equal(generated.status, 'complete');
    assert.deepEqual(sessions.history(chat.id).map(e => e.payload.text), ['My chat message']);
    assert.ok(sessions.history(generated.id).some(e => e.type === 'assistant'));

    // One-shot work in a task workspace must see that folder's branch, not the main checkout.
    const workspaceRoot = path.join(root, 'workspace');
    fs.mkdirSync(workspaceRoot);
    const task = createTask({ project_id: project.id, key: 'TASK-1' });
    const workspace = insertWorkspace({ project_id: project.id, task_id: task.id, branch: 'fix/WMT-1', base_branch: 'main', path: workspaceRoot });
    updateWorkspace(workspace.id, { status: 'ready' });
    const inspector = createAgent({ name: 'Inspector', command: process.execPath, acp_command: process.execPath,
      acp_args: [path.resolve('server/tests/support/mock-acp-agent.mjs'), '--inspect-workspace'] });
    const scoped = JSON.parse(await oneShot(project.id, { agentId: inspector.id }, 'Write a commit message', { workspaceId: workspace.id })) as { cwd: string };
    assert.equal(scoped.cwd, workspaceRoot);
    assert.equal(sessions.listSessions(project.id).find(s => s.role === 'committer' && s.metadata.workspace_id === workspace.id)?.status, 'complete');
  } finally {
    await host.shutdownSessions();
    getDb().close();
    fs.rmSync(root, { recursive: true, force: true });
  }
});