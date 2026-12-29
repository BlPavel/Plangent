import * as repository from '../../../infrastructure/agents/adapter';
import { broadcast } from '../../shared';
import { getAgent } from '../../settings';
import type { AgentSession, SessionEvent } from './types';

export { initSessions, getSession, listSessions, listTaskSessions, history, toolCallPayload } from '../../../infrastructure/agents/adapter';

export type CreateSessionInput = {
  project_id: string;
  agent_id: string;
  role: AgentSession['role'];
  policy: AgentSession['policy'];
  task_id?: string | null;
  step_ids?: string[];
  model?: string;
  title?: string;
  metadata?: Record<string, unknown>;
};

const READ_ONLY_ROLES: ReadonlySet<string> = new Set([
  'librarian',
  'committer',
  'plan-reviewer',
  'task-reviewer',
  'feedback-extractor',
  'feedback-analyzer',
]);

export function createSession(data: CreateSessionInput): AgentSession {
  if (!getAgent(data.agent_id)) throw new Error('Агент удалён или не найден. Выберите другого агента.');
  if (READ_ONLY_ROLES.has(data.role)) data = { ...data, policy: 'read-only' };
  const session = repository.createSession(data as unknown as Record<string, unknown>);
  broadcast({ type: 'agent_session', session });
  return session;
}

export function updateSession(id: string, data: Partial<AgentSession>, notify = true): AgentSession {
  const current = repository.getSession(id);
  if (data.policy && data.policy !== 'read-only'
    && (READ_ONLY_ROLES.has(current.role) || current.metadata.mr_private)) {
    throw new Error('Librarian sessions are read-only');
  }
  const patch: Record<string, unknown> = {};
  for (const key of ['title', 'status', 'reason', 'agent_id', 'model', 'acp_session_id', 'policy', 'metadata'] as const) {
    if (Object.prototype.hasOwnProperty.call(data, key)) patch[key] = (data as Record<string, unknown>)[key];
  }
  return repository.updateSession(id, patch, notify);
}

export function publishSession(session: AgentSession): void {
  broadcast({ type: 'agent_session', session });
}

export function canUpdateAgentTitle(session: Pick<AgentSession, 'role' | 'task_id' | 'metadata'>): boolean {
  return session.role === 'chat' && !session.task_id && !session.metadata.mr_private;
}

export function updateAgentTitle(id: string, title: string | null | undefined): void {
  if (typeof title !== 'string') return;
  const normalized = title.replace(/\s+/g, ' ').trim().slice(0, 120);
  // Some adapters first echo the hidden repository instruction as a provisional title.
  if (!normalized || /^do not commit\b/i.test(normalized)) return;
  const session = repository.getSession(id);
  if (!canUpdateAgentTitle(session)
      || session.metadata.titleSource === 'manual' || session.metadata.titleSource === 'custom'
      || session.title === normalized) return;
  updateSession(id, { title: normalized, metadata: { ...session.metadata, titleSource: 'agent' } });
}

export function addEvent(id: string, type: string, payload: Record<string, unknown>): SessionEvent {
  return repository.addEvent(id, type, payload);
}

export async function deleteSession(id: string): Promise<void> {
  const session = repository.listSessions().find(s => s.id === id);
  await repository.deleteSession(id);
  broadcast({ type: 'agent_session_deleted', sessionId: id, taskId: session?.task_id, projectId: session?.project_id });
}
