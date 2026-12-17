import type { AgentSession } from '../../../core/agents';
export type ToolEvent = (name: string, payload: Record<string, unknown>) => void;
export interface ToolDefinition {
  description: string;
  fields: Record<string, unknown>;
  roles: Record<string, number>;
  required: string[];
  validateStrings: string[];
  handle(session: AgentSession, args: Record<string, unknown>, emit: ToolEvent, signal?: AbortSignal): Promise<unknown>;
}
export function defineTools<T extends Record<string, { description: string; fields: Record<string, unknown> }>>(
  definitions: T,
  access: Record<keyof T, Pick<ToolDefinition, 'roles' | 'required' | 'validateStrings'>>,
  handler: (name: keyof T, session: AgentSession, args: Record<string, unknown>, emit: ToolEvent, signal?: AbortSignal) => Promise<unknown>,
): Record<keyof T, ToolDefinition> {
  return Object.fromEntries(Object.entries(definitions).map(([name, definition]) => [name, {
    ...definition, ...access[name], handle: (session: AgentSession, args: Record<string, unknown>, emit: ToolEvent, signal?: AbortSignal) => handler(name, session, args, emit, signal),
  }])) as Record<keyof T, ToolDefinition>;
}
