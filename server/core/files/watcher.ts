import fs from 'node:fs';
import path from 'node:path';
import { gitAdapter, type DiscoveredRepository } from '../../infrastructure/git/adapter';
import { invalidateFileCache } from './mentions';
import { invalidateRepositoryState, watchRepositoryState } from './repository-state';

import type { CodeChangeEvent } from '@contracts';
export type { CodeChangeEvent } from '@contracts';
interface Subscription { workspaceId?: string; projectId: string; notify: (event: CodeChangeEvent) => void }
interface Entry {
  root: string;
  watchers: fs.FSWatcher[];
  subscriptions: Set<Subscription>;
  timer?: NodeJS.Timeout;
  release?: () => void;
  changed: () => void;
  /** Git directory already watched (compared without platform case differences). */
  metadata?: string;
}
const entries = new Map<string, Entry>();
const excluded = new Set(['node_modules', 'dist', 'build', 'out', 'coverage', '.next', '.nuxt', '.venv', 'venv', '__pycache__', 'target']);
const gitMetadataFiles = ['HEAD', 'index', 'packed-refs', 'MERGE_HEAD', 'CHERRY_PICK_HEAD', 'REVERT_HEAD', 'rebase-merge', 'rebase-apply'];
const gitMetadata = new Set(gitMetadataFiles);

export function relevantChange(file: string): boolean {
  const parts = file.replace(/\\/g, '/').split('/');
  if (parts.some(p => excluded.has(p))) return false;
  const git = parts.indexOf('.git');
  return git < 0 || /^(HEAD|index|packed-refs|refs(?:\/|$)|MERGE_HEAD|CHERRY_PICK_HEAD|REVERT_HEAD|rebase-merge|rebase-apply)/.test(parts.slice(git + 1).join('/'));
}

function sameDirectory(left: string, right: string): boolean {
  const normalize = (value: string) => process.platform === 'win32' ? value.toLowerCase() : value;
  return normalize(path.resolve(left)) === normalize(path.resolve(right));
}

function metadataWatched(entry: Entry, directory: string): boolean {
  return !!entry.metadata && sameDirectory(entry.metadata, directory);
}

function watchMetadata(entry: Entry, directory: string): void {
  if (metadataWatched(entry, directory)) return;
  const watcher = fs.watch(directory, { recursive: false }, (_event, file) => {
    // Cached Git snapshots go stale with any event, even ones that do not notify the screen.
    invalidateRepositoryState(entry.root);
    if (!file || gitMetadata.has(file.toString())) entry.changed();
  });
  watcher.on('error', () => { invalidateRepositoryState(entry.root); entry.changed(); });
  entry.watchers.push(watcher);
  entry.metadata = directory;
}

/**
 * Git's directory without running Git: a `.git` folder or the `gitdir:` pointer
 * of a linked worktree. It lets the metadata watcher start together with the
 * subscription, so a change during adapter discovery is not missed.
 */
function localGitDirectory(root: string): string | null {
  const dotGit = path.join(root, '.git');
  try {
    if (fs.statSync(dotGit).isDirectory()) return dotGit;
    const match = /^gitdir:\s*(.+)$/m.exec(fs.readFileSync(dotGit, 'utf8'));
    return match ? path.resolve(root, match[1].trim()) : null;
  } catch {
    return null;
  }
}

/**
 * A worktree keeps HEAD and the index outside its folder, so Git metadata is watched
 * asynchronously; a subscription can be cancelled before discovery finishes.
 * The synchronous working-tree watcher is already installed by then.
 */
async function discoverMetadata(entry: Entry, root: string): Promise<void> {
  let repository: DiscoveredRepository | null;
  try {
    repository = await gitAdapter().repository.discover(root);
  } catch {
    return;
  }
  if (!repository) return;
  // The subscription may be gone, or a new one may own the root, before discovery returned.
  if (entries.get(root) !== entry || !entry.subscriptions.size) return;
  let top: string;
  try { top = fs.realpathSync(repository.root); } catch { return; }
  if (top !== root) return;
  if (process.platform === 'linux' || !repository.gitDir.startsWith(root + path.sep)) {
    if (metadataWatched(entry, repository.gitDir)) return;
    try { watchMetadata(entry, repository.gitDir); } catch { return; }
  }
}

/** One native recursive watcher per root on Windows/macOS, only Git metadata on Linux. */
export function subscribeCode(root: string, projectId: string, notify: Subscription['notify'], workspaceId?: string): () => void {
  root = fs.realpathSync(root);
  let entry = entries.get(root);
  if (!entry) {
    let created!: Entry;
    const changed = () => {
      if (created.timer) clearTimeout(created.timer);
      created.timer = setTimeout(() => {
        invalidateFileCache(root);
        for (const sub of created.subscriptions) sub.notify({ type: 'code:changed', projectId: sub.projectId, ...(sub.workspaceId ? { workspaceId: sub.workspaceId } : {}) });
      }, 500);
    };
    created = { watchers: [], subscriptions: new Set(), changed, root };
    const add = (directory: string, recursive: boolean, filter: (file: string) => boolean) => {
      const watcher = fs.watch(directory, { recursive }, (_event, file) => {
        // Cached Git snapshots go stale with any event, even ones that do not notify the screen.
        invalidateRepositoryState(root);
        if (!file || filter(file.toString())) changed();
      });
      watcher.on('error', () => { invalidateRepositoryState(root); changed(); });
      created.watchers.push(watcher);
    };
    try {
      if (process.platform === 'win32' || process.platform === 'darwin') {
        add(root, true, relevantChange);
        created.release = watchRepositoryState(root);
      }
    } catch {
      // Non-Git Linux projects use manual refresh. Windows/macOS retry on the next subscription.
    }
    // Git metadata outside the working tree (worktrees) is watched at once, so an
    // index change right after subscribing is not lost to asynchronous discovery.
    const local = localGitDirectory(root);
    if (local && (process.platform === 'linux' || !local.startsWith(root + path.sep))) {
      try { watchMetadata(created, local); } catch { /* manual refresh */ }
    }
    entries.set(root, created);
    void discoverMetadata(created, root);
    entry = created;
  }
  const subscription = { projectId, notify, workspaceId };
  entry.subscriptions.add(subscription);
  let stopped = false;
  return () => {
    if (stopped) return;
    stopped = true;
    entry!.subscriptions.delete(subscription);
    if (entry!.subscriptions.size) return;
    if (entry!.timer) clearTimeout(entry!.timer);
    for (const watcher of entry!.watchers) watcher.close();
    entry!.release?.();
    entries.delete(root);
  };
}
