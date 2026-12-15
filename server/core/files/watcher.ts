import { filesAdapter } from '../../infrastructure/files/adapter';
import { invalidateRepositoryState, watchRepositoryState } from './repository-state';

import type { CodeChangeEvent } from '@contracts';
export type { CodeChangeEvent } from '@contracts';
interface Subscription { workspaceId?: string; projectId: string; notify: (event: CodeChangeEvent) => void }

export function relevantChange(file: string): boolean {
  return filesAdapter.relevantChange(file);
}

/** Watches a working tree through the native files adapter and routes events to the subscription. */
export function subscribeCode(root: string, projectId: string, notify: Subscription['notify'], workspaceId?: string): () => void {
  const registration = filesAdapter.watch(root);
  const canonicalRoot = registration.root;
  const release = registration.recursive ? watchRepositoryState(canonicalRoot) : undefined;
  const unsubscribe = filesAdapter.subscribeWatchEvents(canonicalRoot, event => {
    // Cached Git snapshots go stale with any event, even ones that do not notify the screen.
    if (event.kind === 'invalidated') {
      invalidateRepositoryState(canonicalRoot);
      return;
    }
    notify({ type: 'code:changed', projectId, ...(workspaceId ? { workspaceId } : {}) });
  });
  let stopped = false;
  return () => {
    if (stopped) return;
    stopped = true;
    unsubscribe();
    filesAdapter.unwatch(registration.id);
    release?.();
  };
}

/** Closes every active working tree watcher of the process. */
export function shutdownFiles(): void {
  filesAdapter.shutdown();
}
