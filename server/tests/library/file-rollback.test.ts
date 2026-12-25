import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

test('library workflow mutations roll back database and file bytes on failures', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-library-rollback-'));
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
  const { getDb } = await import('../../infrastructure/db/schema');
  const projects = await import('../../core-services').then(() => import('../../core/projects'));
  const library = await import('../../core-services').then(() => import('../../core/settings'));
  const agents = await import('../../core-services').then(() => import('../../core/agents'));
  t.after(() => {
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

  const repoPath = path.join(root, 'project');
  fs.mkdirSync(repoPath);
  const project = projects.createProject({ name: 'Rollback project', repo_path: repoPath });
  const layout = (dir: string) => ({
    skills: { dir, global: `~/${dir}`, file: 'plangent-<slug>/SKILL.md' },
  });
  await agents.createAgent({
    name: 'Rollback Agent',
    acp_command: 'test',
    acp_args: [],
    env: {},
    use_proxy: false,
    command: '',
    update_command: '',
    layout_profile: layout('.rollback/skills'),
    model: '',
    reasoning_effort: '',
  });
  const item = await library.saveLibraryItem({
    type: 'skill',
    slug: 'rollback-test',
    title: 'Rollback test',
    description: 'Rollback description',
    scope: 'project',
    targets: [project.id],
    own_only: [],
    frontmatter: {},
    agent_filter: [],
    enabled: true,
    content: 'New skill body',
  });
  const firstTarget = path.join(repoPath, '.rollback/skills/plangent-rollback-test/SKILL.md');
  assert.match(fs.readFileSync(firstTarget, 'utf8'), /New skill body/);

  await t.test('a failure on a second projected file restores the database and earlier bytes', async () => {
    const original = Buffer.from('Original bytes before sync\r\n');
    fs.writeFileSync(firstTarget, original);
    const blocked = path.join(repoPath, '.rollback/skills/plangent-blocked/SKILL.md');
    fs.mkdirSync(blocked, { recursive: true });
    await assert.rejects(library.saveLibraryItem({ slug: 'blocked', content: 'Changed' }, { id: item.id }));
    assert.deepEqual(fs.readFileSync(firstTarget), original);
    const persisted = library.getLibraryItem(item.id)!;
    assert.equal(persisted.slug, 'rollback-test');
    assert.equal(persisted.content, 'New skill body');
    assert.equal(fs.statSync(blocked).isDirectory(), true);
  });
});
