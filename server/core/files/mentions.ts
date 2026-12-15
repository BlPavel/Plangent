import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { filesAdapter } from '../../infrastructure/files/adapter';

/** Drops the cached file index of a root. */
export function invalidateFileCache(root: string): void {
  filesAdapter.invalidatePathCache(root);
}

/** Files plus their parent directories (directories end with `/`), ranked by the native path search. */
export async function searchFiles(root: string, query: string, limit = 50): Promise<{ path: string; dir: boolean; uri: string }[]> {
  const matches = await filesAdapter.findPaths(root, { query, limit });
  return matches.map(match => ({
    path: match.path,
    dir: match.dir,
    uri: pathToFileURL(path.join(root, match.path)).href,
  }));
}

/** Validate lexical containment and existing ancestors, including symbolic links. */
export { resolveProjectPath } from './paths';
