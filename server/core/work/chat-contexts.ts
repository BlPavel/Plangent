import type { AgentSession } from '../../models';
import {
  appendSystemBlock,
  prepareBaseTurnContext,
  registerChatContext,
  withSessionBriefing,
} from '../agents';
import { buildLibrarianPrompt, taskReferenceQuery } from '../preparation';
import { getProject } from '../projects';
import { librarianSectionBriefing } from './librarian-context';

const COMPLETED_WORK_BRIEFING = 'The assigned work has already been completed. You may read and edit files, answer questions and address follow-up requests or review remarks. Do not call complete_step again; finish with an ordinary reply.';

async function prepareWorkTurn(
  key: 'chat' | 'errand' | 'task-chat' | 'librarian',
  session: AgentSession,
  request: Parameters<typeof prepareBaseTurnContext>[1],
) {
  const context = await prepareBaseTurnContext(session, request);
  if (request.for_boot) return context;
  let roleBriefing = '';
  if (key === 'librarian') {
    const project = session.project_id ? getProject(session.project_id) : null;
    roleBriefing = buildLibrarianPrompt(project?.name ?? session.project_id ?? '')
      + (session.metadata.library_scope === 'global'
        ? '\nThis chat was opened from global settings. Read and propose GLOBAL library items only. The project is provided for code context; do not edit project or group instructions.'
        : '');
  }
  withSessionBriefing(context, session, request, roleBriefing);
  if (key === 'errand' && (session.metadata.work_done || session.metadata.auto_review_turn)) {
    appendSystemBlock(context, COMPLETED_WORK_BRIEFING);
  }
  if (key === 'librarian') appendSystemBlock(context, librarianSectionBriefing(session.metadata));
  context.reference_query_text = taskReferenceQuery(session, request.prompt_text);
  return context;
}

for (const key of ['chat', 'errand', 'task-chat', 'librarian'] as const) {
  registerChatContext(key, { prepareTurn: (session, request) => prepareWorkTurn(key, session, request) });
}
