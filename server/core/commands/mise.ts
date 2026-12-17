import fs from 'node:fs/promises';
import path from 'node:path';
import type { CommandDraft } from './types';
import { isFile } from './util';

/**
 * Discovery of mise (formerly rtx) tasks.
 *
 * TODO(rust): Move launch-command discovery into the future Rust commands
 * module. This Node implementation is temporary; keep its results compatible
 * with the `DiscoveredCommand` contract.
 */

interface MiseTask {
  name: string;
  description?: string;
  hide?: boolean;
}

/** Config files in the same directory, lowest precedence first. */
const CONFIG_FILES = [
  '.config/mise/config.toml',
  '.config/mise/mise.toml',
  '.config/mise.toml',
  '.mise/config.toml',
  'mise/config.toml',
  'mise.toml',
  '.mise.toml',
  'mise.local.toml',
  '.mise.local.toml',
];

/** Directories mise reads file tasks from, in its default order. */
const TASK_DIRS = ['mise-tasks', '.mise-tasks', '.mise/tasks', '.config/mise/tasks', 'mise/tasks'];

const CONF_D_DIRS = ['.config/mise/conf.d', 'mise/conf.d', '.mise/conf.d'];
const WINDOWS_TASK_EXTENSIONS = new Set(['.cmd', '.bat', '.ps1', '.exe', '.com']);
const SCRIPT_EXTENSIONS = new Set([
  '.sh', '.bash', '.zsh', '.fish', '.ksh', '.py', '.js', '.mjs', '.cjs', '.ts', '.mts', '.cts',
  '.rb', '.pl', '.php', '.lua', '.ps1', '.cmd', '.bat', '.exe', '.com', '.go',
]);
const MISE_HEADER = /^\s*(?:#|\/\/|--|::)\s*(?:\[MISE\]|MISE)\s+(.+)$/;

/** Splits a TOML dotted key (`tasks."build:prod"`) into unquoted segments. */
function splitKey(raw: string): string[] {
  const parts: string[] = [];
  let i = 0;
  while (i < raw.length) {
    while (i < raw.length && (raw[i] === ' ' || raw[i] === '\t')) i++;
    if (i >= raw.length) break;
    if (raw[i] === '"' || raw[i] === "'") {
      const quote = raw[i];
      i++;
      let value = '';
      while (i < raw.length) {
        const character = raw[i];
        if (quote === '"' && character === '\\' && i + 1 < raw.length) {
          const next = raw[i + 1];
          value += next === 'n' ? '\n' : next === 't' ? '\t' : next === 'r' ? '\r' : next;
          i += 2;
          continue;
        }
        if (character === quote) {
          i++;
          break;
        }
        value += character;
        i++;
      }
      parts.push(value);
    } else {
      const start = i;
      while (i < raw.length && raw[i] !== '.' && raw[i] !== ' ' && raw[i] !== '\t') i++;
      const value = raw.slice(start, i);
      if (value) parts.push(value);
    }
    while (i < raw.length && (raw[i] === ' ' || raw[i] === '\t')) i++;
    if (raw[i] === '.') i++;
  }
  return parts;
}

/** Removes a TOML comment outside quoted strings. */
function stripComment(value: string): string {
  let quote = '';
  for (let i = 0; i < value.length; i++) {
    const character = value[i];
    if (quote) {
      if (quote === '"' && character === '\\') {
        i++;
        continue;
      }
      if (character === quote) quote = '';
      continue;
    }
    if (character === '"' || character === "'") quote = character;
    else if (character === '#') return value.slice(0, i);
  }
  return value;
}

function parseHeader(line: string): string[] | null {
  const trimmed = line.trimStart();
  if (!trimmed.startsWith('[') || trimmed.startsWith('[[')) return null;
  let quote = '';
  let close = -1;
  for (let i = 1; i < trimmed.length; i++) {
    const character = trimmed[i];
    if (quote) {
      if (quote === '"' && character === '\\') {
        i++;
        continue;
      }
      if (character === quote) quote = '';
      continue;
    }
    if (character === '"' || character === "'") quote = character;
    else if (character === ']') {
      close = i;
      break;
    }
  }
  if (close === -1) return null;
  return splitKey(trimmed.slice(1, close));
}

function splitAssignment(line: string): [string, string] | null {
  let quote = '';
  for (let i = 0; i < line.length; i++) {
    const character = line[i];
    if (quote) {
      if (quote === '"' && character === '\\') {
        i++;
        continue;
      }
      if (character === quote) quote = '';
      continue;
    }
    if (character === '"' || character === "'") quote = character;
    else if (character === '=') {
      return [line.slice(0, i).trim(), stripComment(line.slice(i + 1)).trim()];
    }
  }
  return null;
}

function parseTomlString(raw: string): string | undefined {
  const value = raw.trim();
  if (value.startsWith('"""') || value.startsWith("'''")) {
    const quote = value.slice(0, 3);
    const end = value.indexOf(quote, 3);
    return end === -1 ? undefined : value.slice(3, end).trim();
  }
  if (value.startsWith('"')) {
    let end = 1;
    while (end < value.length) {
      if (value[end] === '\\') {
        end += 2;
        continue;
      }
      if (value[end] === '"') break;
      end++;
    }
    if (end >= value.length) return undefined;
    const literal = value.slice(0, end + 1);
    try {
      return JSON.parse(literal) as string;
    } catch {
      return value.slice(1, end);
    }
  }
  if (value.startsWith("'")) {
    const end = value.indexOf("'", 1);
    return end === -1 ? undefined : value.slice(1, end);
  }
  return undefined;
}

function parseBool(raw: string): boolean | undefined {
  const value = raw.trim();
  if (value === 'true') return true;
  if (value === 'false') return false;
  return undefined;
}

function applyField(task: MiseTask, keys: string[], raw: string): void {
  if (keys.length !== 1) return;
  if (keys[0] === 'description') {
    const description = parseTomlString(raw);
    if (description) task.description = description;
  } else if (keys[0] === 'hide') {
    const hide = parseBool(raw);
    if (hide !== undefined) task.hide = hide;
  }
}

/** Reads `description`/`hide` from an inline table (`{ run = "x", description = "y" }`). */
function applyInlineTable(task: MiseTask, raw: string): void {
  const value = raw.trim();
  if (!value.startsWith('{') || !value.endsWith('}')) return;
  const inner = value.slice(1, -1);
  let quote = '';
  let depth = 0;
  let start = 0;
  const fields: string[] = [];
  for (let i = 0; i < inner.length; i++) {
    const character = inner[i];
    if (quote) {
      if (quote === '"' && character === '\\') {
        i++;
        continue;
      }
      if (character === quote) quote = '';
      continue;
    }
    if (character === '"' || character === "'") quote = character;
    else if (character === '{' || character === '[') depth++;
    else if (character === '}' || character === ']') depth--;
    else if (character === ',' && depth === 0) {
      fields.push(inner.slice(start, i));
      start = i + 1;
    }
  }
  fields.push(inner.slice(start));
  for (const field of fields) {
    const assignment = splitAssignment(field.trim());
    if (!assignment) continue;
    const [key, rawValue] = assignment;
    applyField(task, splitKey(key), rawValue);
  }
}

function parseMiseToml(text: string, mode: 'config' | 'taskFile'): Map<string, MiseTask> {
  const tasks = new Map<string, MiseTask>();
  const ensure = (name: string): MiseTask => {
    let task = tasks.get(name);
    if (!task) {
      task = { name };
      tasks.set(name, task);
    }
    return task;
  };
  let table: string[] = [];
  for (const line of text.replace(/^\uFEFF/, '').split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith('#')) continue;
    const header = parseHeader(line);
    if (header) {
      table = header;
      if (mode === 'config') {
        if (header[0] === 'tasks' && header.length === 2) ensure(header[1]);
      } else if (header.length >= 1) {
        ensure(header[0]);
      }
      continue;
    }
    const assignment = splitAssignment(line);
    if (!assignment) continue;
    const [keyRaw, rawValue] = assignment;
    const keys = splitKey(keyRaw);
    if (!keys.length) continue;
    if (mode === 'config') {
      if (table[0] !== 'tasks') continue;
      if (table.length === 1) {
        const name = keys.join('.');
        if (!name) continue;
        const task = ensure(name);
        if (rawValue.startsWith('{')) applyInlineTable(task, rawValue);
      } else if (table.length === 2) {
        const task = ensure(table[1]);
        applyField(task, keys, rawValue);
      }
    } else if (table.length === 0) {
      const name = keys[0];
      if (!name) continue;
      const task = ensure(name);
      if (rawValue.startsWith('{')) applyInlineTable(task, rawValue);
    } else if (table.length === 1) {
      applyField(ensure(table[0]), keys, rawValue);
    }
  }
  return tasks;
}

