import { randomUUID } from 'node:crypto';
import type {
  CyclePassportEntry,
  CycleRecommendation,
  FeedbackCycle,
  FeedbackScope,
} from '../../models/feedback';
import { DomainError } from '../../models/domain-error';
import { broadcast } from '../shared';
import { getProject } from '../projects';
import {
  closeCycleTransaction,
  getCycle,
  getOrCreateActiveCycle,
  listCycleTasks,
  listFeedbackCards,
  updateCyclePassport as updateCyclePassportRow,
  updateCycleRecommendations as updateCycleRecommendationsRow,
  updateCycleSummary as updateCycleSummaryRow,
  upsertCycleTask,
} from '../../infrastructure/db/repositories/feedback';
import { computeCycleSummaryWithBasis } from './metrics';

export type CyclePassportEntryInput = Omit<CyclePassportEntry, 'id' | 'created_at'>;
export type CycleRecommendationInput = Omit<CycleRecommendation, 'id' | 'created_at'>;

const PASSPORT_SOURCES = ['proposal', 'manual'] as const;
const PASSPORT_TARGET_KINDS = ['instruction', 'skill', 'external'] as const;
const RECOMMENDATION_KINDS = ['linter', 'ci', 'process', 'tooling'] as const;

function nowIso(): string {
  return new Date().toISOString();
}

function assertScope(scope: FeedbackScope, scopeId: string): void {
  if (scope !== 'project' && scope !== 'group') {
    throw new DomainError('Invalid feedback scope', 400);
  }
  if (typeof scopeId !== 'string' || !scopeId.trim()) {
    throw new DomainError('scopeId is required', 400);
  }
}

function validatePassportEntries(entries: unknown): CyclePassportEntryInput[] {
  if (!Array.isArray(entries)) throw new DomainError('passport must be an array', 400);
  return entries.map((raw, index) => {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
      throw new DomainError(`Invalid passport entry at index ${index}`, 400);
    }
    const entry = raw as Record<string, unknown>;
    if (!(PASSPORT_SOURCES as readonly unknown[]).includes(entry.source)) {
      throw new DomainError(`Invalid passport entry source at index ${index}`, 400);
    }
    if (!(PASSPORT_TARGET_KINDS as readonly unknown[]).includes(entry.target_kind)) {
      throw new DomainError(`Invalid passport target_kind at index ${index}`, 400);
    }
    if (typeof entry.target_ref !== 'string' || !entry.target_ref.trim()) {
      throw new DomainError(`Invalid passport target_ref at index ${index}`, 400);
    }
    if (typeof entry.summary !== 'string') {
      throw new DomainError(`Invalid passport summary at index ${index}`, 400);
    }
    if (!Array.isArray(entry.target_categories)
      || entry.target_categories.some(item => typeof item !== 'string')) {
      throw new DomainError(`Invalid passport target_categories at index ${index}`, 400);
    }
    if (entry.proposal_id !== undefined && entry.proposal_id !== null && typeof entry.proposal_id !== 'string') {
      throw new DomainError(`Invalid passport proposal_id at index ${index}`, 400);
    }
    const categories = [...new Set((entry.target_categories as string[]).map(item => item.trim()).filter(Boolean))];
    return {
      source: entry.source as CyclePassportEntry['source'],
      proposal_id: typeof entry.proposal_id === 'string' ? entry.proposal_id : null,
      target_kind: entry.target_kind as CyclePassportEntry['target_kind'],
      target_ref: entry.target_ref,
      summary: entry.summary,
      target_categories: categories,
    };
  });
}

function materializePassportEntries(entries: CyclePassportEntryInput[]): CyclePassportEntry[] {
  const createdAt = nowIso();
  return entries.map(entry => ({
    id: randomUUID(),
    source: entry.source,
    proposal_id: entry.proposal_id ?? null,
    target_kind: entry.target_kind,
    target_ref: entry.target_ref,
    summary: entry.summary,
    target_categories: [...entry.target_categories],
    created_at: createdAt,
  }));
}

function validateRecommendation(input: unknown): CycleRecommendationInput {
  if (!input || typeof input !== 'object' || Array.isArray(input)) {
    throw new DomainError('Invalid cycle recommendation', 400);
  }
  const rec = input as Record<string, unknown>;
  if (!(RECOMMENDATION_KINDS as readonly unknown[]).includes(rec.kind)) {
    throw new DomainError('Invalid recommendation kind', 400);
  }
  if (typeof rec.title !== 'string' || !rec.title.trim()) {
    throw new DomainError('Recommendation title is required', 400);
  }
  if (typeof rec.detail !== 'string') {
    throw new DomainError('Recommendation detail must be a string', 400);
  }
  if (!Array.isArray(rec.categories) || rec.categories.some(item => typeof item !== 'string')) {
    throw new DomainError('Recommendation categories must be a string array', 400);
  }
  return {
    kind: rec.kind as CycleRecommendation['kind'],
    title: rec.title,
    detail: rec.detail,
    categories: [...new Set((rec.categories as string[]).map(item => item.trim()).filter(Boolean))],
  };
}

