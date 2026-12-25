import { v4 as uuidv4 } from 'uuid';
import * as records from '../../infrastructure/db/repositories/execution/deviations';
import { runDeviationsTransaction } from '../../infrastructure/db/repositories/execution/deviations';
import { broadcast } from '../shared';
import { DomainError } from '../../models/domain-error';
import { completeAgentWork, getSession, publishWorkCompletion } from '../agents';
import type { AgentSession } from '../agents';
import { getLatestPlan } from '../preparation';
import { getTask } from '../tasks';
import type {
  DeviationDecider,
  DeviationFixState,
  DeviationMessage,
  DeviationResolver,
  DeviationSource,
  DeviationStatus,
  TaskDeviation,
} from '../../models';

export { runDeviationsTransaction };

export interface DeviationInput { summary: string; reason: string; projectId?: string }

function parseStepIds(value: string): string[] {
  try {
    const parsed = JSON.parse(value);
    return Array.isArray(parsed) ? parsed.filter((id): id is string => typeof id === 'string') : [];
  } catch {
    return [];
  }
}

function toMessage(row: records.DeviationMessageRow): DeviationMessage {
  return {
    id: row.id,
    deviationId: row.deviation_id,
    author: row.author as DeviationMessage['author'],
    text: row.text,
    createdAt: row.created_at,
  };
}

function toDeviation(row: records.DeviationRow, messages?: DeviationMessage[]): TaskDeviation {
  const decidedBy = (row.decided_by || row.source) as DeviationDecider;
  return {
    id: row.id,
    taskId: row.task_id,
    ...(row.project_id != null ? { projectId: row.project_id } : {}),
    stepIds: parseStepIds(row.step_ids),
    planVersion: row.plan_version,
    source: row.source as DeviationSource,
    ...(row.step_session_id != null ? { stepSessionId: row.step_session_id } : {}),
    ...(row.orchestrator_session_id != null ? { orchestratorSessionId: row.orchestrator_session_id } : {}),
    summary: row.summary,
    reason: row.reason,
    status: row.status as DeviationStatus,
    ...(decidedBy ? { decidedBy } : {}),
    ...(row.human_decision === 1 ? { humanDecision: true } : {}),
    ...(row.resolution ? { resolution: row.resolution } : {}),
    ...(row.resolved_by ? { resolvedBy: row.resolved_by as DeviationResolver } : {}),
    ...(row.resolved_session_id ? { resolvedSessionId: row.resolved_session_id } : {}),
    ...(row.superseded_by ? { supersededById: row.superseded_by } : {}),
    ...(row.dispute_comment ? { disputeComment: row.dispute_comment } : {}),
    ...(row.fix_state ? { fixState: row.fix_state as DeviationFixState } : {}),
    ...(messages?.length ? { messages } : {}),
    createdAt: row.created_at,
    updatedAt: row.updated_at,
  };
}

function validateItems(items: DeviationInput[]): DeviationInput[] {
  if (!Array.isArray(items)) throw new DomainError('Deviations must be an array');
  return items.map(item => {
    if (!item || typeof item !== 'object' || typeof item.summary !== 'string' || typeof item.reason !== 'string'
      || !item.summary.trim() || !item.reason.trim()) {
      throw new DomainError('Deviation requires non-empty summary and reason');
    }
    if (item.projectId !== undefined && (typeof item.projectId !== 'string' || !item.projectId.trim())) {
      throw new DomainError('Deviation projectId must be a non-empty string');
    }
    return {
      summary: item.summary.trim(),
      reason: item.reason.trim(),
      ...(item.projectId !== undefined ? { projectId: item.projectId.trim() } : {}),
    };
  });
}

function normalizeStepIds(stepIds: string[]): string[] {
  if (!Array.isArray(stepIds)) throw new DomainError('stepIds must be an array');
  return [...new Set(stepIds.map(id => String(id).trim()).filter(Boolean))];
}

function publishDeviations(taskId: string): TaskDeviation[] {
  const deviations = listTaskDeviations(taskId);
  broadcast({ type: 'deviations_updated', taskId, deviations });
  return deviations;
}

