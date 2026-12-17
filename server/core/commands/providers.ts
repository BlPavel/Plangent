import fs from 'node:fs/promises';
import path from 'node:path';
import type { CommandDraft, DirectoryContext } from './types';
import { quoteArg, readJson, readText } from './util';

/**
 * Project launch-command providers.
 *
 * TODO(rust): This is a temporary Node implementation. Move these providers
 * (and mise) to the future Rust commands module later; the `CommandDraft`
 * shape and the `/api/projects/:projectId/commands` contract stay unchanged.
 */

interface PackageJson {
  packageManager?: unknown;
  scripts?: Record<string, unknown>;
}

const LOCKFILE_MANAGERS: [string, string][] = [
  ['pnpm-lock.yaml', 'pnpm'],
  ['yarn.lock', 'yarn'],
  ['bun.lockb', 'bun'],
  ['bun.lock', 'bun'],
  ['package-lock.json', 'npm'],
  ['npm-shrinkwrap.json', 'npm'],
];

async function hasFile(fullPath: string): Promise<boolean> {
  try {
    return (await fs.stat(fullPath)).isFile();
  } catch {
    return false;
  }
}

async function resolvePackageManager(ctx: DirectoryContext, pkg: PackageJson): Promise<string> {
  if (typeof pkg.packageManager === 'string') {
    const name = pkg.packageManager.split('@')[0].trim();
    if (['npm', 'pnpm', 'yarn', 'bun'].includes(name)) return name;
  }
  let current = ctx.dir;
  while (true) {
    for (const [file, manager] of LOCKFILE_MANAGERS) {
      if (await hasFile(path.join(current, file))) return manager;
    }
    const relative = path.relative(ctx.root, path.dirname(current));
    if (current === ctx.root || relative.startsWith('..') || path.isAbsolute(relative)) break;
    current = path.dirname(current);
  }
  return 'npm';
}

export async function discoverPackageJson(ctx: DirectoryContext): Promise<CommandDraft[]> {
  if (!ctx.files.has('package.json')) return [];
  const pkg = await readJson<PackageJson>(path.join(ctx.dir, 'package.json'));
  if (!pkg?.scripts || typeof pkg.scripts !== 'object') return [];
  const manager = await resolvePackageManager(ctx, pkg);
  const drafts: CommandDraft[] = [];
  for (const [script, scriptCommand] of Object.entries(pkg.scripts)) {
    if (typeof scriptCommand !== 'string' || !script.trim()) continue;
    drafts.push({
      key: script,
      provider: 'package.json',
      name: script,
      command: `${manager} run ${quoteArg(script)}`,
      description: scriptCommand.trim().slice(0, 200),
    });
  }
  return drafts;
}

export async function discoverCargo(ctx: DirectoryContext): Promise<CommandDraft[]> {
  if (!ctx.files.has('Cargo.toml')) return [];
  const manifest = await readText(path.join(ctx.dir, 'Cargo.toml'));
  if (manifest === null) return [];
  const packageCrate = /^\s*\[package\]/m.test(manifest);
  const binCrate = /^\s*\[\[bin\]\]/m.test(manifest) || await hasFile(path.join(ctx.dir, 'src', 'main.rs'));
  const drafts: CommandDraft[] = [];
  const add = (key: string, name: string, command: string) => drafts.push({ key, provider: 'Cargo.toml', name, command });
  if (packageCrate || binCrate) add('run', 'cargo run', 'cargo run');
  add('test', 'cargo test', 'cargo test');
  add('build', 'cargo build', 'cargo build');
  return drafts;
}

export async function discoverGo(ctx: DirectoryContext): Promise<CommandDraft[]> {
  if (!ctx.files.has('go.mod')) return [];
  const drafts: CommandDraft[] = [];
  const add = (key: string, name: string, command: string) => drafts.push({ key, provider: 'go.mod', name, command });
  if (ctx.files.has('main.go') || ctx.dirs.has('cmd')) add('run', 'go run', 'go run .');
  add('test', 'go test', 'go test ./...');
  add('build', 'go build', 'go build ./...');
  return drafts;
}

