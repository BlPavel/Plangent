import type { TreeEntry } from '../types'

/** Loaded directory levels remembered across store instances and panel reopenings. */
const levels = new Map<string, Record<string, TreeEntry[]>>()

function cacheKey(projectId: string, workspaceId: string | undefined, includeIgnored: boolean): string {
  return JSON.stringify([projectId, workspaceId ?? null, includeIgnored])
}

export function readTreeCache(projectId: string, workspaceId: string | undefined, includeIgnored: boolean): Record<string, TreeEntry[]> {
  const cached = levels.get(cacheKey(projectId, workspaceId, includeIgnored))
  return cached ? { ...cached } : {}
}

export function writeTreeLevel(projectId: string, workspaceId: string | undefined, includeIgnored: boolean, path: string, entries: TreeEntry[]): void {
  const key = cacheKey(projectId, workspaceId, includeIgnored)
  let cached = levels.get(key)
  if (!cached) levels.set(key, cached = {})
  cached[path] = entries
}
