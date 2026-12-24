import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

test('library file transactions roll back native sync snapshots and partial writes', async t => {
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
  const library = await import('../../core-services').then(() => import('../../core/library'));
  const files = await import('../../core-services').then(() => import('../../core/library/library-manager'));
  const { syncItemFiles } = await import('../../core-services').then(() => import('../../core/library/syncer'));
  const { withLibraryFiles } = await import('../../core-services').then(() => import('../../core/library/file-transaction'));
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
  const firstAgent = agents.createAgent({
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
  const item = library.createLibraryItem({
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
  });
  files.writeItemContent(item, 'New skill body');
  const firstTarget = path.join(repoPath, '.rollback/skills/plangent-rollback-test/SKILL.md');
  fs.mkdirSync(path.dirname(firstTarget), { recursive: true });

  await t.test('a failure after successful sync restores files through the accumulated backup entries', () => {
    const original = Buffer.from('Original bytes before sync\r\n');
    fs.writeFileSync(firstTarget, original);
    assert.throws(() => {
      withLibraryFiles(() => {
        syncItemFiles(item);
        assert.match(fs.readFileSync(firstTarget, 'utf8'), /New skill body/);
        throw new Error('simulated database commit failure');
      });
    }, /simulated database commit failure/);
    assert.deepEqual(fs.readFileSync(firstTarget), original);
  });

  await t.test('a failure on the second write inside one native call restores the first file without leftovers', () => {
    const secondAgent = agents.createAgent({
      name: 'Rollback Second',
      acp_command: 'test',
      acp_args: [],
      env: {},
      use_proxy: false,
      command: '',
      update_command: '',
      layout_profile: layout('.rollback-b/skills'),
      model: '',
      reasoning_effort: '',
    });
    const db = getDb();
    db.prepare('UPDATE agents SET created_at = ? WHERE id = ?').run('2000-01-01 00:00:00', firstAgent.id);
    db.prepare('UPDATE agents SET created_at = ? WHERE id = ?').run('2000-01-02 00:00:00', secondAgent.id);

    const original = Buffer.from('Original bytes before inner failure\r\n');
    fs.writeFileSync(firstTarget, original);
    const secondTarget = path.join(repoPath, '.rollback-b/skills/plangent-rollback-test/SKILL.md');
    // A directory at the second target path makes the write fail after the first file was written.
    fs.mkdirSync(secondTarget, { recursive: true });

    assert.throws(() => withLibraryFiles(() => syncItemFiles(item)));
    assert.deepEqual(fs.readFileSync(firstTarget), original);
    assert.deepEqual(fs.readdirSync(path.dirname(firstTarget)), ['SKILL.md']);
    assert.equal(fs.statSync(secondTarget).isDirectory(), true);
  });
});
