import { getSession, publishSession, sessionSignals, updateSession } from '../agents';

export function completeAgentWork(id: string, summary: string, afterWrite?: () => void, options?: { silent?: boolean }): boolean {
  const session = getSession(id);
  if (session.status === 'complete' || session.metadata.step_completed
    || session.role === 'errand' && (session.metadata.work_done || session.metadata.auto_review_turn)) return false;
  const notify = !options?.silent;
  // Errands commit completion only after a successful turn; interrupted completion can be retried.
  // The completion flag, status and finished timestamp are written together so a failed write never
  // leaves an executor marked `step_completed` while its status is still retryable.
  const metadata = {
    ...session.metadata,
    ...(session.role === 'executor' ? { step_completed: true } : {}),
    workFinishedAt: Date.now(),
  };
  updateSession(id, { status: 'complete', reason: summary, metadata }, notify);
  afterWrite?.();
  if (notify) sessionSignals.emit('complete', id, summary);
  return true;
}

/** Publish a silently committed completion (used after the surrounding transaction succeeds). */
export function publishWorkCompletion(id: string, summary: string): void {
  publishSession(getSession(id));
  sessionSignals.emit('complete', id, summary);
}

/** The owner has saved the result; let the agent finish its current turn before reclaiming its process. */
export function markAgentWorkFinished(id: string, notify = true): void {
  const session = getSession(id);
  updateSession(id, { metadata: { ...session.metadata, workFinishedAt: Date.now() } }, notify);
}

export function requestAgentHelp(id: string, question: string): void {
  updateSession(id, { status: 'waiting', reason: question });
  sessionSignals.emit('help', id, question);
}
