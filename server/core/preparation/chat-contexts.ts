import type { AgentSession } from '../../models';
import {
  prepareBaseTurnContext,
  registerChatContext,
  withSessionBriefing,
} from '../agents';
import { getTask } from '../tasks';
import { listAnalysisSections } from './analysis';

/** Reference query text for a task-backed session: prompt, task and developer-authored analysis. */
export function taskReferenceQuery(session: AgentSession, promptText: string): string {
  const task = session.task_id ? getTask(session.task_id) : null;
  const authoredSections = task && session.task_id
    ? listAnalysisSections(session.task_id).filter(section => section.author === 'developer')
    : [];
  return [
    promptText,
    task?.title,
    task?.description,
    ...authoredSections.flatMap(section => [section.title, section.description]),
  ].filter(Boolean).join('\n');
}

async function preparePreparationTurn(
  session: AgentSession,
  request: Parameters<typeof prepareBaseTurnContext>[1],
) {
  const context = await prepareBaseTurnContext(session, request);
  if (request.for_boot) return context;
  context.reference_query_text = taskReferenceQuery(session, request.prompt_text);
  return withSessionBriefing(context, session, request);
}

for (const key of ['analyst', 'planner', 'material-author']) {
  registerChatContext(key, { prepareTurn: preparePreparationTurn });
}
