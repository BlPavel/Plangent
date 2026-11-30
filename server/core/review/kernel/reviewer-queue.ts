import type { CodeReviewerChoice } from '@contracts';
import { getAgent, getSession, updateSession, waitForAgentTurn } from '../../agents';
import { DomainError } from '../../../models/domain-error';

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
  completed: (sessionId: string) => boolean) {
  if (!choices.length) return;
  void (async () => {
    let current = first;
    try {
      for (const choice of choices) {
        let cancelled = false;
        const reading = ['starting', 'thinking', 'waiting'].includes(getSession(current).status);
        const turn = reading ? waitForAgentTurn(current, 60 * 60 * 1000) : null;
        let finishCancellation = () => {};
        const cancellation = new Promise<void>(resolve => { finishCancellation = resolve; });
        queues.set(current, () => { cancelled = true; finishCancellation(); });
        try {
          if (turn) await Promise.race([turn.result, cancellation]);
          // The previous transport releases its busy flag after emitting the turn event.
          await new Promise<void>(resolve => setImmediate(resolve));
          if (cancelled || !completed(current)) return;
        } finally {
          queues.delete(current);
          turn?.dispose();
        }
        current = await start(choice);
      }
    } catch (error) {
      const session = getSession(current);
      updateSession(current, { metadata: { ...session.metadata, review_queue_error: (error as Error).message } });
    }
  })();
}
