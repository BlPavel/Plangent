import type { ContentBlock } from '../../models/acp';
import type { AgentSession, Agent } from '../../models';
import { getAgent } from '../../infrastructure/settings/adapter';
import { createSession, getSession, updateSession } from './sessions/sessions';
import { sendPrompt, startSession, sessionSignals, type SendPromptOptions } from './sessions/host';
import { resolveAgentChoice } from '../settings';
export { resolveAgentChoice } from '../settings';
import { DomainError } from '../../models/domain-error';

export function selectAgent(projectId: string, choices: Parameters<typeof resolveAgentChoice>[1] = {}): Agent | null {
  return getAgent(resolveAgentChoice(projectId, choices).agentId);
}

export function createAgentSession(data: Parameters<typeof createSession>[0] & { mode?: string; config?: Record<string, string> }): AgentSession {
  const { mode, config, ...session } = data;
  return createSession({ ...session, metadata: { ...session.metadata, ...(mode ? { preferredMode: mode } : {}), ...(config ? { preferredConfig: config } : {}) } });
}

/** Delivery errors follow one policy; callers may additionally update their own domain state. */
export function runAgentWork(id: string): Promise<void>;
export function runAgentWork(id: string, content: ContentBlock[], gitForTurn?: boolean, options?: SendPromptOptions): Promise<void>;
export async function runAgentWork(id: string, content?: ContentBlock[], gitForTurn = false, options: SendPromptOptions = {}): Promise<void> {
  try { if (content) await sendPrompt(id, content, gitForTurn, options); else await startSession(id); }
  catch (error) { updateSession(id, { status: 'error', reason: String(error) }); throw error; }
}

export function agentPreferences(mode: unknown, config: unknown): Record<string, unknown> {
  return { ...(typeof mode === 'string' && mode ? { preferredMode: mode } : {}),
    ...(config && typeof config === 'object' ? { preferredConfig: Object.fromEntries(Object.entries(config).map(([key, value]) => [key, String(value)])) } : {}) };
}

export function onAgentEvent(event: string, listener: (id: string, reason: string) => void): () => void {
  sessionSignals.on(event, listener);
  return () => { sessionSignals.off(event, listener); };
}

/** Install before starting a turn. Dispose also cancels its timeout and both listeners. */
export function waitForAgentTurn(id: string, timeoutMs = 120_000) {
  let dispose = () => {};
  const result = new Promise<AgentSession>((resolve, reject) => {
    const done = (sessionId: string) => { if (sessionId === id) { dispose(); resolve(getSession(id)); } };
    const failed = (sessionId: string, reason: string) => { if (sessionId === id) { dispose(); reject(new DomainError(reason)); } };
    const timer = setTimeout(() => { dispose(); reject(new DomainError('Agent turn timed out')); }, timeoutMs);
    sessionSignals.on('turn_end', done);
    sessionSignals.on('error-state', failed);
    dispose = () => { clearTimeout(timer); sessionSignals.off('turn_end', done); sessionSignals.off('error-state', failed); };
  });
  return { result, dispose: () => dispose() };
}

// Completion helpers live in `core/work/completion.ts`. The composition root
// injects them so earlier core modules can keep importing the orchestration
// facade without violating the acyclic module order.
interface WorkCompletion {
  completeAgentWork: (id: string, summary: string, afterWrite?: () => void, options?: { silent?: boolean }) => boolean;
  publishWorkCompletion: (id: string, summary: string) => void;
  markAgentWorkFinished: (id: string, notify?: boolean) => void;
  requestAgentHelp: (id: string, question: string) => void;
}
let completion: WorkCompletion | undefined;

export function configureWorkCompletion(value: WorkCompletion): void {
  completion = value;
}

function requireCompletion(): WorkCompletion {
  if (!completion) throw new Error('Work completion is not configured');
  return completion;
}

export function completeAgentWork(id: string, summary: string, afterWrite?: () => void, options?: { silent?: boolean }): boolean {
  return requireCompletion().completeAgentWork(id, summary, afterWrite, options);
}

export function publishWorkCompletion(id: string, summary: string): void {
  requireCompletion().publishWorkCompletion(id, summary);
}

export function markAgentWorkFinished(id: string, notify = true): void {
  requireCompletion().markAgentWorkFinished(id, notify);
}

export function requestAgentHelp(id: string, question: string): void {
  requireCompletion().requestAgentHelp(id, question);
}
