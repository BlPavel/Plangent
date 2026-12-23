import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { once } from 'node:events';
import type { Server } from 'node:http';
import express from 'express';

interface RepoLinkBody {
  id: string;
  group_id: string;
  upstream_project_id: string;
  target_project_id: string;
  position: number;
  copy_files: { from: string; to: string; cleanup?: boolean }[];
  after_complete: string;
  before_start: string;
  before_finish: string;
  created_at: string;
  updated_at: string;
}

interface ErrorBody {
  error: string;
  code?: string;
}

interface ProjectBody {
  id: string;
  group_id: string | null;
  description: string;
  active_tasks: number;
}

test('group repo links CRUD, validation and group composition protection', async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'plangent-repo-links-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  let closeDb: (() => void) | undefined;
  let server: Server | undefined;
  try {
    await import('../../core-services');
    const schema = await import('../../infrastructure/db/schema');
    closeDb = schema.closeDb;
    const { createProject, getProject } = await import('../../core/projects/index');
    const { projectsRouter } = await import('../../api/http/routes/projects');
    const { multitasksRouter } = await import('../../api/http/routes/multitasks');

    const folder = async (name: string) => {
      const dir = path.join(root, name);
      await fs.mkdir(dir, { recursive: true });
      return dir;
    };
    const group = createProject({ kind: 'group', name: 'Group' });
    const otherGroup = createProject({ kind: 'group', name: 'Other group' });
    const a = createProject({ name: 'Repo A', key: 'repo-a', repo_path: await folder('a'), group_id: group.id });
    const b = createProject({ name: 'Repo B', key: 'repo-b', repo_path: await folder('b'), group_id: group.id });
    const c = createProject({ name: 'Repo C', key: 'repo-c', repo_path: await folder('c'), group_id: group.id });
    const solo = createProject({ name: 'Solo', key: 'solo', repo_path: await folder('solo') });

    const app = express();
    app.use(express.json());
    app.use('/api/projects/:groupId', multitasksRouter);
    app.use('/api/projects', projectsRouter);
    server = app.listen(0, '127.0.0.1');
    await once(server, 'listening');
    const base = `http://127.0.0.1:${(server.address() as { port: number }).port}`;

    async function request<T = unknown>(method: string, url: string, body?: unknown): Promise<{ status: number; body: T }> {
      const response = await fetch(base + url, {
        method,
        headers: body === undefined ? undefined : { 'Content-Type': 'application/json' },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      const text = await response.text();
      return { status: response.status, body: (text ? JSON.parse(text) : null) as T };
    }

    const linksUrl = `/api/projects/${group.id}/repo-links`;
    const empty = await request<RepoLinkBody[]>('GET', linksUrl);
    assert.equal(empty.status, 200);
    assert.deepEqual(empty.body, []);

    const created = await request<RepoLinkBody>('POST', linksUrl, {
      upstream_project_id: a.id,
      target_project_id: b.id,
      copy_files: [{ from: 'contracts/**', to: 'src/contracts', cleanup: true }],
      after_complete: 'echo after',
      before_start: 'echo start',
      before_finish: 'echo finish',
    });
    assert.equal(created.status, 201);
    const first = created.body;
    assert.equal(first.group_id, group.id);
    assert.equal(first.upstream_project_id, a.id);
    assert.equal(first.target_project_id, b.id);
    assert.equal(first.position, 0);
    assert.deepEqual(first.copy_files, [{ from: 'contracts/**', to: 'src/contracts', cleanup: true }]);
    assert.equal(first.after_complete, 'echo after');
    assert.equal(first.before_start, 'echo start');
    assert.equal(first.before_finish, 'echo finish');
    assert.ok(first.id);
    assert.ok(first.created_at);

    const secondCreated = await request<RepoLinkBody>('POST', linksUrl, {
      upstream_project_id: b.id,
      target_project_id: a.id,
      position: 0,
    });
    assert.equal(secondCreated.status, 201);
    const second = secondCreated.body;
    assert.equal(second.position, 0);
    assert.deepEqual(second.copy_files, []);

    const patched = await request<RepoLinkBody>('PATCH', `${linksUrl}/${first.id}`, {
      position: 5,
      copy_files: [{ from: 'api.json', to: 'src/api.json' }],
      before_start: 'npm run gen',
    });
    assert.equal(patched.status, 200);
    assert.equal(patched.body.position, 5);
    assert.deepEqual(patched.body.copy_files, [{ from: 'api.json', to: 'src/api.json' }]);
    assert.equal(patched.body.after_complete, 'echo after');
    assert.equal(patched.body.before_start, 'npm run gen');
    assert.equal(patched.body.before_finish, 'echo finish');

    const listed = await request<RepoLinkBody[]>('GET', linksUrl);
    assert.equal(listed.status, 200);
    assert.deepEqual(listed.body.map(link => link.id), [second.id, first.id]);

    const invalidInputs: [string, unknown, number][] = [
      ['same project', { upstream_project_id: a.id, target_project_id: a.id }, 400],
      ['project outside the group', { upstream_project_id: a.id, target_project_id: solo.id }, 400],
      ['duplicate direction', { upstream_project_id: a.id, target_project_id: b.id }, 409],
      ['absolute from', { upstream_project_id: a.id, target_project_id: c.id, copy_files: [{ from: '/etc/passwd', to: 'x' }] }, 400],
      ['windows absolute to', { upstream_project_id: a.id, target_project_id: c.id, copy_files: [{ from: 'x', to: 'C:\\secret' }] }, 400],
      ['parent traversal', { upstream_project_id: a.id, target_project_id: c.id, copy_files: [{ from: 'a/../b', to: 'c' }] }, 400],
      ['git directory', { upstream_project_id: a.id, target_project_id: c.id, copy_files: [{ from: 'x', to: '.git/hooks/pre-commit' }] }, 400],
    ];
    for (const [label, body, status] of invalidInputs) {
      const response = await request<ErrorBody>('POST', linksUrl, body);
      assert.equal(response.status, status, label);
      assert.ok(response.body.error, label);
    }
    assert.equal((await request<RepoLinkBody[]>('GET', linksUrl)).body.length, 2);

    const removed = await request('DELETE', `${linksUrl}/${second.id}`);
    assert.equal(removed.status, 204);
    assert.deepEqual((await request<RepoLinkBody[]>('GET', linksUrl)).body.map(link => link.id), [first.id]);
    assert.equal((await request<ErrorBody>('DELETE', `${linksUrl}/${second.id}`)).status, 404);

    const db = schema.getDb();
    db.prepare("INSERT INTO tasks (id, project_id, key, status) VALUES ('parent', ?, 'M-1', 'open')").run(group.id);
    db.prepare("INSERT INTO tasks (id, project_id, key, status, parent_task_id) VALUES ('child-a', ?, 'A-1', 'open', 'parent')").run(a.id);
    db.prepare("INSERT INTO multitask_repos (id, parent_task_id, child_task_id, project_id) VALUES ('mr-a', 'parent', 'child-a', ?)").run(a.id);

    const projects = await request<ProjectBody[]>('GET', '/api/projects');
    assert.equal(projects.status, 200);
    assert.equal(projects.body.find(project => project.id === a.id)?.active_tasks, 0);
    assert.equal(projects.body.find(project => project.id === group.id)?.active_tasks, 1);

    const regroup = await request<ErrorBody>('PATCH', `/api/projects/${a.id}`, { group_id: otherGroup.id });
    assert.equal(regroup.status, 409);
    assert.match(regroup.body.error, /M-1/);
    assert.equal(getProject(a.id)?.group_id, group.id);

    const deleted = await request<ErrorBody>('DELETE', `/api/projects/${a.id}`);
    assert.equal(deleted.status, 409);
    assert.match(deleted.body.error, /M-1/);
    assert.ok(getProject(a.id));

    const unrelatedEdit = await request<ProjectBody>('PATCH', `/api/projects/${a.id}`, { description: 'still editable' });
    assert.equal(unrelatedEdit.status, 200);
    assert.equal(unrelatedEdit.body.description, 'still editable');

    db.prepare("UPDATE tasks SET status = 'done' WHERE id = 'parent'").run();
    const regrouped = await request<ProjectBody>('PATCH', `/api/projects/${a.id}`, { group_id: otherGroup.id });
    assert.equal(regrouped.status, 200);
    assert.equal(regrouped.body.group_id, otherGroup.id);

    const removedProject = await request('DELETE', `/api/projects/${b.id}`);
    assert.equal(removedProject.status, 204);
    assert.equal(getProject(b.id), null);
  } finally {
    if (server) {
      server.closeAllConnections();
      await new Promise<void>(resolve => server!.close(() => resolve()));
    }
    closeDb?.();
    await fs.rm(root, { recursive: true, force: true });
  }
});
