import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { once } from 'node:events';
import express from 'express';
import type { LibraryItem, LibraryItemType } from '../../models';

test('editing shared instructions isolates project content', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-library-sharing-'));
  const previousCwd = process.cwd();
  process.chdir(root);
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const { getDb } = await import('../../infrastructure/db/schema');
  const { createProject } = await import('../../core-services').then(() => import('../../core/projects/index'));
  const library = await import('../../core-services').then(() => import('../../core/settings'));
  const { libraryRouter } = await import('../../core-services').then(() => import('../../api/http/routes/library'));
  const group = createProject({ kind: 'group', name: 'Group' });
  const project = createProject({ name: 'Project', repo_path: path.join(root, 'project'), group_id: group.id });
  const sibling = createProject({ name: 'Sibling', repo_path: path.join(root, 'sibling'), group_id: group.id });
  const app = express();
  app.use(express.json());
  app.use('/library', libraryRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const base = `http://127.0.0.1:${(server.address() as { port: number }).port}/library`;
  const request = (url: string, method: string, body: unknown) => fetch(base + url, {
    method, headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body),
  });
  try {
    for (const type of ['main', 'skill', 'command', 'plan-template', 'instruction-guide'] as LibraryItemType[]) {
      for (const direct of [false, true]) {
        const item = await library.saveLibraryItem({
          type, slug: `${type}-${direct}`, title: 'Shared', scope: 'project',
          targets: direct ? [group.id, project.id] : [group.id],
          content: 'GROUP',
        });
        assert.ok(library.libraryItemsFor(project).some(i => i.id === item.id));
        const response = await request(`/${item.id}/detach`, 'POST', { projectId: project.id });
        assert.equal(response.status, 201);
        const copy = await response.json() as LibraryItem;
        assert.equal(copy.detached_from, item.id);
        assert.deepEqual(copy.targets, [project.id]);
        assert.equal(library.getLibraryItem(copy.id)?.content, 'GROUP');
        assert.equal((await request(`/${copy.id}`, 'PUT', { content: 'PROJECT' })).status, 200);
        assert.equal(library.getLibraryItem(item.id)?.content, 'GROUP');
        assert.equal(library.getLibraryItem(copy.id)?.content, 'PROJECT');
        assert.deepEqual(library.getLibraryItem(item.id)!.targets, [group.id]);
        assert.ok(library.getLibraryItem(item.id)!.excluded.includes(project.id));
        assert.ok(!library.libraryItemsFor(project).some(i => i.id === item.id));
        assert.ok(library.libraryItemsFor(project).some(i => i.id === copy.id));
        assert.ok(library.libraryItemsFor(group).some(i => i.id === item.id));
        assert.ok(library.libraryItemsFor(sibling).some(i => i.id === item.id));
        // Main content and agent overrides must also live separately from the shared files.
        await library.saveLibraryOverride(item.id, 'test-agent', 'GROUP OVERRIDE');
        await library.saveLibraryOverride(copy.id, 'test-agent', 'PROJECT OVERRIDE');
        assert.equal(library.getLibraryItemOverride(item.id, 'test-agent'), 'GROUP OVERRIDE');
        assert.equal(library.getLibraryItemOverride(copy.id, 'test-agent'), 'PROJECT OVERRIDE');
        assert.equal((await request(`/${copy.id}`, 'DELETE', {})).status, 200);
        assert.equal(library.getLibraryItem(copy.id), null);
        assert.equal(library.getLibraryItem(item.id)?.content, 'GROUP');
        assert.ok(!library.libraryItemsFor(project).some(i => i.id === item.id));
        getDb().prepare('DELETE FROM library_item_exclusions WHERE item_id = ? AND project_id = ?').run(item.id, project.id);
        // Exclusion works even if the project has an explicit target as well as its group.
        await library.saveLibraryItem({ targets: [group.id, project.id] }, { id: item.id });
        assert.equal((await request(`/${item.id}/exclude`, 'POST', { projectId: project.id })).status, 200);
        assert.deepEqual(library.getLibraryItem(item.id)!.targets, [group.id]);
        assert.ok(!library.libraryItemsFor(project).some(i => i.id === item.id));
        assert.ok(library.libraryItemsFor(sibling).some(i => i.id === item.id));
        await library.removeLibraryItem(item.id);
      }
    }
    const own = await library.saveLibraryItem({ type: 'skill', slug: 'own', title: 'Own', scope: 'project', targets: [project.id] });
    assert.equal((await request(`/${own.id}/detach`, 'POST', { projectId: project.id })).status, 400);
    assert.deepEqual(library.getLibraryItem(own.id)!.targets, [project.id]);
  } finally {
    await new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
    getDb().close();
    process.chdir(previousCwd);
    fs.rmSync(root, { recursive: true, force: true });
  }
});