function messagesByDeviation(taskId: string): Map<string, DeviationMessage[]> {
  const result = new Map<string, DeviationMessage[]>();
  for (const row of records.rowsSelectDeviationMessages(taskId)) {
    const list = result.get(row.deviation_id) ?? [];
    list.push(toMessage(row));
    result.set(row.deviation_id, list);
  }
  return result;
}

export function listTaskDeviations(taskId: string, filter?: { status?: DeviationStatus; statuses?: DeviationStatus[] }): TaskDeviation[] {
  const status = filter?.statuses ?? filter?.status;
  const messages = messagesByDeviation(taskId);
  return records.rowsSelectDeviations(taskId, status).map(row => toDeviation(row, messages.get(row.id)));
}

/** Open and disputed deviations: what the task context, reviewers and orchestrator must see. */
export function listActiveTaskDeviations(taskId: string): TaskDeviation[] {
  return listTaskDeviations(taskId, { statuses: ['open', 'disputed'] });
}

export function getTaskDeviation(taskId: string, deviationId: string): TaskDeviation | undefined {
  const row = records.rowSelectTaskDeviation(taskId, deviationId);
  if (!row) return undefined;
  const messages = messagesByDeviation(taskId).get(row.id);
  return toDeviation(row, messages);
}

interface DeviationRecordInput {
  taskId: string;
  stepIds: string[];
  planVersion: number | null;
  source: DeviationSource;
  decidedBy?: DeviationDecider;
  humanDecision?: boolean;
  stepSessionId?: string;
  orchestratorSessionId?: string;
  projectId?: string;
}

function insertValidatedItems(input: DeviationRecordInput, items: DeviationInput[]): TaskDeviation[] {
  const stepIds = normalizeStepIds(input.stepIds);
  const decidedBy = input.decidedBy ?? input.source;
  if (!['orchestrator', 'executor', 'developer'].includes(decidedBy)) throw new DomainError('Invalid deviation decision');
  const humanDecision = input.humanDecision ?? decidedBy === 'developer';
  const inserted = records.insertDeviations(items.map(item => ({
    id: uuidv4(),
    task_id: input.taskId,
    project_id: item.projectId ?? input.projectId ?? null,
    step_ids: JSON.stringify(stepIds),
    plan_version: input.planVersion ?? null,
    source: input.source,
    step_session_id: input.stepSessionId ?? null,
    orchestrator_session_id: input.orchestratorSessionId ?? null,
    summary: item.summary,
    reason: item.reason,
    decided_by: decidedBy,
    human_decision: humanDecision ? 1 : 0,
  })));
  return inserted.map(row => toDeviation(row));
}

export function recordTaskDeviations(input: DeviationRecordInput & { items: DeviationInput[] }): TaskDeviation[] {
  if (input.source !== 'orchestrator' && input.source !== 'executor') throw new DomainError('Invalid deviation source');
  const items = validateItems(input.items);
  if (!items.length) return [];
  const deviations = insertValidatedItems(input, items);
  publishDeviations(input.taskId);
  return deviations;
}

/**
 * Complete an executor/errand step and, when it reports deviations, save them in the same
 * transaction. The orchestrator is not notified; the journal event is published after commit.
 */
export function completeStepWithDeviations(session: AgentSession, summary: string, deviations?: DeviationInput[]): boolean {
  const items = deviations === undefined ? [] : validateItems(deviations);
  const current = getSession(session.id);
  if (current.status === 'complete' || current.metadata.step_completed
    || current.role === 'errand' && (current.metadata.work_done || current.metadata.auto_review_turn)) return false;
  let inserted: TaskDeviation[] = [];
  if (items.length) {
    const taskId = session.task_id;
    if (!taskId) throw new DomainError('Task not found', 404);
    const task = getTask(taskId);
    const ownerTaskId = task?.parent_task_id ?? taskId;
    // Session storage lives in the Rust runtime with its own SQLite connection,
    // so save deviations first and compensate them if completion itself fails.
    inserted = runDeviationsTransaction(() => insertValidatedItems({
      taskId: ownerTaskId,
      ...(task?.parent_task_id && session.project_id ? { projectId: session.project_id } : {}),
      stepIds: session.step_ids ?? [],
      planVersion: getLatestPlan(ownerTaskId)?.version ?? null,
      source: 'executor',
      decidedBy: 'executor',
      stepSessionId: session.id,
    }, items));
  }
  let completed = false;
  try {
    completed = completeAgentWork(session.id, summary, undefined, { silent: true });
  } catch (error) {
    if (inserted.length) {
      try { records.deleteDeviations(inserted.map(item => item.id)); } catch { /* keep the original failure */ }
    }
    throw error;
  }
  if (!completed) {
    if (inserted.length) {
      try { records.deleteDeviations(inserted.map(item => item.id)); } catch { /* already completed */ }
    }
    return false;
  }
  publishWorkCompletion(session.id, summary);
  if (items.length && session.task_id) {
    const task = getTask(session.task_id);
    publishDeviations(task?.parent_task_id ?? session.task_id);
  }
  return true;
}