function notify(cycle: Pick<FeedbackCycle, 'scope' | 'scope_id'>, reason: 'passport_updated' | 'cycle_closed'): void {
  broadcast({
    type: 'feedback_updated',
    scope: cycle.scope,
    scopeId: cycle.scope_id,
    reason,
  });
}

/** Returns the active cycle of the scope, opening the first/next one when absent. */
export function ensureActiveCycle(scope: FeedbackScope, scopeId: string): FeedbackCycle {
  assertScope(scope, scopeId);
  return getOrCreateActiveCycle(scope, scopeId);
}

/** Registers a task (even one without remarks) and its model in the project and group cycles. */
export function recordCycleTask(projectId: string, taskId: string, model: string): void {
  if (!projectId || !taskId) return;
  const project = getProject(projectId);
  if (!project) return;
  if (project.kind === 'group') {
    const groupCycle = getOrCreateActiveCycle('group', project.id);
    upsertCycleTask(groupCycle.id, taskId, project.id, model);
    return;
  }
  const projectCycle = getOrCreateActiveCycle('project', projectId);
  upsertCycleTask(projectCycle.id, taskId, projectId, model);
  if (project.group_id) {
    const groupCycle = getOrCreateActiveCycle('group', project.group_id);
    upsertCycleTask(groupCycle.id, taskId, projectId, model);
  }
}

/** Replaces the draft passport of an active cycle. */
export function updateCyclePassport(cycleId: string, passport: CyclePassportEntryInput[]): FeedbackCycle {
  const validated = validatePassportEntries(passport);
  const cycle = getCycle(cycleId);
  if (!cycle) throw new DomainError('Feedback cycle not found', 404);
  if (cycle.status !== 'active') throw new DomainError('Feedback cycle is already closed', 409);
  const entries = materializePassportEntries(validated);
  if (!updateCyclePassportRow(cycleId, entries)) {
    throw new DomainError('Feedback cycle not found', 404);
  }
  notify(cycle, 'passport_updated');
  return { ...cycle, passport: entries };
}

/** Appends a single entry (e.g. an applied library proposal) to an active cycle passport. */
export function appendPassportEntry(cycleId: string, entry: CyclePassportEntryInput): CyclePassportEntry {
  const [validated] = validatePassportEntries([entry]);
  const cycle = getCycle(cycleId);
  if (!cycle) throw new DomainError('Feedback cycle not found', 404);
  if (cycle.status !== 'active') throw new DomainError('Feedback cycle is already closed', 409);
  const created = materializePassportEntries([validated])[0];
  if (!updateCyclePassportRow(cycleId, [...cycle.passport, created])) {
    throw new DomainError('Feedback cycle not found', 404);
  }
  notify(cycle, 'passport_updated');
  return created;
}

/** Adds an external recommendation (linter/CI/process/tooling) to an active cycle. */
export function addCycleRecommendation(cycleId: string, input: CycleRecommendationInput): CycleRecommendation {
  const validated = validateRecommendation(input);
  const cycle = getCycle(cycleId);
  if (!cycle) throw new DomainError('Feedback cycle not found', 404);
  if (cycle.status !== 'active') throw new DomainError('Feedback cycle is already closed', 409);
  const created: CycleRecommendation = {
    id: randomUUID(),
    ...validated,
    created_at: nowIso(),
  };
  if (!updateCycleRecommendationsRow(cycleId, [...cycle.recommendations, created])) {
    throw new DomainError('Feedback cycle not found', 404);
  }
  return created;
}

/**
 * Recomputes the frozen summary of a closed cycle when raw signals bound to it were
 * extracted after the closure. Active cycles keep their live (unfrozen) summary.
 */
export function refreshClosedCycleSummary(cycleId: string): FeedbackCycle | null {
  const cycle = getCycle(cycleId);
  if (!cycle) return null;
  if (cycle.status !== 'closed') return cycle;
  const cards = listFeedbackCards({ scope: cycle.scope, scopeId: cycle.scope_id, cycleId: cycle.id });
  const tasks = listCycleTasks(cycle.id);
  const summary = computeCycleSummaryWithBasis(cards, tasks, cycle.passport);
  updateCycleSummaryRow(cycle.id, summary);
  return { ...cycle, summary };
}

/** Closes the cycle with a frozen summary and atomically opens cycle N+1. */
export function closeCycle(
  cycleId: string,
  passport?: CyclePassportEntryInput[],
): { closed_cycle: FeedbackCycle; next_cycle: FeedbackCycle } {
  let passportJson: string | null = null;
  if (passport !== undefined) {
    const validated = validatePassportEntries(passport);
    passportJson = JSON.stringify(materializePassportEntries(validated));
  }
  const result = closeCycleTransaction(cycleId, passportJson, closedCycle => {
    const cards = listFeedbackCards({
      scope: closedCycle.scope,
      scopeId: closedCycle.scope_id,
      cycleId: closedCycle.id,
    });
    const tasks = listCycleTasks(closedCycle.id);
    return computeCycleSummaryWithBasis(cards, tasks, closedCycle.passport);
  });
  notify(result.closed_cycle, 'cycle_closed');
  return result;
}