export async function discoverPython(ctx: DirectoryContext): Promise<CommandDraft[]> {
  const manifests = ['pyproject.toml', 'requirements.txt', 'setup.py', 'setup.cfg', 'Pipfile', 'tox.ini', 'pytest.ini'];
  const hasManifest = manifests.some(file => ctx.files.has(file));
  const hasManage = ctx.files.has('manage.py');
  if (!hasManifest && !hasManage && !ctx.files.has('main.py') && !ctx.files.has('app.py')) return [];
  const drafts: CommandDraft[] = [];
  const add = (key: string, provider: string, name: string, command: string, description?: string) => drafts.push({
    key, provider, name, command, ...(description ? { description } : {}),
  });
  if (hasManage) {
    add('manage:runserver', 'manage.py', 'runserver', 'python manage.py runserver', 'python manage.py runserver');
    add('manage:test', 'manage.py', 'test', 'python manage.py test', 'python manage.py test');
  }
  const hasTestsDir = await fs.stat(path.join(ctx.dir, 'tests')).then(stat => stat.isDirectory(), () => false);
  if (hasManifest || hasTestsDir) {
    const testFile = manifests.find(file => ctx.files.has(file)) ?? (hasManage ? 'manage.py' : 'tests');
    add('pytest', testFile, 'pytest', 'pytest');
  }
  for (const entry of ['main.py', 'app.py']) {
    if (ctx.files.has(entry)) add(entry, entry, `python ${entry}`, `python ${entry}`);
  }
  if (ctx.files.has('uv.lock')) {
    const pytest = drafts.find(draft => draft.key === 'pytest');
    if (pytest) {
      pytest.command = 'uv run pytest';
      pytest.provider = 'uv.lock';
    }
  }
  return drafts;
}

function parseMakeTargets(text: string): string[] {
  const targets: string[] = [];
  for (const line of text.split(/\r?\n/)) {
    const match = /^([A-Za-z0-9_][A-Za-z0-9_.-]*)\s*:(?!=)/.exec(line);
    if (!match || match[1] === 'include' || match[1] === 'define' || match[1] === 'endef') continue;
    if (!targets.includes(match[1])) targets.push(match[1]);
    if (targets.length >= 30) break;
  }
  return targets;
}

export async function discoverMakefile(ctx: DirectoryContext): Promise<CommandDraft[]> {
  if (!ctx.files.has('Makefile') && !ctx.files.has('makefile') && !ctx.files.has('GNUmakefile')) return [];
  const file = ['GNUmakefile', 'Makefile', 'makefile'].find(name => ctx.files.has(name))!;
  const text = await readText(path.join(ctx.dir, file));
  if (text === null) return [];
  return parseMakeTargets(text).map(target => ({
    key: target,
    provider: file,
    name: `make ${target}`,
    command: `make ${quoteArg(target)}`,
  }));
}

export async function discoverJustfile(ctx: DirectoryContext): Promise<CommandDraft[]> {
  const file = ['justfile', 'Justfile', '.justfile'].find(name => ctx.files.has(name));
  if (!file) return [];
  const text = await readText(path.join(ctx.dir, file));
  if (text === null) return [];
  const drafts: CommandDraft[] = [];
  for (const line of text.split(/\r?\n/)) {
    const match = /^([A-Za-z_][A-Za-z0-9_-]*)(?:\s+[^:]*)?\s*:(?!=)/.exec(line);
    if (!match || match[1] === 'alias' || match[1] === 'export') continue;
    drafts.push({ key: match[1], provider: file, name: `just ${match[1]}`, command: `just ${quoteArg(match[1])}` });
    if (drafts.length >= 30) break;
  }
  return drafts;
}

