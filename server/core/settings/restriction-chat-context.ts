import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { AgentSession } from '../../models';
import type {
  DynamicTurnContextWire,
  TurnContextRequestWire,
} from '../../infrastructure/chat/adapter';
import { isGlobalRestrictionChat, isRestrictionChat } from './restriction-proposals';

interface BaseTurnOptions {
  cwd?: string;
  extraEnv?: Record<string, string>;
  noScope?: boolean;
}

export interface RestrictionChatContextHelpers {
  prepareBaseTurnContext(
    session: AgentSession,
    request: TurnContextRequestWire,
    options?: BaseTurnOptions,
  ): Promise<DynamicTurnContextWire>;
  appendSystemBlock(context: DynamicTurnContextWire, text: string): DynamicTurnContextWire;
  withSessionBriefing(
    context: DynamicTurnContextWire,
    session: AgentSession,
    request: TurnContextRequestWire,
    preferredBriefing?: string,
  ): DynamicTurnContextWire;
  taskReferenceQuery(session: AgentSession, promptText: string): string;
}

let globalRestrictionRoot: Promise<string> | undefined;

async function globalRestrictionDirectory(): Promise<string> {
  globalRestrictionRoot ??= fs.promises.mkdtemp(path.join(os.tmpdir(), 'plangent-restrictions-')).catch(error => {
    globalRestrictionRoot = undefined;
    throw error;
  });
  return globalRestrictionRoot;
}

export async function cleanupRestrictionChatDirectory(): Promise<void> {
  const root = await globalRestrictionRoot?.catch(() => undefined);
  globalRestrictionRoot = undefined;
  if (root) await fs.promises.rmdir(root).catch(() => {});
}

/** Domain-owned `restriction-librarian` turn handler. */
export function createRestrictionChatContext(helpers: RestrictionChatContextHelpers) {
  return {
    prepareTurn: async (session: AgentSession, request: TurnContextRequestWire): Promise<DynamicTurnContextWire> => {
      const restrictions = isRestrictionChat(session);
      const globalRestrictions = isGlobalRestrictionChat(session);
      const context = await helpers.prepareBaseTurnContext(
        session,
        request,
        globalRestrictions
          ? { cwd: await globalRestrictionDirectory(), extraEnv: {}, noScope: true }
          : {},
      );
      if (request.for_boot) return context;
      const roleBriefing = restrictions
        ? 'Help the developer draft agent restrictions. Call propose_restriction_rule once per distinct rule. Explain what the pattern matches and clarify ambiguous scope. Use substring or regex for command text, glob for file paths, ask for confirmation and deny for a block. Drafts require the developer to apply them in the UI.'
        : '';
      helpers.withSessionBriefing(context, session, request, roleBriefing);
      const sectionBriefing = restrictions
        ? globalRestrictions
          ? 'Draft global rules using the conversation only. This chat has no project files or shell access.'
          : 'Use read-only project context when it helps identify real paths and commands. Never run the operations the developer wants to restrict.'
        : '';
      helpers.appendSystemBlock(context, sectionBriefing);
      context.reference_query_text = globalRestrictions
        ? ''
        : helpers.taskReferenceQuery(session, request.prompt_text);
      return context;
    },
  };
}
