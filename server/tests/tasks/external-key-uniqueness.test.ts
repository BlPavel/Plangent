import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import express from 'express';
import { once } from 'node:events';

test('task and errand external_key must be unique within a project', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-unique-number-'));
  process.env.PLANGENT_DATA_DIR = root;

  const { createProject } = await import('../../core-services').then(() => import('../../core/projects'));
  const { createTask, updateTask } = await import('../../core-services').then(() => import('../../core/tasks/index'));
  const { moveTask } = await import('../../core-services').then(() => import('../../core/tasks/task-move'));
  const { createAgent } = await import('../../core-services').then(() => import('../../core/agents'));
  const queues = await import('../../core-services').then(() => import('../../core/execution/queue'));
  const { tasksRouter } = await import('../../core-services').then(() => import('../../api/http/routes/tasks'));
  const { workRouter } = await import('../../core-services').then(() => import('../../api/http/routes/work'));
  queues.initQueues();

  const dirs = ['a', 'b', 'g', 'm'].map(name => {
    const dir = path.join(root, name);
    fs.mkdirSync(dir, { recursive: true });
    return dir;
  });
  const projectA = createProject({ name: 'Project A', repo_path: dirs[0] });
  const projectB = createProject({ name: 'Project B', repo_path: dirs[1] });
  const group = createProject({ name: 'Group', repo_path: dirs[2], kind: 'group' });
  const member = createProject({ name: 'Member', repo_path: dirs[3], group_id: group.id });
  const agent = await createAgent({ name: 'Mock', command: process.execPath, acp_command: process.execPath });

  // Multiple works without a number (null / empty / whitespace) are allowed.
  const noNum1 = createTask({ project_id: projectA.id, title: 'No number 1', external_key: null });
  const noNum2 = createTask({ project_id: projectA.id, title: 'No number 2', external_key: '' });
  const noNum3 = createTask({ project_id: projectA.id, title: 'No number 3', external_key: '   ' });
  assert.equal(noNum1.external_key, null);
  assert.equal(noNum2.external_key, null);
  assert.equal(noNum3.external_key, null);

  // Creating a task with a number succeeds, and trimming is applied.
  const first = createTask({ project_id: projectA.id, kind: 'task', title: 'First', external_key: '  PROJ-1  ' });
  assert.equal(first.external_key, 'PROJ-1');

  // Same number in the same project fails for both task and errand.
  assert.throws(
    () => createTask({ project_id: projectA.id, kind: 'task', title: 'Dup task', external_key: 'PROJ-1' }),
    /PROJ-1/,
  );
  assert.throws(
    () => createTask({ project_id: projectA.id, kind: 'errand', title: 'Dup errand', external_key: 'PROJ-1' }),
    /PROJ-1/,
  );

  // Same number in a different project is allowed.
  const inOtherProject = createTask({ project_id: projectB.id, kind: 'errand', title: 'Other project', external_key: 'PROJ-1' });
  assert.equal(inOtherProject.external_key, 'PROJ-1');

  // Updating other fields on the same task keeps working.
  const updatedSelf = updateTask(first.id, { title: 'First updated', status: 'in_progress' });
  assert.equal(updatedSelf?.title, 'First updated');

  // Updating another task in the same project to a taken number fails.
  assert.throws(
    () => updateTask(noNum1.id, { external_key: 'PROJ-1' }),
    /PROJ-1/,
  );

  // Clearing the number frees it for reuse.
  const cleared = updateTask(first.id, { external_key: '' });
  assert.equal(cleared?.external_key, null);
  const reused = updateTask(noNum1.id, { external_key: 'PROJ-1' });
  assert.equal(reused?.external_key, 'PROJ-1');

  // Moving a task to a group/project that already has the same external_key fails.
  createTask({ project_id: group.id, key: 'GRP-KEY', title: 'Group task', external_key: 'GRP-1' });
  const memberTask = createTask({ project_id: member.id, key: 'MEM-KEY', title: 'Member task', external_key: 'GRP-1' });
  await assert.rejects(() => moveTask(memberTask.id, group.id), /GRP-1/);

  // HTTP routes return 400 with { error } on duplicate external_key.
  const app = express();
  app.use(express.json());
  app.use('/api/projects/:projectId/tasks', tasksRouter);
  app.use('/api/projects/:projectId', workRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const origin = 'http://127.0.0.1:' + (server.address() as { port: number }).port;
  const req = (method: string, url: string, body: unknown) =>
    fetch(origin + url, { method, headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });

  try {
    const postTask = await req('POST', `/api/projects/${projectA.id}/tasks`, { title: 'HTTP dup', external_key: 'PROJ-1' });
    assert.equal(postTask.status, 400);
    assert.match((await postTask.json() as { error: string }).error, /PROJ-1/);

    const patchTask = await req('PATCH', `/api/projects/${projectA.id}/tasks/${noNum2.id}`, { external_key: 'PROJ-1' });
    assert.equal(patchTask.status, 400);
    assert.match((await patchTask.json() as { error: string }).error, /PROJ-1/);

    const postErrand = await req('POST', `/api/projects/${projectA.id}/errands`, { title: 'Errand dup', external_key: 'PROJ-1', agent_id: agent.id });
    assert.equal(postErrand.status, 400);
    assert.match((await postErrand.json() as { error: string }).error, /PROJ-1/);

    const postPlanTask = await req('POST', `/api/projects/${projectA.id}/plan-tasks`, { title: 'Plan dup', external_key: 'PROJ-1' });
    assert.equal(postPlanTask.status, 400);
    assert.match((await postPlanTask.json() as { error: string }).error, /PROJ-1/);
  } finally {
    server.close();
  }
});
