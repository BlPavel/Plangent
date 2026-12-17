import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { once } from 'node:events';
import express from 'express';

test('agent catalog changes sync library files and keep hidden layouts out of Git', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-agent-sync-'));
  const cwd = process.cwd();
  const previousData = process.env.PLANGENT_DATA_DIR;
  const previousHome = process.env.HOME;
  const previousProfile = process.env.USERPROFILE;
  process.chdir(root);
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const home = path.join(root, 'home');
  fs.mkdirSync(home);
  process.env.HOME = home;
  process.env.USERPROFILE = home;
  await import('../../core-services');
  const { initializeAgentPresets } = await import('../../core/agents/catalog/seed');
  initializeAgentPresets();
  const { getDb } = await import('../../infrastructure/db/schema');
  const { initSessions } = await import('../../core/agents/sessions/sessions');
  initSessions();
  const projects = await import('../../core/projects');
  const library = await import('../../core/library');
  const { writeItemContent } = await import('../../core/library/library-manager');
  const { agentsRouter } = await import('../../api/http/routes/agents');
  const { agentPresets } = await import('../../core/agents/catalog/presets');
  const { createTestRepository } = await import('../support/git');
  const repo = createTestRepository();
  fs.writeFileSync(path.join(repo.root, 'base.txt'), 'base\n');
  repo.git('add', '.');
  repo.git('commit', '-m', 'Initial');
  const project = projects.createProject({ name: 'Agent sync project', repo_path: repo.root });
  assert.equal(project.hide_from_git, true);
  const item = library.createLibraryItem({
    type: 'skill', slug: 'visible-check', title: 'Visible check', description: '',
    scope: 'project', targets: [project.id], own_only: [], frontmatter: {}, agent_filter: [], enabled: true,
  });
  writeItemContent(item, 'Skill body');
  await library.syncAll();
  assert.ok(fs.existsSync(path.join(repo.root, '.claude/skills/plangent-visible-check/SKILL.md')));
  assert.equal(repo.git('status', '--porcelain'), '');

  const app = express();
  app.use(express.json());
  app.use('/api/agents', agentsRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const url = `http://127.0.0.1:${(server.address() as { port: number }).port}/api/agents`;
  const excludeFile = path.join(repo.root, '.git', 'info', 'exclude');
  t.after(async () => {
    await new Promise<void>(resolve => { server.closeAllConnections(); server.close(() => resolve()); });
    repo.dispose();
    getDb().close();
    process.chdir(cwd);
    if (previousData === undefined) delete process.env.PLANGENT_DATA_DIR;
    else process.env.PLANGENT_DATA_DIR = previousData;
    if (previousHome === undefined) delete process.env.HOME;
    else process.env.HOME = previousHome;
    if (previousProfile === undefined) delete process.env.USERPROFILE;
    else process.env.USERPROFILE = previousProfile;
    fs.rmSync(root, { recursive: true, force: true });
  });

  try {
    const create = await fetch(url, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ name: 'OpenCode test', acp_command: 'opencode', layout_profile: agentPresets.opencode.layout_profile }),
    });
    assert.equal(create.status, 201);
    const openCode = await create.json() as { id: string };
    const skill = path.join(repo.root, '.opencode/skills/plangent-visible-check/SKILL.md');
    assert.ok(fs.existsSync(skill), 'adding an agent installs existing library items');
    assert.match(fs.readFileSync(excludeFile, 'utf8'), /\.opencode\/skills\/plangent-\*/);
    assert.equal(repo.git('status', '--porcelain'), '', 'new agent files stay hidden from Git');

    const removed = await fetch(`${url}/${openCode.id}`, { method: 'DELETE' });
    assert.equal(removed.status, 204, await removed.text());
    assert.ok(!fs.existsSync(skill), 'deleting an agent removes its synced files');
    assert.doesNotMatch(fs.readFileSync(excludeFile, 'utf8'), /\.opencode\/skills\/plangent-\*/);
    assert.equal(repo.git('status', '--porcelain'), '', 'removed layout files must not become untracked');

    // An orphan left by an older deletion is cleaned on the next full sync.
    const orphan = path.join(repo.root, '.opencode/skills/plangent-orphan/SKILL.md');
    fs.mkdirSync(path.dirname(orphan), { recursive: true });
    fs.writeFileSync(orphan, 'orphan');
    await library.syncAll();
    assert.ok(!fs.existsSync(orphan));
    assert.equal(repo.git('status', '--porcelain'), '');

    const customLayout = (dir: string) => ({
      skills: { dir, global: `~/${dir}`, file: 'plangent-<slug>/SKILL.md' },
    });
    const created = await fetch(url, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ name: 'Custom layout', acp_command: 'custom', layout_profile: customLayout('.custom/skills') }),
    });
    assert.equal(created.status, 201);
    const custom = await created.json() as { id: string };
    const oldSkill = path.join(repo.root, '.custom/skills/plangent-visible-check/SKILL.md');
    assert.ok(fs.existsSync(oldSkill));
    assert.equal(repo.git('status', '--porcelain'), '');

    const patched = await fetch(`${url}/${custom.id}`, {
      method: 'PATCH', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ layout_profile: customLayout('.next/skills') }),
    });
    assert.equal(patched.status, 200);
    const nextSkill = path.join(repo.root, '.next/skills/plangent-visible-check/SKILL.md');
    assert.ok(!fs.existsSync(oldSkill), 'changing the layout removes files of the previous layout');
    assert.ok(fs.existsSync(nextSkill));
    const exclude = fs.readFileSync(excludeFile, 'utf8');
    assert.doesNotMatch(exclude, /\.custom\/skills\/plangent-\*/);
    assert.match(exclude, /\.next\/skills\/plangent-\*/);
    assert.equal(repo.git('status', '--porcelain'), '');
  } catch (error) {
    t.diagnostic(String(error));
    throw error;
  }
});
