import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import fsp from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { once } from 'node:events';
import express from 'express';
import { listLaunchCommands } from '../../core/commands';

async function tempDir(t: { after(fn: () => unknown): void }, name: string): Promise<string> {
  const dir = await fsp.mkdtemp(path.join(os.tmpdir(), `plangent-commands-${name}-`));
  t.after(() => fsp.rm(dir, { recursive: true, force: true }));
  return dir;
}

test('discovers package scripts with lockfile manager, monorepo packages and standard manifests', async t => {
  const root = await tempDir(t, 'providers');
  await fsp.writeFile(path.join(root, 'package.json'), JSON.stringify({
    name: 'app',
    scripts: { dev: 'vite', test: 'node --test', build: 'vite build', typecheck: 'tsc --noEmit' },
  }));
  await fsp.writeFile(path.join(root, 'pnpm-lock.yaml'), 'lockfileVersion: 9\n');
  await fsp.mkdir(path.join(root, 'packages', 'web'), { recursive: true });
  await fsp.writeFile(path.join(root, 'packages', 'web', 'package.json'), JSON.stringify({
    scripts: { dev: 'nuxt dev', test: 'vitest' },
  }));
  await fsp.writeFile(path.join(root, 'Cargo.toml'), '[package]\nname = "app"\nversion = "0.1.0"\n');
  await fsp.writeFile(path.join(root, 'go.mod'), 'module example.com/app\n\ngo 1.23\n');
  await fsp.writeFile(path.join(root, 'main.go'), 'package main\n\nfunc main() {}\n');
  await fsp.writeFile(path.join(root, 'Makefile'), '.PHONY: build test\nbuild:\n\tgo build ./...\ntest:\n\tgo test ./...\n');
  await fsp.writeFile(path.join(root, 'composer.json'), JSON.stringify({ scripts: { lint: 'phpcs' } }));

  const commands = await listLaunchCommands(root);
  const find = (name: string, cwd?: string) => commands.find(command => command.name === name && command.cwd === cwd);
  assert.equal(find('dev')?.command, 'pnpm run dev');
  assert.equal(find('dev')?.source, 'package.json');
  assert.equal(find('packages/web: dev', 'packages/web')?.command, 'pnpm run dev');
  assert.equal(find('packages/web: test', 'packages/web')?.source, 'package.json');
  assert.equal(find('cargo run')?.command, 'cargo run');
  assert.equal(find('cargo test')?.command, 'cargo test');
  assert.equal(find('go run')?.command, 'go run .');
  assert.equal(find('go test')?.command, 'go test ./...');
  assert.equal(find('make build')?.command, 'make build');
  assert.equal(find('composer lint')?.command, 'composer run lint');
  assert.ok(commands.indexOf(find('dev')!) < commands.indexOf(find('build')!), 'run commands come first');
  // Ignored directories and node_modules are never scanned.
  await fsp.mkdir(path.join(root, 'node_modules', 'pkg'), { recursive: true });
  await fsp.writeFile(path.join(root, 'node_modules', 'pkg', 'package.json'), JSON.stringify({ scripts: { dev: 'x' } }));
  const again = await listLaunchCommands(root);
  assert.equal(again.some(command => command.name.startsWith('node_modules')), false);
});

test('discovers mise TOML tasks, inline tasks, local overrides and file tasks', async t => {
  const root = await tempDir(t, 'mise');
  await fsp.writeFile(path.join(root, 'mise.toml'), [
    'min_version = "2025.1.0"',
    '',
    '[tasks.dev]',
    'description = "Start dev server"',
    'run = "npm run dev"',
    '',
    '[tasks.hidden]',
    'hide = true',
    'run = "echo hidden"',
    '',
    '[tasks.check]',
    'run = ["echo a", "echo b"]',
    '',
    '[tasks]',
    'hello = "echo hello"',
    'inline = { run = "echo inline", description = "Inline task" }',
    '',
    '[tasks.only-deps]',
    'depends = ["check"]',
    '',
  ].join('\n'));
  await fsp.writeFile(path.join(root, 'mise.local.toml'), '[tasks.dev]\ndescription = "Local dev server"\n');
  const taskFile = path.join(root, 'mise-tasks', 'db', 'migrate.sh');
  await fsp.mkdir(path.dirname(taskFile), { recursive: true });
  await fsp.writeFile(taskFile, '#!/usr/bin/env bash\n#MISE description="Migrate database"\necho migrate\n');
  if (process.platform !== 'win32') fs.chmodSync(taskFile, 0o755);

  const commands = await listLaunchCommands(root);
  const mise = commands.filter(command => command.source === 'mise');
  const byName = (name: string) => mise.find(command => command.name === name);
  assert.equal(byName('dev')?.command, 'mise run dev');
  assert.equal(byName('dev')?.description, 'Local dev server');
  assert.equal(byName('hidden'), undefined, 'hidden tasks are skipped');
  assert.equal(byName('check')?.command, 'mise run check');
  assert.equal(byName('hello')?.command, 'mise run hello');
  assert.equal(byName('inline')?.description, 'Inline task');
  assert.equal(byName('only-deps')?.command, 'mise run only-deps');
  assert.equal(byName('db:migrate')?.command, 'mise run db:migrate');
  assert.equal(byName('db:migrate')?.description, 'Migrate database');
});

