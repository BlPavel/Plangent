import { randomUUID } from 'node:crypto';
import { getDb } from '../../schema';
import { DomainError } from '../../../../models/domain-error';
import type {
  CycleMetricsSummary,
  CyclePassportEntry,
  CycleRecommendation,
  FeedbackCycle,
  FeedbackScope,
} from '../../../../models/feedback';

interface FeedbackCycleRow {
  id: string;
  scope: FeedbackScope;
  scope_id: string;
  cycle_number: number;
  status: 'active' | 'closed';
  started_at: string;
  closed_at: string | null;
  passport_json: string;
  recommendations_json: string;
  summary_json: string | null;
}

interface CycleTaskRow {
  cycle_id: string;
  task_id: string;
  project_id: string;
  models_json: string;
  first_seen_at: string;
  last_seen_at: string;
}

export interface CycleTaskRecord {
  cycle_id: string;
  task_id: string;
  project_id: string;
  models: string[];
  first_seen_at: string;
  last_seen_at: string;
}

export type ComputeCycleSummary = (cycle: FeedbackCycle) => CycleMetricsSummary | string | null;

export interface CloseCycleTransactionResult {
  closed_cycle: FeedbackCycle;
  next_cycle: FeedbackCycle;
}

function nowIso(): string {
  return new Date().toISOString();
}

function parseJsonArray<T>(value: string | null | undefined): T[] {
  if (!value) return [];
  try {
    const parsed = JSON.parse(value) as unknown;
    return Array.isArray(parsed) ? parsed as T[] : [];
  } catch {
    return [];
  }
}

function mapCycle(row: FeedbackCycleRow): FeedbackCycle {
  return {
    id: row.id,
    scope: row.scope,
    scope_id: row.scope_id,
    cycle_number: row.cycle_number,
    status: row.status,
    started_at: row.started_at,
    closed_at: row.closed_at,
    passport: parseJsonArray<CyclePassportEntry>(row.passport_json),
    recommendations: parseJsonArray<CycleRecommendation>(row.recommendations_json),
    summary: row.summary_json ? JSON.parse(row.summary_json) as CycleMetricsSummary : null,
  };
}

function mapCycleTask(row: CycleTaskRow): CycleTaskRecord {
  const { models_json, ...rest } = row;
  return { ...rest, models: parseJsonArray<string>(models_json) };
}

/** The active cycle of a scope, if it has been opened yet. */
export function getActiveCycle(scope: FeedbackScope, scopeId: string): FeedbackCycle | null {
  const row = getDb().prepare(`SELECT * FROM feedback_cycles
    WHERE scope = ? AND scope_id = ? AND status = 'active' LIMIT 1`).get(scope, scopeId) as FeedbackCycleRow | undefined;
  return row ? mapCycle(row) : null;
}

/** Returns the active cycle of the scope, opening the first/next one atomically when absent. */
export function getOrCreateActiveCycle(scope: FeedbackScope, scopeId: string): FeedbackCycle {
  const db = getDb();
  return db.transaction(() => {
    const existing = db.prepare(`SELECT * FROM feedback_cycles
      WHERE scope = ? AND scope_id = ? AND status = 'active' LIMIT 1`).get(scope, scopeId) as FeedbackCycleRow | undefined;
    if (existing) return mapCycle(existing);
    const last = db.prepare(`SELECT max(cycle_number) AS max FROM feedback_cycles
      WHERE scope = ? AND scope_id = ?`).get(scope, scopeId) as { max: number | null };
    const id = randomUUID();
    db.prepare(`INSERT INTO feedback_cycles
      (id, scope, scope_id, cycle_number, status, started_at, passport_json, recommendations_json, summary_json)
      VALUES (?, ?, ?, ?, 'active', ?, '[]', '[]', NULL)`)
      .run(id, scope, scopeId, (last.max ?? 0) + 1, nowIso());
    const created = db.prepare('SELECT * FROM feedback_cycles WHERE id = ?').get(id) as FeedbackCycleRow;
    return mapCycle(created);
  }).immediate();
}

export function getCycle(cycleId: string): FeedbackCycle | null {
  const row = getDb().prepare('SELECT * FROM feedback_cycles WHERE id = ?').get(cycleId) as FeedbackCycleRow | undefined;
  return row ? mapCycle(row) : null;
}

/** All cycles of a scope, newest first. */
export function listCycles(scope: FeedbackScope, scopeId: string): FeedbackCycle[] {
  const rows = getDb().prepare(`SELECT * FROM feedback_cycles
    WHERE scope = ? AND scope_id = ? ORDER BY cycle_number DESC`).all(scope, scopeId) as FeedbackCycleRow[];
  return rows.map(mapCycle);
}

/** All cycles across every scope, used by retention to build the recent-cycle windows. */
export function listAllCycles(): FeedbackCycle[] {
  const rows = getDb().prepare(`SELECT * FROM feedback_cycles
    ORDER BY scope ASC, scope_id ASC, cycle_number DESC`).all() as FeedbackCycleRow[];
  return rows.map(mapCycle);
}

