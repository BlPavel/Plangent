import type { AgentSession } from '../../../core/agents';
import { getOrchestrator, resolveDeviation } from '../../../core/execution';
import type { DeviationInput, QueueSupervisor, SupervisorDecision } from '../../../core/execution';
import { DomainError } from '../../../models/domain-error';
import { defineTools } from './types';

const deviationField = {
  type: 'object',
  additionalProperties: false,
  required: ['summary', 'reason'],
  properties: {
    summary: { type: 'string', description: 'Short name of the accepted compromise or departure from the plan.' },
    reason: { type: 'string', description: 'Why the compromise is acceptable and what it changes.' },
  },
};

const definitions = {
  get_queue_step_log: {
    description: 'Read the latest events and status of a problem queue step session: trigger, reason, executor messages and open plan deviations. Read-only.',
    fields: {
      session_id: { type: 'string', description: 'ID of the queue step session (OrchestratorQueueSession.id).' },
      limit: { type: 'integer', minimum: 1, maximum: 200, description: 'How many latest executor events to return (default 50).' },
    },
  },
  record_deviation: {
    description: 'Record an additional deviation from the plan for the active incident without finishing the incident. Decisions use the terminal supervisor tools.',
    fields: {
      session_id: { type: 'string', description: 'ID of the queue step session under the active incident.' },
      summary: { type: 'string', description: 'Short name of the accepted compromise or departure from the plan.' },
      reason: { type: 'string', description: 'Why the compromise is acceptable and what it changes.' },
      project_id: { type: 'string', description: 'Optional group repository project ID the deviation belongs to.' },
    },
  },
  reply_to_step: {
    description: 'Terminal action: send a message to the step executor and resume its work. Call exactly one terminal action per incident.',
    fields: {
      session_id: { type: 'string', description: 'ID of the queue step session under the active incident.' },
      message: { type: 'string', description: 'Instruction or answer for the executor.' },
      deviation: deviationField,
    },
  },
  complete_queue_step: {
    description: 'Terminal action: accept the step as complete (like manual completion) with a summary. Call exactly one terminal action per incident.',
    fields: {
      session_id: { type: 'string', description: 'ID of the queue step session under the active incident.' },
      summary: { type: 'string', description: 'Why the step is considered complete.' },
      deviation: deviationField,
    },
  },
  restart_queue_step: {
    description: 'Terminal action: restart the step in a fresh chat. Call exactly one terminal action per incident.',
    fields: {
      session_id: { type: 'string', description: 'ID of the queue step session under the active incident.' },
      reason: { type: 'string', description: 'Why the step is restarted.' },
      deviation: deviationField,
    },
  },
  skip_queue_step: {
    description: 'Terminal action: skip the step and continue the queue. Always requires a deviation. Call exactly one terminal action per incident.',
    fields: {
      session_id: { type: 'string', description: 'ID of the queue step session under the active incident.' },
      reason: { type: 'string', description: 'Why the step is skipped.' },
      deviation: deviationField,
    },
  },
  escalate_to_developer: {
    description: 'Terminal action: hand the step to the developer with a structured summary and optional concrete options. Call exactly one terminal action per incident.',
    fields: {
      session_id: { type: 'string', description: 'ID of the queue step session under the active incident.' },
      summary: { type: 'string', description: 'Structured escalation summary: the problem, what was checked and why a human decision is required.' },
      options: { type: 'array', items: { type: 'string' }, description: 'Concrete next steps for the developer.' },
    },
  },
  resolve_deviation: {
    description: 'Close an active deviation as superseded, obsolete or fixed with a reason. Works in an incident or during a developer conversation.',
    fields: {
      deviation_id: { type: 'string', description: 'ID of the task deviation.' },
      reason: { type: 'string', description: 'Why the deviation is no longer actual or how it was fixed.' },
    },
  },
  send_deviation_fix: {
    description: 'Pass the developer\'s fix request for a disputed deviation to the executor chat and mark it assigned.',
    fields: {
      deviation_id: { type: 'string', description: 'ID of the disputed deviation.' },
      message: { type: 'string', description: 'Optional explanation or concrete instruction for the executor.' },
    },
  },
};

function activeSupervisor(session: AgentSession): QueueSupervisor {
  const orchestrator = session.task_id ? getOrchestrator(session.task_id) : undefined;
  if (!orchestrator?.supervisor) throw new DomainError('Оркестратор очереди не запущен');
  return orchestrator.supervisor;
}

function deviationArg(args: Record<string, unknown>): DeviationInput | undefined {
  const value = args.deviation;
  if (value === undefined) return undefined;
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new DomainError('Invalid deviation');
  return value as DeviationInput;
}