test('native launch-command JSON omits absent optional fields and handles a missing folder', async t => {
  const root = await tempDir(t, 'wire');
  await fsp.writeFile(path.join(root, 'package.json'), JSON.stringify({ scripts: { dev: 'vite' } }));
  await fsp.writeFile(path.join(root, 'Cargo.toml'), '[package]\nname = "app"\nversion = "0.1.0"\n');

  const { loadNativeAddon } = await import('../../infrastructure/native/addon');
  const native = new (loadNativeAddon().NativeCommands)();
  const result = await native.listLaunchCommands(root);
  assert.equal(result.ok, true);
  const raw = JSON.parse(result.json ?? 'null') as Record<string, unknown>[];
  const dev = raw.find(item => item.id === 'package.json:.:dev');
  assert.ok(dev);
  assert.equal(dev.name, 'dev');
  assert.equal(dev.command, 'npm run dev');
  assert.equal(dev.source, 'package.json');
  assert.equal(dev.description, 'vite');
  assert.equal('cwd' in dev, false);
  const build = raw.find(item => item.id === 'Cargo.toml:.:build');
  assert.ok(build);
  assert.equal('cwd' in build, false);
  assert.equal('description' in build, false);
  assert.equal(raw.some(item => Object.values(item).some(value => value === null)), false);

  const missing = path.join(root, 'missing');
  const nativeMissing = await native.listLaunchCommands(missing);
  assert.equal(nativeMissing.ok, true);
  assert.equal(nativeMissing.json, '[]');
  assert.deepEqual(await listLaunchCommands(missing), []);
});

test('commands endpoint reads the main folder or the selected workspace', async t => {
  const root = await tempDir(t, 'route');
  const main = path.join(root, 'main'), work = path.join(root, 'work');
  await fsp.mkdir(main, { recursive: true });
  await fsp.mkdir(work, { recursive: true });
  await fsp.writeFile(path.join(main, 'package.json'), JSON.stringify({ scripts: { main: 'echo main' } }));
  await fsp.writeFile(path.join(work, 'package.json'), JSON.stringify({ scripts: { work: 'echo work' } }));
  const { getDb } = await import('../../infrastructure/db/schema');
  const { commandsRouter } = await import('../../api/http/routes/commands');
  const db = getDb();
  const project = db.prepare('INSERT INTO projects(id,name,repo_path,kind,key) VALUES (?,?,?,?,?)');
  project.run('p', 'Main', main, 'project', 'main');
  db.exec("INSERT INTO tasks(id,project_id,key) VALUES ('t','p','T')");
  db.prepare("INSERT INTO workspaces(id,project_id,task_id,branch,base_branch,path,status) VALUES (?,?,?,'feature','main',?,'ready')")
    .run('w', 'p', 't', work);
  const app = express();
  app.use('/api/projects/:projectId/commands', commandsRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(async () => {
    server.closeAllConnections();
    await new Promise<void>(resolve => server.close(() => resolve()));
    db.close();
  });
  const base = `http://127.0.0.1:${(server.address() as { port: number }).port}/api/projects/p/commands`;
  const request = async (query = '') => {
    const response = await fetch(base + query);
    return { status: response.status, body: await response.json() as { name: string; command: string }[] };
  };
  assert.equal((await request()).body[0].command, 'npm run main');
  assert.equal((await request('?workspace=')).body[0].command, 'npm run main');
  assert.equal((await request('?workspace=w')).body[0].command, 'npm run work');
  assert.equal((await request('?workspace=missing')).status, 404);
  assert.equal((await request('?workspace=w&workspace=w')).status, 400);
});
