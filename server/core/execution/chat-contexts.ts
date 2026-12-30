import type { AgentSession } from '../../models';
import {
  appendSystemBlock,
  prepareBaseTurnContext,
  registerChatContext,
  withSessionBriefing,
} from '../agents';
import { taskReferenceQuery } from '../preparation';

const COMPLETED_WORK_BRIEFING = 'The assigned work has already been completed. You may read and edit files, answer questions and address follow-up requests or review remarks. Do not call complete_step again; finish with an ordinary reply.';

const EXECUTION_KEYS = [
  'executor',
  'queue-orchestrator',
  'iterative-orchestrator',
  'iterative-executor',
  'iterative-consolidator',
] as const;

async function prepareExecutionTurn(
  key: typeof EXECUTION_KEYS[number],
  session: AgentSession,
  request: Parameters<typeof prepareBaseTurnContext>[1],
) {
  const context = await prepareBaseTurnContext(session, request);
  if (request.for_boot) return context;
  withSessionBriefing(context, session, request);
  if (key === 'executor' && session.metadata.step_completed) {
    appendSystemBlock(context, COMPLETED_WORK_BRIEFING);
  }
  context.reference_query_text = taskReferenceQuery(session, request.prompt_text);
  return context;
}

for (const key of EXECUTION_KEYS) {
  registerChatContext(key, { prepareTurn: (session, request) => prepareExecutionTurn(key, session, request) });
}
