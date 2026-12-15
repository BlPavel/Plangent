import type { CodeFile, TreeEntry } from '@contracts';
export type { CodeFile, TreeEntry } from '@contracts';
import type { GitChange } from '@contracts';
import path from 'node:path';
import { filesAdapter } from '../../infrastructure/files/adapter';
import { viewedChanges } from './repository-state';

export const MAX_FILE_SIZE = 1024 * 1024;


export { codePath } from './paths';
import { codePath } from './paths';

export const imageTypes: Record<string, string> = {
  '.png': 'image/png', '.jpg': 'image/jpeg', '.jpeg': 'image/jpeg',
  '.svg': 'image/svg+xml', '.gif': 'image/gif', '.webp': 'image/webp',
};


/** Bounded read, even if the file grows after stat. */
export async function readBytes(root: string, file: string): Promise<{ size: number; bytes?: Buffer }> {
  codePath(root, file);
  const read = await filesAdapter.readBytes(root, file, MAX_FILE_SIZE);
  return read.bytes === undefined ? { size: read.size } : { size: read.size, bytes: read.bytes };
}

export function isBinary(bytes: Buffer): boolean {
  return filesAdapter.isBinary(bytes);
}

export async function readCodeFile(root: string, file: string): Promise<CodeFile> {
  codePath(root, file);
  return filesAdapter.readFile(root, file);
}

/** Flat list of working tree files as POSIX paths. */
export async function listProjectFiles(root: string, includeIgnored = false): Promise<string[]> {
  return filesAdapter.listFiles(root, { includeIgnored });
}

/** Only the requested directory is returned; children are loaded on expansion. */
export async function fileTree(root: string, directory = '', includeIgnored = false): Promise<TreeEntry[]> {
  const full = codePath(root, directory, true);
  const dir = path.relative(codePath(root, '', true), full).replace(/\\/g, '/');
  const [entries, changes] = await Promise.all([
    filesAdapter.listDirectory(root, { directory, includeIgnored }),
    viewedChanges(root),
  ]);
  // Changes of this level by entry name: a file's own status, a folder's count of changed files inside.
  const prefix = dir ? dir + '/' : '';
  const affected = new Map<string, GitChange[]>();
  for (const change of changes) {
    if (!change.path.startsWith(prefix)) continue;
    const slash = change.path.indexOf('/', prefix.length);
    const name = change.path.slice(prefix.length, slash < 0 ? undefined : slash);
    const list = affected.get(name);
    if (list) list.push(change); else affected.set(name, [change]);
  }
  const result: TreeEntry[] = [];
  for (const entry of entries) {
    const rel = entry.path;
    const directoryEntry = entry.directory;
    const group = affected.get(entry.name) ?? [];
    const own = directoryEntry ? group : group.filter(c => c.path === rel);
    result.push({ name: entry.name, path: rel, directory: directoryEntry, ignored: entry.ignored,
      changes: own.length, status: directoryEntry ? undefined : own[0]?.status });
  }
  return result;
}
