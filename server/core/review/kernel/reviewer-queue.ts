import type { CodeReviewerChoice } from '@contracts';
import { getAgent, getSession, updateSession, waitForAgentTurn } from '../../agents';
import { DomainError } from '../../../models/domain-error';
import { onBroadcast } from '../../shared';

/** Validate the whole list before starting the first reviewer. */
export function additionalReviewers(value: unknown): CodeReviewerChoice[] {
  if (value === undefined) return [];
  if (!Array.isArray(value)) throw new DomainError('Invalid additional_reviewers');
  return value.map(choice => {
    if (!choice || typeof choice !== 'object' || Array.isArray(choice)
      || typeof choice.agent_id !== 'string' || !getAgent(choice.agent_id)
      || ['model', 'effort', 'skill_id', 'context'].some(key => choice[key] !== undefined && typeof choice[key] !== 'string')
      || (choice.config !== undefined && (!choice.config || typeof choice.config !== 'object' || Array.isArray(choice.config)
        || Object.values(choice.config).some(item => typeof item !== 'string')))) throw new DomainError('Invalid reviewer');
    const { agent_id, model, effort, skill_id, config, context } = choice;
    return { agent_id, model, effort, skill_id, config, ...(context?.trim() ? { context: context.trim().slice(0, 20000) } : {}) };
  });
}

const queues = new Map<string, () => void>();

export function cancelReviewerQueue(sessionId: string) {
  queues.get(sessionId)?.();
}

/** An accepted batch continues on the server while the reviewer turns finish. */
export function queueReviewers(first: string, choices: CodeReviewerChoice[], start: (choice: CodeReviewerChoice) => Promise<string>,
  completed: (sessionId: string) => boolean, onBatchDone?: (sessionIds: string[], ok: boolean) => void) {
  // Without followers and without an observer a single reviewer needs no background wait.
  if (!choices.length && !onBatchDone) return;
  void (async () => {
    const sessionIds = [first];
    let current = first;
    let ok = true;
    try {
      for (let index = -1; ;) {
        let cancelled = false;
        let finishCancellation = () => {};
        const cancellation = new Promise<void>(resolve => { finishCancellation = resolve; });
        queues.set(current, () => { cancelled = true; finishCancellation(); });
        const turn = ['starting', 'thinking', 'waiting'].includes(getSession(current).status)
          ? waitForAgentTurn(current, 60 * 60 * 1000) : null;
        let broadcastFailure = false;
        let finishBroadcast = () => {};
        const broadcastEnd = new Promise<void>(resolve => { finishBroadcast = resolve; });
        const stopBroadcast = onBroadcast(event => {
          if (event.type !== 'agent_session') return;
          const session = event.session as { id?: string; status?: string } | undefined;
          if (session?.id !== current) return;
          if (session.status === 'error') { broadcastFailure = true; finishBroadcast(); }
          else if (completed(current)) finishBroadcast();
        });
        try {
          let outcome: string;
          if (turn) {
            const result = await Promise.race([
              turn.result.then(() => ({ kind: 'turn' as const }), (error: unknown) => ({ kind: 'turn_error' as const, error })),
              broadcastEnd.then(() => ({ kind: broadcastFailure ? 'broadcast_error' as const : 'broadcast' as const })),
              cancellation.then(() => ({ kind: 'cancelled' as const })),
            ]);
            outcome = result.kind === 'turn_error' || result.kind === 'broadcast_error' ? 'error' : result.kind;
            if (result.kind === 'turn_error') {
              try {
                const session = getSession(current);
                updateSession(current, { metadata: { ...session.metadata, review_queue_error: (result.error as Error)?.message ?? String(result.error) } });
              } catch { /* the session may have been removed */ }
            }
          } else {
            const result = await Promise.race([
              broadcastEnd.then(() => ({ kind: broadcastFailure ? 'broadcast_error' as const : 'broadcast' as const })),
              cancellation.then(() => ({ kind: 'cancelled' as const })),
              new Promise<{ kind: 'check' }>(resolve => setImmediate(() => resolve({ kind: 'check' }))),
            ]);
            outcome = result.kind === 'broadcast_error' ? 'error' : result.kind;
          }
          if (outcome === 'cancelled' || outcome === 'error') { ok = false; break; }
          // The previous transport releases its busy flag after emitting the turn event.
          await new Promise<void>(resolve => setImmediate(resolve));
          if (cancelled || broadcastFailure || !completed(current)) { ok = false; break; }
        } catch (error) {
          try {
            const session = getSession(current);
            updateSession(current, { metadata: { ...session.metadata, review_queue_error: (error as Error).message } });
          } catch { /* the session may have been removed */ }
          ok = false;
          break;
        } finally {
          queues.delete(current);
          turn?.dispose();
          stopBroadcast();
        }
        index += 1;
        if (index >= choices.length) break;
        try {
          const next = await start(choices[index]);
          if (next !== current) { current = next; sessionIds.push(current); }
        } catch (error) {
          try {
            const session = getSession(current);
            updateSession(current, { metadata: { ...session.metadata, review_queue_error: (error as Error).message } });
          } catch { /* the session may have been removed */ }
          ok = false;
          break;
        }
      }
    } catch (error) {
      try {
        const session = getSession(current);
        updateSession(current, { metadata: { ...session.metadata, review_queue_error: (error as Error).message } });
      } catch { /* the session may have been removed */ }
      ok = false;
    } finally {
      try { onBatchDone?.([...sessionIds], ok); } catch { /* consumer errors must not break review delivery */ }
    }
  })();
}
