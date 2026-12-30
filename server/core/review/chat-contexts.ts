import type { AgentSession } from '../../models';
import {
  buildCodeFixerBriefing,
  prepareBaseTurnContext,
  registerChatContext,
  withSessionBriefing,
} from '../agents';
import { taskReferenceQuery } from '../preparation';

const REVIEW_KEYS = [
  'branch-review',
  'mr-private',
  'code-fixer',
  'task-reviewer',
  'plan-reviewer',
] as const;

async function prepareReviewTurn(
  key: typeof REVIEW_KEYS[number],
  session: AgentSession,
  request: Parameters<typeof prepareBaseTurnContext>[1],
) {
  const context = await prepareBaseTurnContext(session, request);
  if (request.for_boot) return context;
  const roleBriefing = key === 'code-fixer' ? buildCodeFixerBriefing(session.project_id ?? '') : '';
  withSessionBriefing(context, session, request, roleBriefing);
  context.reference_query_text = taskReferenceQuery(session, request.prompt_text);
  return context;
}

for (const key of REVIEW_KEYS) {
  registerChatContext(key, { prepareTurn: (session, request) => prepareReviewTurn(key, session, request) });
}