export function acknowledgeDeviation(taskId: string, deviationId: string): TaskDeviation {
  const row = records.rowSelectTaskDeviation(taskId, deviationId);
  if (!row) throw new DomainError('Deviation not found', 404);
  if (row.status !== 'open') return getTaskDeviation(taskId, deviationId)!;
  records.updateOpenDeviationsStatus([deviationId], 'acknowledged');
  publishDeviations(taskId);
  return getTaskDeviation(taskId, deviationId)!;
}

export function disputeDeviation(taskId: string, deviationId: string, comment?: string): TaskDeviation {
  const row = records.rowSelectTaskDeviation(taskId, deviationId);
  if (!row) throw new DomainError('Deviation not found', 404);
  if (row.status === 'superseded') throw new DomainError('Отклонение уже снято', 409);
  const text = typeof comment === 'string' ? comment.trim() : '';
  records.updateDeviation(deviationId, {
    status: 'disputed',
    dispute_comment: text,
    fix_state: 'requested',
  });
  publishDeviations(taskId);
  return getTaskDeviation(taskId, deviationId)!;
}

export interface ResolveDeviationInput {
  reason: string;
  resolvedBy: DeviationResolver;
  resolvedSessionId?: string;
  supersededById?: string;
  fixState?: DeviationFixState;
  humanDecision?: boolean;
}

export function resolveDeviation(taskId: string, deviationId: string, input: ResolveDeviationInput): TaskDeviation {
  const row = records.rowSelectTaskDeviation(taskId, deviationId);
  if (!row) throw new DomainError('Deviation not found', 404);
  const reason = typeof input.reason === 'string' ? input.reason.trim() : '';
  if (!reason) throw new DomainError('Deviation resolution requires a reason');
  if (!['orchestrator', 'executor', 'developer', 'plan'].includes(input.resolvedBy)) throw new DomainError('Invalid deviation resolver');
  if (row.status === 'superseded') return getTaskDeviation(taskId, deviationId)!;
  records.updateDeviation(deviationId, {
    status: 'superseded',
    resolution: reason,
    resolved_by: input.resolvedBy,
    ...(input.resolvedSessionId ? { resolved_session_id: input.resolvedSessionId } : {}),
    ...(input.supersededById ? { superseded_by: input.supersededById } : {}),
    ...(input.fixState ? { fix_state: input.fixState } : {}),
    ...(input.humanDecision ? { decided_by: 'developer', human_decision: 1 } : {}),
  });
  publishDeviations(taskId);
  return getTaskDeviation(taskId, deviationId)!;
}

export function markDeviationFix(taskId: string, deviationId: string, fixState: DeviationFixState, options: { resolution?: string; humanDecision?: boolean } = {}): TaskDeviation {
  const row = records.rowSelectTaskDeviation(taskId, deviationId);
  if (!row) throw new DomainError('Deviation not found', 404);
  if (row.status === 'superseded') throw new DomainError('Отклонение уже снято', 409);
  records.updateDeviation(deviationId, {
    fix_state: fixState,
    ...(options.resolution !== undefined ? { resolution: options.resolution.trim() } : {}),
    ...(options.humanDecision ? { decided_by: 'developer', human_decision: 1 } : {}),
  });
  publishDeviations(taskId);
  return getTaskDeviation(taskId, deviationId)!;
}

