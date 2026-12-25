import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { once } from 'node:events';
import express from 'express';

test('instruction guides resolve the closest enabled level and expose defaults', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-instruction-guide-'));
  const previousCwd = process.cwd();
  process.chdir(root);
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const { getDb } = await import('../../infrastructure/db/schema');
  const { createProject } = await import('../../core-services').then(() => import('../../core/projects/index'));
  const library = await import('../../core-services').then(() => import('../../core/settings'));
  const { DEFAULT_INSTRUCTION_GUIDE, resolveInstructionGuide } = library;
  const { libraryRouter } = await import('../../core-services').then(() => import('../../api/http/routes/library'));
  const app = express();
  app.use(express.json());
  app.use('/library', libraryRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const base = 'http://127.0.0.1:' + (server.address() as { port: number }).port + '/library';
  try {
    const group = createProject({ kind: 'group', name: 'Group' });
    const project = createProject({ name: 'Project', repo_path: path.join(root, 'project'), group_id: group.id });
    const solo = createProject({ name: 'Solo', repo_path: path.join(root, 'solo') });
    assert.ok(DEFAULT_INSTRUCTION_GUIDE.trim());
    assert.equal(resolveInstructionGuide(project.id), DEFAULT_INSTRUCTION_GUIDE);
    assert.equal(resolveInstructionGuide('missing-project'), DEFAULT_INSTRUCTION_GUIDE);
    const defaults = await fetch(base + '/instruction-guide/defaults');
    assert.equal(defaults.status, 200);
    assert.deepEqual(await defaults.json(), { content: DEFAULT_INSTRUCTION_GUIDE });

    const global = await library.saveLibraryItem({ type: 'instruction-guide', slug: 'global-guide', title: 'Global', scope: 'global', content: 'GLOBAL' });
    assert.equal(resolveInstructionGuide(project.id), 'GLOBAL');
    assert.equal(resolveInstructionGuide('missing-project'), 'GLOBAL');
    const shared = await library.saveLibraryItem({ type: 'instruction-guide', slug: 'group-guide', title: 'Group', scope: 'project', targets: [group.id], content: 'GROUP' });
    assert.equal(resolveInstructionGuide(project.id), 'GROUP');
    assert.equal(resolveInstructionGuide(group.id), 'GROUP');
    assert.equal(resolveInstructionGuide(solo.id), 'GLOBAL');
    const own = await library.saveLibraryItem({ type: 'instruction-guide', slug: 'project-guide', title: 'Project', scope: 'project', targets: [project.id], content: 'PROJECT' });
    assert.equal(resolveInstructionGuide(project.id), 'PROJECT');
    assert.equal(library.getLibraryItem(own.id)?.content, 'PROJECT');
    assert.equal(library.readItemContent(own), 'PROJECT');
    const duplicate = await fetch(base, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ type: 'instruction-guide', slug: 'duplicate', title: 'Duplicate', scope: 'project', targets: [project.id] }) });
    assert.equal(duplicate.status, 409);

    await library.saveLibraryItem({ enabled: false }, { id: own.id });
    assert.equal(resolveInstructionGuide(project.id), 'GROUP');
    await library.saveLibraryItem({ own_only: [group.id] }, { id: shared.id });
    assert.equal(resolveInstructionGuide(project.id), 'GLOBAL');
    await library.saveLibraryItem({ own_only: [] }, { id: shared.id });
    getDb().prepare('INSERT OR IGNORE INTO library_item_exclusions (item_id, project_id) VALUES (?, ?)').run(shared.id, project.id);
    assert.equal(resolveInstructionGuide(project.id), 'GLOBAL');
    getDb().prepare('DELETE FROM library_item_exclusions WHERE item_id = ? AND project_id = ?').run(shared.id, project.id);
    await library.saveLibraryItem({ enabled: false }, { id: shared.id });
    assert.equal(resolveInstructionGuide(project.id), 'GLOBAL');
    await library.saveLibraryItem({ enabled: false }, { id: global.id });
    assert.equal(resolveInstructionGuide(project.id), DEFAULT_INSTRUCTION_GUIDE);
  } finally {
    await new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
    getDb().close();
    process.chdir(previousCwd);
    fs.rmSync(root, { recursive: true, force: true });
  }
});
