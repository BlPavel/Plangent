import { randomUUID } from 'node:crypto';
import { getDb } from '../../schema';
import { DomainError } from '../../../../models/domain-error';
import type {
  FeedbackRun,
  FeedbackRunKind,
  FeedbackRunStatus,
  FeedbackScope,
} from '../../../../models/feedback';

export interface CreateFeedbackRunInput {
  id?: string;
  scope: FeedbackScope;
  scope_id: string;
  cycle_id: string;
  kind: FeedbackRunKind;
}

export interface FeedbackRunPatch {
  status?: FeedbackRunStatus;
  extract_session_id?: string | null;
  analyze_session_id?: string | null;
  raw_processed?: number;
  cards_created?: number;
  noise_filtered?: number;
  error?: string;
  finished_at?: string | null;
}

interface FeedbackRunRow {
  id: string;
  scope: FeedbackScope;
  scope_id: string;
  cycle_id: string;
  kind: FeedbackRunKind;
  status: FeedbackRunStatus;
  extract_session_id: string | null;
  analyze_session_id: string | null;
  raw_processed: number;
  cards_created: number;
  noise_filtered: number;
  error: string;
  created_at: string;
  finished_at: string | null;
}

const TERMINAL_STATUSES: FeedbackRunStatus[] = ['completed', 'failed', 'cancelled'];

function nowIso(): string {
  return new Date().toISOString();
}

function mapRun(row: FeedbackRunRow): FeedbackRun {
  return row;
}

/**
 * Atomically re-checks that the cycle is active, no other run is running in the scope,
 * and inserts a new running run. Serializes with closeCycleTransaction through the same
 * write lock and scope checks.
 */
export function createRunForActiveCycle(input: CreateFeedbackRunInput): FeedbackRun {
  const db = getDb();
  return db.transaction(() => {
    const cycle = db.prepare('SELECT id, scope, scope_id, status FROM feedback_cycles WHERE id = ?')
      .get(input.cycle_id) as { id: string; scope: FeedbackScope; scope_id: string; status: string } | undefined;
    if (!cycle) throw new DomainError('Feedback cycle not found', 404);
    if (cycle.status !== 'active' || cycle.scope !== input.scope || cycle.scope_id !== input.scope_id) {
      throw new DomainError('Feedback cycle is not active', 409);
    }
    const running = db.prepare(`SELECT 1 AS found FROM feedback_runs
      WHERE scope = ? AND scope_id = ? AND status = 'running' LIMIT 1`).get(input.scope, input.scope_id);
    if (running) throw new DomainError('Feedback run is already running', 409);
    const id = input.id ?? randomUUID();
    db.prepare(`INSERT INTO feedback_runs
      (id, scope, scope_id, cycle_id, kind, status, created_at)
      VALUES (?, ?, ?, ?, ?, 'running', ?)`)
      .run(id, input.scope, input.scope_id, input.cycle_id, input.kind, nowIso());
    return mapRun(db.prepare('SELECT * FROM feedback_runs WHERE id = ?').get(id) as FeedbackRunRow);
  }).immediate();
}

export function getFeedbackRun(runId: string): FeedbackRun | null {
  const row = getDb().prepare('SELECT * FROM feedback_runs WHERE id = ?').get(runId) as FeedbackRunRow | undefined;
  return row ? mapRun(row) : null;
}

/** The currently running run of the scope, if any. */
export function getActiveFeedbackRun(scope: FeedbackScope, scopeId: string): FeedbackRun | null {
  const row = getDb().prepare(`SELECT * FROM feedback_runs
    WHERE scope = ? AND scope_id = ? AND status = 'running'
    ORDER BY created_at DESC, rowid DESC LIMIT 1`).get(scope, scopeId) as FeedbackRunRow | undefined;
  return row ? mapRun(row) : null;
}

/** Updates run fields; terminal statuses set `finished_at` automatically when omitted. */
export function updateFeedbackRun(runId: string, patch: FeedbackRunPatch): FeedbackRun {
  const db = getDb();
  return db.transaction(() => {
    const current = db.prepare('SELECT * FROM feedback_runs WHERE id = ?').get(runId) as FeedbackRunRow | undefined;
    if (!current) throw new DomainError('Feedback run not found', 404);
    const entries: [string, unknown][] = [];
    const add = (column: string, value: unknown) => {
      if (value !== undefined) entries.push([column, value]);
    };
    add('status', patch.status);
    add('extract_session_id', patch.extract_session_id);
    add('analyze_session_id', patch.analyze_session_id);
    add('raw_processed', patch.raw_processed);
    add('cards_created', patch.cards_created);
    add('noise_filtered', patch.noise_filtered);
    add('error', patch.error);
    add('finished_at', patch.finished_at);
    if (patch.status && TERMINAL_STATUSES.includes(patch.status) && patch.finished_at === undefined) {
      entries.push(['finished_at', nowIso()]);
    }
    if (entries.length) {
      db.prepare(`UPDATE feedback_runs SET ${entries.map(([column]) => `${column} = ?`).join(', ')} WHERE id = ?`)
        .run(...entries.map(([, value]) => value), runId);
    }
    return mapRun(db.prepare('SELECT * FROM feedback_runs WHERE id = ?').get(runId) as FeedbackRunRow);
  }).immediate();
}

/** Marks every still-running run as failed, e.g. after an interrupted server restart. */
export function failInterruptedRuns(errorText: string): number {
  return getDb().prepare(`UPDATE feedback_runs
    SET status = 'failed', error = ?, finished_at = ?
    WHERE status = 'running'`).run(errorText, nowIso()).changes;
}

/** Lists runs of a scope (and optionally one cycle), newest first. */
export function listFeedbackRuns(scope: FeedbackScope, scopeId: string, cycleId?: string): FeedbackRun[] {
  const conditions = ['scope = ?', 'scope_id = ?'];
  const params: string[] = [scope, scopeId];
  if (cycleId) {
    conditions.push('cycle_id = ?');
    params.push(cycleId);
  }
  const rows = getDb().prepare(`SELECT * FROM feedback_runs
    WHERE ${conditions.join(' AND ')} ORDER BY created_at DESC, rowid DESC`).all(...params) as FeedbackRunRow[];
  return rows.map(mapRun);
}

export function getLatestFeedbackRun(scope: FeedbackScope, scopeId: string, cycleId?: string): FeedbackRun | null {
  const conditions = ['scope = ?', 'scope_id = ?'];
  const params: string[] = [scope, scopeId];
  if (cycleId) {
    conditions.push('cycle_id = ?');
    params.push(cycleId);
  }
  const row = getDb().prepare(`SELECT * FROM feedback_runs
    WHERE ${conditions.join(' AND ')} ORDER BY created_at DESC, rowid DESC LIMIT 1`).get(...params) as FeedbackRunRow | undefined;
  return row ? mapRun(row) : null;
}
