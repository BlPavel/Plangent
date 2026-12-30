import * as repository from '../../../infrastructure/agents/adapter';
import * as chat from '../../../infrastructure/chat/adapter';
import { broadcast } from '../../shared';
import type { AgentSession, SessionEvent } from './types';

export { initSessions, getSession, listSessions, listTaskSessions, history, toolCallPayload } from '../../../infrastructure/agents/adapter';

export type CreateSessionInput = {
  project_id: string | null;
  agent_id: string;
  role: AgentSession['role'];
  policy: AgentSession['policy'];
  task_id?: string | null;
  step_ids?: string[];
  model?: string;
  title?: string;
  metadata?: Record<string, unknown>;
};

export function createSession(data: CreateSessionInput): AgentSession {
  return chat.createSession(data as unknown as Record<string, unknown>);
}

export function updateSession(id: string, data: Partial<AgentSession>, notify = true): AgentSession {
  const patch: Record<string, unknown> = {};
  for (const key of ['title', 'status', 'reason', 'agent_id', 'model', 'policy', 'metadata'] as const) {
    if (Object.prototype.hasOwnProperty.call(data, key) && (data as Record<string, unknown>)[key] !== undefined) {
      patch[key] = (data as Record<string, unknown>)[key];
    }
  }
  if (Object.prototype.hasOwnProperty.call(data, 'acp_session_id')) {
    patch.acp_session_id = data.acp_session_id ?? '';
  }
  return chat.updateSession(id, patch, notify);
}

export function publishSession(session: AgentSession): void {
  broadcast({ type: 'agent_session', session });
}

export function canUpdateAgentTitle(session: Pick<AgentSession, 'role' | 'task_id' | 'metadata'>): boolean {
  return session.role === 'chat' && !session.task_id && !session.metadata.mr_private;
}

export function updateAgentTitle(id: string, title: string | null | undefined): void {
  if (typeof title !== 'string') return;
  chat.updateAgentTitle(id, title);
}

export function addEvent(id: string, type: string, payload: Record<string, unknown>): SessionEvent {
  return repository.addEvent(id, type, payload);
}

export async function deleteSession(id: string): Promise<void> {
  await chat.deleteSession(id);
}