export function updateCyclePassport(cycleId: string, passport: CyclePassportEntry[]): boolean {
  return getDb().prepare('UPDATE feedback_cycles SET passport_json = ? WHERE id = ?')
    .run(JSON.stringify(passport), cycleId).changes > 0;
}

export function updateCycleRecommendations(cycleId: string, recommendations: CycleRecommendation[]): boolean {
  return getDb().prepare('UPDATE feedback_cycles SET recommendations_json = ? WHERE id = ?')
    .run(JSON.stringify(recommendations), cycleId).changes > 0;
}

export function updateCycleSummary(cycleId: string, summary: CycleMetricsSummary | null): boolean {
  return getDb().prepare('UPDATE feedback_cycles SET summary_json = ? WHERE id = ?')
    .run(summary === null ? null : JSON.stringify(summary), cycleId).changes > 0;
}

/**
 * Closes an active cycle and opens cycle N+1 atomically. Throws a 409 DomainError when the
 * cycle is no longer active or a run is still running in the same scope.
 */
export function closeCycleTransaction(
  cycleId: string,
  passportJson: string | null,
  computeSummary: ComputeCycleSummary,
): CloseCycleTransactionResult {
  const db = getDb();
  return db.transaction(() => {
    const row = db.prepare('SELECT * FROM feedback_cycles WHERE id = ?').get(cycleId) as FeedbackCycleRow | undefined;
    if (!row) throw new DomainError('Feedback cycle not found', 404);
    if (row.status !== 'active') throw new DomainError('Feedback cycle is already closed', 409);
    const running = db.prepare(`SELECT 1 AS found FROM feedback_runs
      WHERE scope = ? AND scope_id = ? AND status = 'running' LIMIT 1`).get(row.scope, row.scope_id);
    if (running) throw new DomainError('A feedback run is still running for this scope', 409);
    const now = nowIso();
    const finalPassportJson = passportJson ?? row.passport_json;
    const closedCycle = mapCycle({ ...row, status: 'closed', closed_at: now, passport_json: finalPassportJson });
    const computed = computeSummary(closedCycle);
    const summaryJson = computed === null || computed === undefined
      ? null
      : typeof computed === 'string' ? computed : JSON.stringify(computed);
    db.prepare(`UPDATE feedback_cycles
      SET status = 'closed', closed_at = ?, passport_json = ?, summary_json = ?
      WHERE id = ? AND status = 'active'`).run(now, finalPassportJson, summaryJson, cycleId);
    closedCycle.summary = summaryJson ? JSON.parse(summaryJson) as CycleMetricsSummary : null;
    const nextId = randomUUID();
    db.prepare(`INSERT INTO feedback_cycles
      (id, scope, scope_id, cycle_number, status, started_at, passport_json, recommendations_json, summary_json)
      VALUES (?, ?, ?, ?, 'active', ?, '[]', '[]', NULL)`)
      .run(nextId, row.scope, row.scope_id, row.cycle_number + 1, now);
    const nextRow = db.prepare('SELECT * FROM feedback_cycles WHERE id = ?').get(nextId) as FeedbackCycleRow;
    return { closed_cycle: closedCycle, next_cycle: mapCycle(nextRow) };
  }).immediate();
}

/** Registers a task in the cycle and merges the model into its used-model list. */
export function upsertCycleTask(cycleId: string, taskId: string, projectId: string, model: string): void {
  const db = getDb();
  const normalized = model.trim();
  db.transaction(() => {
    const existing = db.prepare('SELECT * FROM feedback_cycle_tasks WHERE cycle_id = ? AND task_id = ?')
      .get(cycleId, taskId) as CycleTaskRow | undefined;
    const now = nowIso();
    if (!existing) {
      const models = normalized ? [normalized] : [];
      db.prepare(`INSERT INTO feedback_cycle_tasks
        (cycle_id, task_id, project_id, models_json, first_seen_at, last_seen_at)
        VALUES (?, ?, ?, ?, ?, ?)`).run(cycleId, taskId, projectId, JSON.stringify(models), now, now);
      return;
    }
    const models = parseJsonArray<string>(existing.models_json);
    if (normalized && !models.includes(normalized)) models.push(normalized);
    db.prepare(`UPDATE feedback_cycle_tasks
      SET project_id = ?, models_json = ?, last_seen_at = ?
      WHERE cycle_id = ? AND task_id = ?`).run(projectId, JSON.stringify(models), now, cycleId, taskId);
  }).immediate();
}

/** Tasks working in the cycle, including tasks without remarks (the metrics denominator). */
export function listCycleTasks(cycleId: string): CycleTaskRecord[] {
  const rows = getDb().prepare(`SELECT * FROM feedback_cycle_tasks
    WHERE cycle_id = ? ORDER BY first_seen_at ASC, task_id ASC`).all(cycleId) as CycleTaskRow[];
  return rows.map(mapCycleTask);
}
