import type { AgentSession } from '../../../models';

export const COMPLETED_WORK_IDLE_MS = 60_000;
export const CHAT_IDLE_MS = 5 * 60_000;
const shortLivedRoles = new Set<AgentSession['role']>(['executor', 'task-reviewer', 'plan-reviewer', 'queue-orchestrator', 'feedback-extractor']);

export interface SessionIdlePolicyPayload {
  idle_timeout_ms: number;
  work_finished_idle_timeout_ms: number;
}

/** Host-computed idle timeouts passed to the role-independent Rust runtime. */
export function sessionIdlePolicy(session: Pick<AgentSession, 'role'>): SessionIdlePolicyPayload {
  return {
    idle_timeout_ms: CHAT_IDLE_MS,
    work_finished_idle_timeout_ms: shortLivedRoles.has(session.role) ? COMPLETED_WORK_IDLE_MS : CHAT_IDLE_MS,
  };
}

export function idleTimeout(session: Pick<AgentSession, 'role' | 'metadata'>): number {
  return shortLivedRoles.has(session.role) && typeof session.metadata.workFinishedAt === 'number'
    ? COMPLETED_WORK_IDLE_MS : CHAT_IDLE_MS;
}

export function idleDeadline(session: Pick<AgentSession, 'role' | 'metadata'>, idleSince: number): number {
  const finished = typeof session.metadata.workFinishedAt === 'number' ? session.metadata.workFinishedAt : 0;
  return Math.max(idleSince, finished) + idleTimeout(session);
}