function mergeTask(target: Map<string, MiseTask>, source: MiseTask): void {
  const current = target.get(source.name);
  if (!current) {
    target.set(source.name, { ...source });
    return;
  }
  if (source.description !== undefined) current.description = source.description;
  if (source.hide !== undefined) current.hide = source.hide;
}

async function discoverTaskDirectory(
  directory: string,
  relativeParts: string[],
  tasks: Map<string, MiseTask>,
): Promise<void> {
  let entries: import('node:fs').Dirent[];
  try {
    entries = await fs.readdir(directory, { withFileTypes: true });
  } catch {
    return;
  }
  entries.sort((a, b) => a.name.localeCompare(b.name));
  for (const entry of entries) {
    if (entry.name.startsWith('.')) continue;
    const fullPath = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      if (relativeParts.length < 6) await discoverTaskDirectory(fullPath, [...relativeParts, entry.name], tasks);
      continue;
    }
    if (!entry.isFile()) continue;
    if (entry.name.toLowerCase().endsWith('.toml')) {
      const text = await fs.readFile(fullPath, 'utf8').catch(() => null);
      if (text === null) continue;
      for (const task of parseMiseToml(text, 'taskFile').values()) mergeTask(tasks, task);
      continue;
    }
    const fileTask = await readFileTask(fullPath, [...relativeParts, entry.name]);
    if (fileTask) mergeTask(tasks, fileTask);
  }
}