export async function discoverTaskfile(ctx: DirectoryContext): Promise<CommandDraft[]> {
  const file = ['Taskfile.yml', 'Taskfile.yaml', 'taskfile.yml', 'taskfile.yaml'].find(name => ctx.files.has(name));
  if (!file) return [];
  const text = await readText(path.join(ctx.dir, file));
  if (text === null) return [];
  const tasks: string[] = [];
  let inTasks = false;
  let indent = 0;
  for (const raw of text.split(/\r?\n/)) {
    if (/^\S/.test(raw)) {
      inTasks = /^tasks\s*:\s*(?:#.*)?$/.test(raw);
      indent = 0;
      continue;
    }
    if (!inTasks) continue;
    const match = /^(\s+)([A-Za-z0-9_.:-]+)\s*:\s*(?:#.*)?$/.exec(raw);
    if (!match) continue;
    if (!indent) indent = match[1].length;
    if (match[1].length === indent && !tasks.includes(match[2])) tasks.push(match[2]);
  }
  return tasks.slice(0, 30).map(name => ({
    key: name,
    provider: file,
    name: `task ${name}`,
    command: `task ${quoteArg(name)}`,
  }));
}

export async function discoverComposer(ctx: DirectoryContext): Promise<CommandDraft[]> {
  if (!ctx.files.has('composer.json')) return [];
  const composer = await readJson<{ scripts?: Record<string, unknown> }>(path.join(ctx.dir, 'composer.json'));
  if (!composer?.scripts || typeof composer.scripts !== 'object') return [];
  const drafts: CommandDraft[] = [];
  for (const script of Object.keys(composer.scripts)) {
    if (!script.trim()) continue;
    drafts.push({
      key: script,
      provider: 'composer.json',
      name: `composer ${script}`,
      command: `composer run ${quoteArg(script)}`,
    });
  }
  return drafts;
}

export async function discoverJvm(ctx: DirectoryContext): Promise<CommandDraft[]> {
  const drafts: CommandDraft[] = [];
  if (ctx.files.has('pom.xml')) {
    const wrapper = process.platform === 'win32' ? 'mvnw.cmd' : './mvnw';
    const mvn = ctx.files.has(process.platform === 'win32' ? 'mvnw.cmd' : 'mvnw') ? wrapper : 'mvn';
    drafts.push(
      { key: 'test', provider: 'pom.xml', name: 'mvn test', command: `${mvn} test` },
      { key: 'package', provider: 'pom.xml', name: 'mvn package', command: `${mvn} package` },
    );
  }
  const gradleFile = ['build.gradle.kts', 'build.gradle', 'settings.gradle.kts', 'settings.gradle'].find(name => ctx.files.has(name));
  if (gradleFile) {
    const winWrapper = ctx.files.has('gradlew.bat') ? 'gradlew.bat' : null;
    const unixWrapper = ctx.files.has('gradlew') ? './gradlew' : null;
    const wrapper = process.platform === 'win32' ? winWrapper : unixWrapper;
    const gradle = wrapper ?? 'gradle';
    drafts.push(
      { key: 'test', provider: gradleFile, name: 'gradle test', command: `${gradle} test` },
      { key: 'build', provider: gradleFile, name: 'gradle build', command: `${gradle} build` },
    );
  }
  return drafts;
}

export async function discoverDotnet(ctx: DirectoryContext): Promise<CommandDraft[]> {
  const sln = [...ctx.files].find(name => name.toLowerCase().endsWith('.sln'));
  const projects = [...ctx.files].filter(name => name.toLowerCase().endsWith('.csproj'));
  if (!sln && !projects.length) return [];
  const provider = sln ?? projects[0];
  const drafts: CommandDraft[] = [
    { key: 'build', provider, name: 'dotnet build', command: 'dotnet build' },
    { key: 'test', provider, name: 'dotnet test', command: 'dotnet test' },
  ];
  let runnable = ctx.files.has('Program.cs');
  if (!runnable) {
    for (const project of projects) {
      const text = await readText(path.join(ctx.dir, project));
      if (text && /<OutputType>\s*(?:Exe|WinExe)\s*<\/OutputType>/i.test(text)) {
        runnable = true;
        break;
      }
    }
  }
  if (runnable) drafts.unshift({ key: 'run', provider, name: 'dotnet run', command: 'dotnet run' });
  return drafts;
}

export async function discoverRuby(ctx: DirectoryContext): Promise<CommandDraft[]> {
  if (!ctx.files.has('Rakefile')) return [];
  const text = await readText(path.join(ctx.dir, 'Rakefile'));
  if (text === null) return [];
  const bundler = ctx.files.has('Gemfile') ? 'bundle exec ' : '';
  const names: string[] = [];
  for (const line of text.split(/\r?\n/)) {
    const match = /^\s*task\s+['"]?([A-Za-z0-9_:-]+)['"]?/.exec(line);
    if (match && !names.includes(match[1])) names.push(match[1]);
    if (names.length >= 30) break;
  }
  return names.map(name => ({
    key: name,
    provider: 'Rakefile',
    name: `rake ${name}`,
    command: `${bundler}rake ${quoteArg(name)}`,
  }));
}

export async function discoverDockerCompose(ctx: DirectoryContext): Promise<CommandDraft[]> {
  const file = ['compose.yaml', 'compose.yml', 'docker-compose.yml', 'docker-compose.yaml'].find(name => ctx.files.has(name));
  if (!file) return [];
  return [
    { key: 'up', provider: file, name: 'docker compose up', command: 'docker compose up' },
    { key: 'down', provider: file, name: 'docker compose down', command: 'docker compose down' },
  ];
}
