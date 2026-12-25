import test from 'node:test';
import assert from 'node:assert/strict';
import os from 'node:os';
import path from 'node:path';
import '../../core-services';
import { createAgent, createAgentSession, initSessions, listSessions, listTaskSessions, updateSession } from '../../core/agents';
import { initQueues } from '../../core/execution';
import { createProject } from '../../core/projects';
import { createTask, updateTask } from '../../core/tasks';
import { workAttention, workEntry } from '../../core/work';
import { getDb } from '../../infrastructure/db/schema';

test('work state uses only its task sessions in the existing order', async () => {
  initSessions();
  initQueues();
  const project = createProject({ name: 'Work', repo_path: path.join(os.tmpdir(), 'work') });
  const other = createProject({ name: 'Other', repo_path: path.join(os.tmpdir(), 'other') });
  const task = createTask({ project_id: project.id, kind: 'errand' });
  const neighbor = createTask({ project_id: project.id });
  const agent = await createAgent({ name: 'Test agent', command: process.execPath, acp_command: process.execPath });
  const options = { agent_id: agent.id, project_id: project.id, policy: 'ask' } as const;
  const first = createAgentSession({ ...options, task_id: task.id, role: 'errand' });
  const newest = createAgentSession({ ...options, task_id: task.id, role: 'errand' });
  const older = createAgentSession({ ...options, task_id: task.id, role: 'errand' });
  const date = getDb().prepare('UPDATE agent_sessions SET created_at=? WHERE id=?');
  date.run('2026-01-02 00:00:00', first.id);
  date.run('2026-01-02 00:00:00', newest.id);
  date.run('2026-01-01 00:00:00', older.id);
  updateSession(first.id, { status: 'ready' });
  updateSession(newest.id, { status: 'waiting' });
  updateSession(older.id, { status: 'ready' });
  updateSession(createAgentSession({ ...options, role: 'chat' }).id, { status: 'waiting' });
  updateSession(createAgentSession({ ...options, task_id: neighbor.id, role: 'executor' }).id, { status: 'thinking' });
  updateSession(createAgentSession({ ...options, project_id: other.id, task_id: task.id, role: 'errand' }).id, { status: 'waiting' });

  const sessions = listTaskSessions(project.id, task.id);
  assert.deepEqual(sessions, listSessions(project.id).filter(session => session.task_id === task.id));
  assert.deepEqual(sessions.map(session => session.id), [newest.id, first.id, older.id]);
  assert.equal(workEntry(task.id).state.counts.waiting, 1);
  assert.equal(workAttention().find(row => row.projectId === project.id)?.count, 1);

  updateTask(task.id, { status: 'done' });
  assert.equal(workEntry(task.id).state.group, 'done');
  assert.equal(workAttention().find(row => row.projectId === project.id)?.count, 0);
});
