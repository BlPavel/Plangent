import fs from 'node:fs';
import path from 'node:path';
import { filesAdapter } from '../../infrastructure/files/adapter';
import { invalidateRepositoryState, watchRepositoryState } from './repository-state';

import type { CodeChangeEvent } from '@contracts';
export type { CodeChangeEvent } from '@contracts';
interface Subscription { workspaceId?: string; projectId: string; notify: (event: CodeChangeEvent) => void }

const activeWatchers = new Map<string, Set<() => void>>();
const rootChangeListeners = new Set<(root: string) => void | Promise<void>>();
const rootChangeTimers = new Map<string, ReturnType<typeof setTimeout>>();
const ROOT_CHANGE_DEBOUNCE_MS = 1000;

/** Receives debounced working-tree changes of roots watched through subscribeCode. */
export function onRootChanged(listener: (root: string) => void | Promise<void>): () => void {
  rootChangeListeners.add(listener);
  return () => { rootChangeListeners.delete(listener); };
}

function scheduleRootChange(key: string, root: string): void {
  if (!rootChangeListeners.size) return;
  const existing = rootChangeTimers.get(key);
  if (existing) clearTimeout(existing);
  const timer = setTimeout(() => {
    rootChangeTimers.delete(key);
    if (!activeWatchers.get(key)?.size) return;
    for (const listener of [...rootChangeListeners]) {
      try {
        const result = listener(root);
        if (result && typeof (result as Promise<void>).catch === 'function') void (result as Promise<void>).catch(() => {});
      } catch { /* stale refresh must not break file watchers */ }
    }
  }, ROOT_CHANGE_DEBOUNCE_MS);
  timer.unref?.();
  rootChangeTimers.set(key, timer);
}

function watchKey(root: string): string {
  let resolved = path.resolve(root);
  try { resolved = fs.realpathSync(resolved); } catch { /* folder may already be gone */ }
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
}

export function relevantChange(file: string): boolean {
  return filesAdapter.relevantChange(file);
}

/** Watches a working tree through the native files adapter and routes events to the subscription. */
export function subscribeCode(root: string, projectId: string, notify: Subscription['notify'], workspaceId?: string): () => void {
  const registration = filesAdapter.watch(root);
  const canonicalRoot = registration.root;
  const key = watchKey(canonicalRoot);
  const release = registration.recursive ? watchRepositoryState(canonicalRoot) : undefined;
  const unsubscribe = filesAdapter.subscribeWatchEvents(canonicalRoot, event => {
    // Cached Git snapshots go stale with any event, even ones that do not notify the screen.
    if (event.kind === 'invalidated') {
      invalidateRepositoryState(canonicalRoot);
      return;
    }
    scheduleRootChange(key, canonicalRoot);
    notify({ type: 'code:changed', projectId, ...(workspaceId ? { workspaceId } : {}) });
  });
  let stopped = false;
  const stop = () => {
    if (stopped) return;
    stopped = true;
    const set = activeWatchers.get(key);
    set?.delete(stop);
    if (set && !set.size) {
      activeWatchers.delete(key);
      const timer = rootChangeTimers.get(key);
      if (timer) {
        clearTimeout(timer);
        rootChangeTimers.delete(key);
      }
    }
    unsubscribe();
    filesAdapter.unwatch(registration.id);
    release?.();
  };
  let set = activeWatchers.get(key);
  if (!set) { set = new Set(); activeWatchers.set(key, set); }
  set.add(stop);
  return stop;
}

/** Stops every active watcher on a root so Windows can delete its folder without EBUSY. */
export function unwatchRoot(root: string): void {
  const keys = new Set([watchKey(root), process.platform === 'win32' ? path.resolve(root).toLowerCase() : path.resolve(root)]);
  for (const key of keys) {
    const set = activeWatchers.get(key);
    if (!set) continue;
    for (const stop of [...set]) stop();
  }
  filesAdapter.invalidatePathCache(root);
}

/** Closes every active working tree watcher of the process. */
export function shutdownFiles(): void {
  activeWatchers.clear();
  for (const timer of rootChangeTimers.values()) clearTimeout(timer);
  rootChangeTimers.clear();
  filesAdapter.shutdown();
}
