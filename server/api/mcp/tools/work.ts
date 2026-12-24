import { requestAgentHelp } from '../../../core/work';
import type { AgentSession } from '../../../core/agents';
import { completeStepWithDeviations, getTaskDeviation, markDeviationFix, requestQueueDeviation, resolveDeviation } from '../../../core/execution';
import type { DeviationInput } from '../../../core/execution';
import { DomainError } from '../../../models/domain-error';
import { defineTools, type ToolEvent } from './types';
const definitions = {
complete_step: {
  description: 'Finish all assigned steps once with a summary. Optionally pass deviations to record local departures from the plan. After completion, continue follow-up work and discussions without calling this tool again.',
  fields: {
    summary: { type: 'string' },
    deviations: {
      type: 'array',
      items: {
        type: 'object',
        additionalProperties: false,
        required: ['summary', 'reason'],
        properties: { summary: { type: 'string' }, reason: { type: 'string' } },
      },
    },
  },
},
request_help: { description: 'Ask the developer for help.', fields: { question: { type: 'string' } } },
request_deviation: {
  description: 'Ask the queue orchestrator to allow a local departure from the plan. Without an active orchestrator the deviation is recorded directly. End your turn and wait for the answer before acting on the departure.',
  fields: {
    summary: { type: 'string', description: 'Short name of the departure from the plan.' },
    reason: { type: 'string', description: 'Why the departure is needed and what it changes.' },
  },
},
report_deviation_fix: {
  description: 'Report the result of a developer-requested fix for a deviation: fixed, or cannot_fix when the work needs a human decision.',
  fields: {
    deviation_id: { type: 'string' },
    outcome: { type: 'string', enum: ['fixed', 'cannot_fix'] },
    comment: { type: 'string' },
  },
},
report_progress: { description: 'Report progress.', fields: { note: { type: 'string' } } }
};

async function handle(name: keyof typeof definitions, session: AgentSession, args: Record<string, unknown>, emit: ToolEvent) {
  const id = session.id;
  if (name === 'complete_step'
    && !completeStepWithDeviations(session, String(args.summary), args.deviations as DeviationInput[] | undefined)) {
    return { ok: true, already_completed: true, message: 'The work was already completed. Continue follow-up work normally; do not call complete_step again.' };
  }
if (name === 'request_help') requestAgentHelp(id, String(args.question));
  if (name === 'request_deviation') {
    return requestQueueDeviation(session, { summary: String(args.summary), reason: String(args.reason) });
  }
  if (name === 'report_deviation_fix') {
    const taskId = session.task_id;
    if (!taskId) throw new DomainError('Task not found', 404);
    const deviation = getTaskDeviation(taskId, String(args.deviation_id));
    if (!deviation) throw new DomainError('Deviation not found', 404);
    if (deviation.stepSessionId && deviation.stepSessionId !== session.id) throw new DomainError('Deviation belongs to another chat', 403);
    const outcome = String(args.outcome);
    if (outcome !== 'fixed' && outcome !== 'cannot_fix') throw new DomainError('Invalid outcome');
    const comment = typeof args.comment === 'string' ? args.comment.trim() : '';
    if (outcome === 'fixed') {
      return resolveDeviation(taskId, deviation.id, {
        reason: comment || 'Исправлено исполнителем',
        resolvedBy: 'executor',
        resolvedSessionId: session.id,
        fixState: 'fixed',
      });
    }
    return markDeviationFix(taskId, deviation.id, 'needs_human', {
      resolution: comment || 'Исполнитель не смог исправить отклонение',
    });
  }
  emit(name, args);
  return { ok: true };
}
export const tools = defineTools(definitions, {
  complete_step: { roles: {"errand":0,"executor":1}, required: ["summary"], validateStrings: ["summary"] },
  request_help: { roles: {"task-reviewer":3,"errand":1,"task-chat":0,"executor":2,"executor-readonly":1}, required: ["question"], validateStrings: ["question"] },
  request_deviation: { roles: { executor: 6 }, required: ["summary", "reason"], validateStrings: ["summary", "reason"] },
  report_deviation_fix: { roles: { executor: 7 }, required: ["deviation_id", "outcome"], validateStrings: ["deviation_id", "outcome"] },
  report_progress: { roles: {"task-reviewer":4,"errand":2,"task-chat":1,"executor":3,"executor-readonly":2}, required: ["note"], validateStrings: ["note"] }
}, handle);
