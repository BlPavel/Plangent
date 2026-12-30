import type { AgentSession } from '../../models';
import {
  prepareBaseTurnContext,
  registerChatContext,
  withSessionBriefing,
} from '../agents';
import { taskReferenceQuery } from '../preparation';

const FEEDBACK_KEYS = ['feedback-extractor', 'feedback-analyzer'] as const;

async function prepareFeedbackTurn(
  session: AgentSession,
  request: Parameters<typeof prepareBaseTurnContext>[1],
) {
  const context = await prepareBaseTurnContext(session, request);
  if (request.for_boot) return context;
  withSessionBriefing(context, session, request);
  context.reference_query_text = taskReferenceQuery(session, request.prompt_text);
  return context;
}

for (const key of FEEDBACK_KEYS) {
  registerChatContext(key, { prepareTurn: prepareFeedbackTurn });
}
