/**
 * Connection of the native Assistant addon to the Node server.
 *
 * `NativeAssistant` owns the `plangent-assistant` facade over the shared
 * runtime. This adapter is the only caller of that class: it converts JSON
 * wire arguments, restores typed errors with their stable code and status, and
 * installs the Node MCP configuration callback used by the Assistant chat
 * context.
 */
import type {
  AgentSession,
  AssistantSessionCreateBody,
  SettingsProposal,
  SettingsProposalScope,
} from '@contracts';
import { ensureNativeRuntime } from '../native/runtime';
import { loadNativeAddon } from '../native/addon';
import type { NativeAssistant, NativeCallResult, NativeError } from '../native/addon';

export interface HelpTopicSummary {
  slug: string;
  title: string;
  summary: string;
  keywords: string[];
}

export interface HelpTopicDocument extends HelpTopicSummary {
  content: string;
}

export interface AssistantMcpConfigOptions {
  mcpConfig?: (session: AgentSession, http: boolean) => unknown[];
}

export interface CreateSettingsProposalInput {
  scope: SettingsProposalScope;
  target_id?: string | null;
  explanation?: string;
  operations: unknown[];
}

let instance: NativeAssistant | undefined;

function native(): NativeAssistant {
  instance ??= new (loadNativeAddon().NativeAssistant)();
  return instance;
}

function assistantRuntime(): NativeAssistant {
  ensureNativeRuntime();
  return native();
}

function payload(value: unknown): string {
  return JSON.stringify(value === undefined ? null : value);
}

function restoreError(failure: NativeError | null | undefined): Error {
  const error: NativeError = failure ?? {
    code: 'internal',
    message: 'Assistant operation failed',
    status: 500,
  };
  return Object.assign(new Error(error.message), {
    code: error.code,
    status: error.status,
  });
}

function decode<T>(result: NativeCallResult): T {
  if (!result.ok) throw restoreError(result.error);
  return (result.json ? JSON.parse(result.json) : null) as T;
}

/** Installs the session-scoped MCP configuration provider callback. */
export function configure(options: AssistantMcpConfigOptions): void {
  if (!options.mcpConfig) return;
  const provided = options.mcpConfig;
  decode<null>(native().configure({
    mcpConfig: payloadJson => {
      try {
        const { session, http } = JSON.parse(payloadJson) as {
          session: AgentSession;
          http: boolean;
        };
        return JSON.stringify(provided(session, !!http) ?? []);
      } catch {
        return '[]';
      }
    },
  }));
}

export function listSessions(): AgentSession[] {
  return decode<AgentSession[]>(assistantRuntime().listSessions());
}

export function createSession(input: AssistantSessionCreateBody): AgentSession {
  return decode<AgentSession>(assistantRuntime().createSession(payload(input)));
}

export function listHelpTopics(): HelpTopicSummary[] {
  return decode<HelpTopicSummary[]>(assistantRuntime().listHelpTopics());
}

export function readHelpTopic(topic: string): HelpTopicDocument {
  return decode<HelpTopicDocument>(assistantRuntime().readHelpTopic(topic));
}

export function getOverview(): Record<string, unknown> {
  return decode<Record<string, unknown>>(assistantRuntime().getOverview());
}

export function getTargetSettings(
  scope: SettingsProposalScope,
  targetId?: string | null,
): Record<string, unknown> {
  return decode<Record<string, unknown>>(
    assistantRuntime().getTargetSettings(scope, targetId ?? null),
  );
}

export function listProposals(sessionId?: string | null): SettingsProposal[] {
  return decode<SettingsProposal[]>(assistantRuntime().listProposals(sessionId ?? null));
}

export function createProposal(
  sessionId: string,
  input: CreateSettingsProposalInput,
): SettingsProposal {
  return decode<SettingsProposal>(
    assistantRuntime().createProposal(sessionId, payload(input)),
  );
}

export function rejectProposal(id: string): SettingsProposal {
  return decode<SettingsProposal>(assistantRuntime().rejectProposal(id));
}
