/**
 * Project launch-command discovery.
 *
 * TODO(rust): This Node implementation is temporary. Move discovery (the
 * providers and mise task scanning below) into the future Rust commands
 * module; the HTTP route and `DiscoveredCommand` contract stay as they are.
 */
import fs from 'node:fs/promises';
import path from 'node:path';
import type { DiscoveredCommand } from '@contracts';
import { rootForWorkspace } from '../workspaces';
import { discoverMise } from './mise';
import {
  discoverCargo,
  discoverComposer,
  discoverDockerCompose,
  discoverDotnet,
  discoverGo,
  discoverJvm,
  discoverJustfile,
  discoverMakefile,
  discoverPackageJson,
  discoverPython,
  discoverRuby,
  discoverTaskfile,
} from './providers';
import type { CommandDraft, DirectoryContext } from './types';
import { commandRank, labelFor } from './util';

export type { DiscoveredCommand };

const MAX_DEPTH = 2;
const MAX_DIRECTORIES = 60;
const MAX_COMMANDS = 120;
const IGNORED_DIRS = new Set([
  'node_modules', 'target', 'dist', 'build', 'out', 'coverage', 'vendor', '.venv', 'venv', 'env',
  '__pycache__', 'tmp', 'temp', 'logs', 'bin', 'obj', 'site-packages', '.next', '.nuxt', '.cache', '.turbo',
]);

const PROVIDERS = [
  discoverPackageJson,
  discoverCargo,
  discoverGo,
  discoverPython,
  discoverMakefile,
  discoverJustfile,
  discoverTaskfile,
  discoverComposer,
  discoverJvm,
  discoverDotnet,
  discoverRuby,
  discoverDockerCompose,
];

interface ScannedDirectory extends DirectoryContext {
  depth: number;
}

function mightHaveMise(ctx: DirectoryContext): boolean {
  return ['mise.toml', '.mise.toml', 'mise.local.toml', '.mise.local.toml', 'mise-tasks', '.mise-tasks', 'mise', '.mise', '.config']
    .some(name => ctx.files.has(name) || ctx.dirs.has(name));
}

async function scanDirectories(root: string): Promise<ScannedDirectory[]> {
  const resolvedRoot = path.resolve(root);
  const result: ScannedDirectory[] = [];
  const queue: { abs: string; rel: string; depth: number }[] = [{ abs: resolvedRoot, rel: '', depth: 0 }];
  while (queue.length && result.length < MAX_DIRECTORIES) {
    const item = queue.shift()!;
    let entries: import('node:fs').Dirent[];
    try {
      entries = await fs.readdir(item.abs, { withFileTypes: true });
    } catch {
      continue;
    }
    const files = new Set<string>();
    const dirs = new Set<string>();
    for (const entry of entries) {
      if (entry.isFile()) files.add(entry.name);
      else if (entry.isDirectory()) dirs.add(entry.name);
    }
    result.push({ root: resolvedRoot, dir: item.abs, rel: item.rel, files, dirs, depth: item.depth });
    if (item.depth >= MAX_DEPTH) continue;
    for (const name of [...dirs].sort()) {
      if (name.startsWith('.') || IGNORED_DIRS.has(name)) continue;
      queue.push({ abs: path.join(item.abs, name), rel: item.rel ? `${item.rel}/${name}` : name, depth: item.depth + 1 });
    }
  }
  return result;
}

function toDiscovered(draft: CommandDraft, ctx: DirectoryContext, id: string): DiscoveredCommand {
  const cwd = draft.cwd ?? (ctx.rel || undefined);
  return {
    id,
    name: labelFor(ctx.rel, draft.name),
    command: draft.command,
    source: draft.provider,
    ...(cwd ? { cwd } : {}),
    ...(draft.description ? { description: draft.description } : {}),
  };
}

/** Discovers launch commands in a project folder (main folder or a task workspace). */
export async function discoverCommands(root: string): Promise<DiscoveredCommand[]> {
  const directories = await scanDirectories(root);
  const commands: DiscoveredCommand[] = [];
  const seen = new Set<string>();
  for (const ctx of directories) {
    const drafts: CommandDraft[] = [];
    if (mightHaveMise(ctx)) drafts.push(...await discoverMise(ctx));
    for (const provider of PROVIDERS) drafts.push(...await provider(ctx));
    const ranked = drafts
      .map((draft, index) => ({ draft, index, rank: commandRank(draft.name, draft.command) }))
      .sort((a, b) => a.rank - b.rank || a.index - b.index)
      .map(item => item.draft);
    for (const draft of ranked) {
      const relative = draft.cwd ?? (ctx.rel || '');
      const id = `${draft.provider}:${relative || '.'}:${draft.key}`;
      if (seen.has(id)) continue;
      seen.add(id);
      commands.push(toDiscovered(draft, ctx, id));
      if (commands.length >= MAX_COMMANDS) return commands;
    }
  }
  return commands;
}

/** Resolves the project's main folder or the requested workspace and discovers commands there. */
export async function discoverProjectCommands(projectId: string, workspaceId: string | null): Promise<DiscoveredCommand[]> {
  const root = rootForWorkspace(projectId, workspaceId);
  return discoverCommands(root);
}
