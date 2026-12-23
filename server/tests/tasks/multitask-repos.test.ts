import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

test('multitask child tasks and multitask repo storage keep project lists clean and cascade deletes', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-multitask-repos-'));
  process.env.PLANGENT_DATA_DIR = root;
  let closeDb: (() => void) | undefined;
  try {
    await import('../../core-services');
    const schema = await import('../../infrastructure/db/schema');
    closeDb = schema.closeDb;
    const { createProject } = await import('../../core/projects');
    const tasks = await import('../../core/tasks/index');

    const folder = (name: string) => {
      const dir = path.join(root, name);
      fs.mkdirSync(dir, { recursive: true });
      return dir;
    };
    const group = createProject({ kind: 'group', name: 'Group', repo_path: folder('group') });
    const projectA = createProject({ name: 'Repo A', key: 'repo-a', repo_path: folder('a'), group_id: group.id });
    const projectB = createProject({ name: 'Repo B', key: 'repo-b', repo_path: folder('b'), group_id: group.id });

    const parent = tasks.createTask({ project_id: group.id, key: 'M-1', title: 'Multitask' });
    const childA = tasks.createTask({ project_id: projectA.id, key: 'A-1', parent_task_id: parent.id });
    const childB = tasks.createTask({ project_id: projectB.id, key: 'B-1', parent_task_id: parent.id });
    assert.equal(childA.parent_task_id, parent.id);
    assert.equal(tasks.getTask(childA.id)?.parent_task_id, parent.id);
    assert.deepEqual(tasks.listTasks(projectA.id), []);
    assert.deepEqual(tasks.listTasks(projectB.id), []);
    assert.deepEqual(tasks.listTasks(group.id).map(task => task.id), [parent.id]);
    assert.throws(
      () => tasks.createTask({ project_id: projectA.id, parent_task_id: 'missing' }),
      /Parent task not found/,
    );

    const recordB = tasks.createMultitaskRepo({
      parent_task_id: parent.id,
      child_task_id: childB.id,
      project_id: projectB.id,
      stage_order: 1,
      position: 0,
    });
    const recordA = tasks.createMultitaskRepo({
      parent_task_id: parent.id,
      child_task_id: childA.id,
      project_id: projectA.id,
      stage_order: 0,
      position: 0,
    });
    assert.equal(recordA.approved, false);
    assert.equal(recordA.stale, false);
    assert.deepEqual(recordA.cleanup_files, []);
    assert.equal(recordA.handoff_summary, '');

    const listed = tasks.listMultitaskRepoRecords(parent.id);
    assert.deepEqual(listed.map(record => record.id), [recordA.id, recordB.id]);
    assert.equal(listed[0].child_task_id, childA.id);
    assert.equal(tasks.getMultitaskRepoByChildTask(childA.id)?.id, recordA.id);
    assert.equal(tasks.getMultitaskRepoByChildTask('missing'), null);

    const approvedAt = new Date().toISOString();
    const updated = tasks.updateMultitaskRepo(recordA.id, {
      approved: true,
      approved_at: approvedAt,
      stale: true,
      stale_reason: 'upstream changed',
      cleanup_files: [
        { path: 'src/generated.ts', tracked: false },
        { path: 'src/config.ts', tracked: true },
      ],
      handoff_summary: 'Contracts updated',
    });
    assert.equal(updated?.approved, true);
    assert.equal(updated?.approved_at, approvedAt);
    assert.equal(updated?.stale, true);
    assert.equal(updated?.stale_reason, 'upstream changed');
    assert.deepEqual(updated?.cleanup_files, [
      { path: 'src/generated.ts', tracked: false },
      { path: 'src/config.ts', tracked: true },
    ]);
    assert.equal(updated?.handoff_summary, 'Contracts updated');

    const cleared = tasks.updateMultitaskRepo(recordA.id, {
      approved: false,
      approved_at: null,
      stale: false,
      stale_reason: null,
    });
    assert.equal(cleared?.approved, false);
    assert.equal(cleared?.approved_at, null);
    assert.equal(cleared?.stale, false);
    assert.equal(cleared?.stale_reason, null);
    assert.equal(cleared?.handoff_summary, 'Contracts updated');
    assert.equal(tasks.updateMultitaskRepo('missing', { stale: true }), null);

    const snapshot = tasks.upsertRepoSnapshot({
      multitask_repo_id: recordB.id,
      upstream_task_id: childA.id,
      tree_hash: 'tree-1',
      head_sha: 'head-1',
    });
    assert.equal(snapshot.tree_hash, 'tree-1');
    assert.equal(snapshot.head_sha, 'head-1');
    assert.equal(tasks.listRepoSnapshots(recordB.id).length, 1);

    const updatedSnapshot = tasks.upsertRepoSnapshot({
      multitask_repo_id: recordB.id,
      upstream_task_id: childA.id,
      tree_hash: 'tree-2',
      head_sha: 'head-2',
    });
    assert.equal(updatedSnapshot.tree_hash, 'tree-2');
    assert.equal(updatedSnapshot.head_sha, 'head-2');
    const snapshots = tasks.listRepoSnapshots(recordB.id);
    assert.equal(snapshots.length, 1);
    assert.equal(snapshots[0].upstream_task_id, childA.id);
    assert.equal(snapshots[0].tree_hash, 'tree-2');
    assert.deepEqual(tasks.listRepoSnapshots(recordA.id), []);
    assert.deepEqual(tasks.findDownstreamReposByUpstreamTask(childA.id).map(record => record.id), [recordB.id]);
    assert.deepEqual(tasks.findDownstreamReposByUpstreamTask(childB.id), []);

    await tasks.deleteTask(parent.id);
    assert.equal(tasks.getTask(parent.id), null);
    assert.equal(tasks.getTask(childA.id), null);
    assert.equal(tasks.getTask(childB.id), null);
    assert.deepEqual(tasks.listMultitaskRepoRecords(parent.id), []);
    assert.deepEqual(tasks.listRepoSnapshots(recordB.id), []);
    const db = schema.getDb();
    assert.equal((db.prepare('SELECT count(*) AS count FROM multitask_repos').get() as { count: number }).count, 0);
    assert.equal((db.prepare('SELECT count(*) AS count FROM multitask_repo_snapshots').get() as { count: number }).count, 0);
  } finally {
    closeDb?.();
    fs.rmSync(root, { recursive: true, force: true });
  }
});
