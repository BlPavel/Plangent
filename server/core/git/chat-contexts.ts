import type { AgentSession } from '../../models';
import {
  prepareBaseTurnContext,
  registerChatContext,
  withSessionBriefing,
} from '../agents';

export type TaskReferenceQuery = (session: AgentSession, promptText: string) => string;

let taskReferenceQuery: TaskReferenceQuery = (_session, promptText) => promptText;

const GIT_KEYS = ['committer', 'conflict-resolver'] as const;

async function prepareGitTurn(
  session: AgentSession,
  request: Parameters<typeof prepareBaseTurnContext>[1],
) {
  const context = await prepareBaseTurnContext(session, request);
  if (request.for_boot) return context;
  withSessionBriefing(context, session, request);
  context.reference_query_text = taskReferenceQuery(session, request.prompt_text);
  return context;
}

for (const key of GIT_KEYS) {
  registerChatContext(key, { prepareTurn: prepareGitTurn });
}

/** Installs the task reference-query helper owned by preparation/tasks. */
export function configureGitChatContexts(options: { taskReferenceQuery?: TaskReferenceQuery } = {}): void {
  if (options.taskReferenceQuery) taskReferenceQuery = options.taskReferenceQuery;
}