async function apply(supervisor: QueueSupervisor, orchestratorSessionId: string, stepSessionId: string, decision: SupervisorDecision) {
  await supervisor.applyDecision(orchestratorSessionId, stepSessionId, decision);
  return { ok: true };
}

async function handle(name: keyof typeof definitions, session: AgentSession, args: Record<string, unknown>) {
  if (name === 'resolve_deviation') {
    const taskId = session.task_id;
    if (!taskId) throw new DomainError('Task not found', 404);
    return resolveDeviation(taskId, String(args.deviation_id), {
      reason: String(args.reason),
      resolvedBy: 'orchestrator',
      resolvedSessionId: session.id,
    });
  }
  if (name === 'send_deviation_fix') {
    const taskId = session.task_id;
    if (!taskId) throw new DomainError('Task not found', 404);
    const orchestrator = getOrchestrator(taskId);
    if (!orchestrator) throw new DomainError('Оркестратор очереди не запущен', 409);
    return orchestrator.requestDeviationFix(String(args.deviation_id), typeof args.message === 'string' ? args.message : undefined);
  }
  const supervisor = activeSupervisor(session);
  const stepSessionId = String(args.session_id);
  if (name === 'get_queue_step_log') {
    const limit = args.limit;
    if (limit !== undefined && (typeof limit !== 'number' || !Number.isFinite(limit) || limit <= 0)) throw new DomainError('Invalid limit');
    return supervisor.getStepLog(session.id, stepSessionId, limit as number | undefined);
  }
  if (name === 'record_deviation') {
    const projectId = args.project_id;
    if (projectId !== undefined && (typeof projectId !== 'string' || !projectId.trim())) {
      throw new DomainError('Invalid project_id');
    }
    return supervisor.recordIncidentDeviation(session.id, stepSessionId, {
      summary: String(args.summary), reason: String(args.reason),
    }, typeof projectId === 'string' ? projectId.trim() : undefined);
  }
  if (name === 'reply_to_step') {
    const deviation = deviationArg(args);
    return apply(supervisor, session.id, stepSessionId, {
      kind: 'reply', message: String(args.message), ...(deviation ? { deviation } : {}),
    });
  }
  if (name === 'complete_queue_step') {
    const deviation = deviationArg(args);
    return apply(supervisor, session.id, stepSessionId, {
      kind: 'complete', summary: String(args.summary), ...(deviation ? { deviation } : {}),
    });
  }
  if (name === 'restart_queue_step') {
    const deviation = deviationArg(args);
    return apply(supervisor, session.id, stepSessionId, {
      kind: 'restart', reason: String(args.reason), ...(deviation ? { deviation } : {}),
    });
  }
  if (name === 'skip_queue_step') {
    const deviation = deviationArg(args);
    if (!deviation) throw new DomainError('skip_queue_step requires a deviation');
    return apply(supervisor, session.id, stepSessionId, {
      kind: 'skip', reason: String(args.reason), deviation,
    });
  }
  const options = args.options as string[] | undefined;
  return apply(supervisor, session.id, stepSessionId, {
    kind: 'escalate', summary: String(args.summary), ...(options !== undefined ? { options } : {}),
  });
}

export const tools = defineTools(definitions, {
  get_queue_step_log: { roles: { 'queue-orchestrator': 1 }, required: ['session_id'], validateStrings: ['session_id'] },
  record_deviation: { roles: { 'queue-orchestrator': 2 }, required: ['session_id', 'summary', 'reason'], validateStrings: ['session_id', 'summary', 'reason'] },
  reply_to_step: { roles: { 'queue-orchestrator': 3 }, required: ['session_id', 'message'], validateStrings: ['session_id', 'message'] },
  complete_queue_step: { roles: { 'queue-orchestrator': 4 }, required: ['session_id', 'summary'], validateStrings: ['session_id', 'summary'] },
  restart_queue_step: { roles: { 'queue-orchestrator': 5 }, required: ['session_id', 'reason'], validateStrings: ['session_id', 'reason'] },
  skip_queue_step: { roles: { 'queue-orchestrator': 6 }, required: ['session_id', 'reason', 'deviation'], validateStrings: ['session_id', 'reason'] },
  escalate_to_developer: { roles: { 'queue-orchestrator': 7 }, required: ['session_id', 'summary'], validateStrings: ['session_id', 'summary'] },
  resolve_deviation: { roles: { 'queue-orchestrator': 8 }, required: ['deviation_id', 'reason'], validateStrings: ['deviation_id', 'reason'] },
  send_deviation_fix: { roles: { 'queue-orchestrator': 9 }, required: ['deviation_id'], validateStrings: ['deviation_id'] },
}, handle);