async function readFileTask(fullPath: string, relativeParts: string[]): Promise<MiseTask | null> {
  let head: Buffer;
  let executable = false;
  try {
    const handle = await fs.open(fullPath, 'r');
    try {
      head = Buffer.alloc(8192);
      const { bytesRead } = await handle.read(head, 0, head.length, 0);
      head = head.subarray(0, bytesRead);
      if (process.platform !== 'win32') {
        const stat = await handle.stat();
        executable = (stat.mode & 0o111) !== 0;
      }
    } finally {
      await handle.close();
    }
  } catch {
    return null;
  }
  const text = head.toString('utf8');
  const extension = path.extname(relativeParts[relativeParts.length - 1]).toLowerCase();
  const isWindowsTask = process.platform === 'win32' && (WINDOWS_TASK_EXTENSIONS.has(extension) || text.startsWith('#!'));
  if (process.platform === 'win32' ? !isWindowsTask : !executable) return null;

  const parts = [...relativeParts];
  let filename = parts.pop()!;
  if (SCRIPT_EXTENSIONS.has(path.extname(filename).toLowerCase())) filename = filename.slice(0, -path.extname(filename).length);
  if (filename === '_default') {
    const parent = parts.pop();
    if (!parent) return null;
    filename = parent;
  }
  const name = [...parts, filename].join(':');
  const task: MiseTask = { name };
  for (const line of text.split(/\r?\n/)) {
    const match = MISE_HEADER.exec(line);
    if (!match) continue;
    const assignment = splitAssignment(match[1]);
    if (!assignment) continue;
    applyField(task, splitKey(assignment[0]), assignment[1]);
  }
  return task;
}

async function collectConfigTasks(dir: string, tasks: Map<string, MiseTask>): Promise<void> {
  const parseFile = async (relative: string) => {
    if (!(await isFile(path.join(dir, relative)))) return;
    const text = await fs.readFile(path.join(dir, relative), 'utf8').catch(() => null);
    if (text === null) return;
    for (const task of parseMiseToml(text, 'config').values()) mergeTask(tasks, task);
  };
  for (const confDir of CONF_D_DIRS) {
    const entries = await fs.readdir(path.join(dir, confDir), { withFileTypes: true }).catch(() => []);
    const names = entries
      .filter(entry => entry.isFile() && entry.name.endsWith('.toml') && !entry.name.startsWith('.'))
      .map(entry => entry.name)
      .sort();
    for (const name of names) await parseFile(path.posix.join(confDir, name));
  }
  for (const relative of CONFIG_FILES) await parseFile(relative);
}

/** Discovers `mise run <task>` entries in one scanned project directory. */
export async function discoverMise(ctx: { dir: string; rel: string }): Promise<CommandDraft[]> {
  const tasks = new Map<string, MiseTask>();
  for (const taskDir of TASK_DIRS) {
    const directory = path.join(ctx.dir, taskDir);
    if (await fs.stat(directory).then(stat => stat.isDirectory(), () => false)) {
      await discoverTaskDirectory(directory, [], tasks);
    }
  }
  await collectConfigTasks(ctx.dir, tasks);
  const drafts: CommandDraft[] = [];
  for (const task of tasks.values()) {
    if (task.hide || !task.name.trim()) continue;
    drafts.push({
      key: task.name,
      provider: 'mise',
      name: task.name,
      command: `mise run ${quoteTaskName(task.name)}`,
      ...(task.description ? { description: task.description } : {}),
    });
  }
  return drafts;
}

function quoteTaskName(name: string): string {
  return /^[A-Za-z0-9_./:@%+=,-]+$/.test(name) ? name : JSON.stringify(name);
}