export function addDeviationMessage(taskId: string, deviationId: string, text: string): TaskDeviation {
  const row = records.rowSelectTaskDeviation(taskId, deviationId);
  if (!row) throw new DomainError('Deviation not found', 404);
  const body = typeof text === 'string' ? text.trim() : '';
  if (!body) throw new DomainError('Message text is required');
  records.insertDeviationMessage({ id: uuidv4(), deviation_id: deviationId, author: 'developer', text: body });
  publishDeviations(taskId);
  return getTaskDeviation(taskId, deviationId)!;
}

export function acknowledgeStaleDeviations(taskId: string, currentPlanVersion: number | null): number {
  if (currentPlanVersion === null) return 0;
  const staleIds = records.rowsSelectDeviations(taskId, 'open')
    .filter(row => row.plan_version !== null && row.plan_version < currentPlanVersion)
    .map(row => row.id);
  if (!staleIds.length) return 0;
  const updated = records.updateOpenDeviationsStatus(staleIds, 'acknowledged');
  if (updated > 0) publishDeviations(taskId);
  return updated;
}

export function supersedeDeviationsForSteps(taskId: string, completedStepIds: string[], excludeSessionId?: string): number {
  const completed = new Set((completedStepIds ?? []).map(id => String(id).toLowerCase()));
  if (!completed.size) return 0;
  const matches = records.rowsSelectDeviations(taskId, 'open').filter(row => {
    if (excludeSessionId !== undefined && row.step_session_id === excludeSessionId) return false;
    const stepIds = parseStepIds(row.step_ids);
    return stepIds.length > 0 && stepIds.every(id => completed.has(id.toLowerCase()));
  });
  if (!matches.length) return 0;
  const updated = records.updateOpenDeviationsStatus(matches.map(row => row.id), 'superseded', {
    resolution: 'Шаг выполнен заново без отклонения',
    resolved_by: 'executor',
  });
  if (updated > 0) publishDeviations(taskId);
  return updated;
}

/** A plan edit closed deviations attached to removed or rewritten steps. History stays in the journal. */
export function reconcileDeviationsWithPlan(taskId: string, changes: { changed?: string[]; removed?: string[] }): number {
  const changed = new Set((changes.changed ?? []).map(id => String(id).toLowerCase()));
  const removed = new Set((changes.removed ?? []).map(id => String(id).toLowerCase()));
  if (!changed.size && !removed.size) return 0;
  const rows = records.rowsSelectDeviations(taskId).filter(row => ['open', 'disputed'].includes(row.status));
  let updated = 0;
  for (const row of rows) {
    const stepIds = parseStepIds(row.step_ids).map(id => id.toLowerCase());
    const removedId = stepIds.find(id => removed.has(id));
    const changedId = removedId ? undefined : stepIds.find(id => changed.has(id));
    if (!removedId && !changedId) continue;
    updated += records.updateDeviation(row.id, {
      status: 'superseded',
      resolution: removedId ? `Шаг ${removedId} удалён или заменён в плане` : `План изменён: шаг ${changedId}`,
      resolved_by: 'plan',
      ...(row.fix_state ? { fix_state: 'fixed' } : {}),
    });
  }
  if (updated > 0) publishDeviations(taskId);
  return updated;
}

export function remapDeviationPoints(taskId: string, idMap: Record<string, string>): void {
  if (!idMap || !Object.keys(idMap).length) return;
  const updates: { id: string; stepIds: string[] }[] = [];
  for (const row of records.rowsSelectDeviations(taskId)) {
    const stepIds = parseStepIds(row.step_ids);
    const mapped = stepIds.map(id => idMap[id.toLowerCase()] ?? id);
    if (mapped.some((id, index) => id !== stepIds[index])) updates.push({ id: row.id, stepIds: mapped });
  }
  if (!updates.length) return;
  records.runDeviationsTransaction(() => {
    for (const update of updates) records.updateDeviationStepIds(update.id, JSON.stringify(update.stepIds));
  });
  publishDeviations(taskId);
}

export function countRunDeviations(taskId: string, stepSessionIds: string[], orchestratorSessionId?: string): number {
  return records.countDeviationsForSessions(taskId, stepSessionIds ?? [], orchestratorSessionId);
}
