import type { GitChange } from '@contracts';
import fs from 'node:fs';
import { gitAdapter, isNotRepository, toGitChanges } from '../../infrastructure/git/adapter';

// Snapshots of the working-tree changes shared by the Code screen's reads (changes, stats,
// tree statuses). They use the changes-only Git read so a tree level does not wait for branch
// and upstream queries while an agent edits files.
// Only roots whose whole working tree is watched keep them between requests: any file system
// event drops the snapshot, so a read never sees a state older than the last change the watcher
// reported. Elsewhere every read asks Git again.
interface Snapshot { changes?: Promise<GitChange[]> }
const snapshots = new Map<string, Snapshot>();
const watched = new Map<string, number>();

// The watcher keys roots by their real path; requests may name the same folder differently.
function key(root: string): string {
  try { return fs.realpathSync(root); } catch { return root; }
}

/** Called by the recursive watcher of a root (a real path); the returned function releases it. */
export function watchRepositoryState(root: string): () => void {
  watched.set(root, (watched.get(root) ?? 0) + 1);
  let released = false;
  return () => {
    if (released) return;
    released = true;
    const count = (watched.get(root) ?? 1) - 1;
    if (count > 0) watched.set(root, count);
    else { watched.delete(root); snapshots.delete(root); }
  };
}

export function invalidateRepositoryState(root: string): void { snapshots.delete(root); }

/** Working tree changes in the shape contract handlers already use. */
export function viewedChanges(root: string): Promise<GitChange[]> {
  const load = async () => {
    // A missing folder has no changes, like a folder outside Git.
    if (!fs.existsSync(root)) return [];
    try {
      return toGitChanges(await gitAdapter().repository.changes(root));
    } catch (error) {
      if (isNotRepository(error)) return [];
      throw error;
    }
  };
  if (!watched.size) return load();
  const id = key(root);
  if (!watched.has(id)) return load();
  let snapshot = snapshots.get(id);
  if (!snapshot) snapshots.set(id, snapshot = {});
  const hit = snapshot.changes;
  if (hit) return hit;
  const value = load();
  const current = snapshot;
  current.changes = value;
  // A failed read is not remembered.
  value.catch(() => { if (current.changes === value) delete current.changes; });
  return value;
}
