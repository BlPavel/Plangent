import { randomUUID } from 'node:crypto';
import { getDb } from '../../schema';
import type { FeedbackScope, FeedbackSource, FeedbackStage, RawFeedbackRecord } from '../../../../models/feedback';

export const CONFIRMED_FEEDBACK_MARKER = '[confirmed: implement]';

export interface RawFeedbackInsert {
  id?: string;
  project_id: string;
  group_id?: string | null;
  task_id?: string | null;
  stage: FeedbackStage;
  source: FeedbackSource;
  agent_id?: string;
  model?: string;
  origin_ref: string;
  developer_text: string;
  agent_context?: string;
  project_cycle_id?: string | null;
  group_cycle_id?: string | null;
  created_at?: string;
}

interface RawFeedbackRow {
  id: string;
  project_id: string;
  group_id: string | null;
  task_id: string | null;
  stage: FeedbackStage;
  source: FeedbackSource;
  agent_id: string;
  model: string;
  origin_ref: string;
  developer_text: string;
  agent_context: string;
  project_cycle_id: string | null;
  group_cycle_id: string | null;
  processed: number;
  processed_at: string | null;
  created_at: string;
}

const UNPROCESSED_RAW_TTL_MS = 180 * 24 * 60 * 60 * 1000;

function nowIso(): string {
  return new Date().toISOString();
}

function scopeCondition(scope: FeedbackScope): string {
  return scope === 'project' ? 'project_id = ?' : 'group_id = ?';
}

function mapRaw(row: RawFeedbackRow): RawFeedbackRecord {
  return { ...row, processed: row.processed ? 1 : 0 };
}

function confirmedText(text: string): string {
  if (!text.trim()) return CONFIRMED_FEEDBACK_MARKER;
  return text.includes(CONFIRMED_FEEDBACK_MARKER)
    ? text
    : `${CONFIRMED_FEEDBACK_MARKER}\n${text}`;
}

/** Inserts a raw feedback signal once; a duplicate `origin_ref` is ignored. */
export function insertRawFeedback(record: RawFeedbackInsert): boolean {
  const result = getDb().prepare(`INSERT OR IGNORE INTO feedback_raw
    (id, project_id, group_id, task_id, stage, source, agent_id, model, origin_ref,
     developer_text, agent_context, project_cycle_id, group_cycle_id, created_at)
    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`).run(
    record.id ?? randomUUID(),
    record.project_id,
    record.group_id ?? null,
    record.task_id ?? null,
    record.stage,
    record.source,
    record.agent_id ?? '',
    record.model ?? '',
    record.origin_ref,
    record.developer_text,
    record.agent_context ?? '',
    record.project_cycle_id ?? null,
    record.group_cycle_id ?? null,
    record.created_at ?? nowIso(),
  );
  return result.changes > 0;
}

/**
 * Inserts an unprocessed raw signal or updates the existing unprocessed row with the same
 * origin_ref. A row that already produced cards or noise (processed = 1) stays unchanged.
 */
export function syncUnprocessedRaw(record: RawFeedbackInsert): boolean {
  const db = getDb();
  return db.transaction(() => {
    const existing = db.prepare('SELECT id, processed FROM feedback_raw WHERE origin_ref = ?')
      .get(record.origin_ref) as { id: string; processed: number } | undefined;
    if (!existing) {
      const result = db.prepare(`INSERT OR IGNORE INTO feedback_raw
        (id, project_id, group_id, task_id, stage, source, agent_id, model, origin_ref,
         developer_text, agent_context, project_cycle_id, group_cycle_id, created_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`).run(
        record.id ?? randomUUID(),
        record.project_id,
        record.group_id ?? null,
        record.task_id ?? null,
        record.stage,
        record.source,
        record.agent_id ?? '',
        record.model ?? '',
        record.origin_ref,
        record.developer_text,
        record.agent_context ?? '',
        record.project_cycle_id ?? null,
        record.group_cycle_id ?? null,
        record.created_at ?? nowIso(),
      );
      return result.changes > 0;
    }
    if (existing.processed !== 0) return false;
    const result = db.prepare(`UPDATE feedback_raw
      SET project_id = ?, group_id = ?, task_id = ?, stage = ?, source = ?, agent_id = ?, model = ?,
          developer_text = ?, agent_context = ?, project_cycle_id = ?, group_cycle_id = ?
      WHERE id = ? AND processed = 0`).run(
      record.project_id,
      record.group_id ?? null,
      record.task_id ?? null,
      record.stage,
      record.source,
      record.agent_id ?? '',
      record.model ?? '',
      record.developer_text,
      record.agent_context ?? '',
      record.project_cycle_id ?? null,
      record.group_cycle_id ?? null,
      existing.id,
    );
    return result.changes > 0;
  }).immediate();
}

/**
 * Confirms a GitLab remark:
 * - an unprocessed row updates its text/context and keeps its queue position;
 * - a processed row without cards is returned to the queue with the current cycle binding;
 * - a processed row that produced cards stays unchanged;
 * - a missing row is inserted.
 */
export function upsertConfirmedRaw(record: RawFeedbackInsert): boolean {
  const db = getDb();
  return db.transaction(() => {
    const existing = db.prepare('SELECT * FROM feedback_raw WHERE origin_ref = ?').get(record.origin_ref) as RawFeedbackRow | undefined;
    const developerText = confirmedText(record.developer_text);
    if (!existing) {
      db.prepare(`INSERT INTO feedback_raw
        (id, project_id, group_id, task_id, stage, source, agent_id, model, origin_ref,
         developer_text, agent_context, project_cycle_id, group_cycle_id, created_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`).run(
        record.id ?? randomUUID(),
        record.project_id,
        record.group_id ?? null,
        record.task_id ?? null,
        record.stage,
        record.source,
        record.agent_id ?? '',
        record.model ?? '',
        record.origin_ref,
        developerText,
        record.agent_context ?? '',
        record.project_cycle_id ?? null,
        record.group_cycle_id ?? null,
        record.created_at ?? nowIso(),
      );
      return true;
    }
    if (existing.processed === 0) {
      db.prepare('UPDATE feedback_raw SET developer_text = ?, agent_context = ? WHERE id = ?')
        .run(developerText, record.agent_context ?? existing.agent_context, existing.id);
      return true;
    }
    const card = db.prepare('SELECT 1 AS found FROM feedback_cards WHERE raw_id = ? LIMIT 1').get(existing.id);
    if (card) return false;
    db.prepare(`UPDATE feedback_raw
      SET developer_text = ?, agent_context = ?, project_cycle_id = ?, group_cycle_id = ?,
          processed = 0, processed_at = NULL
      WHERE id = ?`).run(
      developerText,
      record.agent_context ?? existing.agent_context,
      record.project_cycle_id ?? null,
      record.group_cycle_id ?? null,
      existing.id,
    );
    return true;
  }).immediate();
}

/** Removes an unprocessed signal, e.g. when the developer rejects a review remark. */
export function deleteUnprocessedRawByOrigin(originRef: string): boolean {
  return getDb().prepare('DELETE FROM feedback_raw WHERE origin_ref = ? AND processed = 0').run(originRef).changes > 0;
}

/** Reads one raw record by id. */
export function getRawFeedback(id: string): RawFeedbackRecord | null {
  const row = getDb().prepare('SELECT * FROM feedback_raw WHERE id = ?').get(id) as RawFeedbackRow | undefined;
  return row ? mapRaw(row) : null;
}

/** Reads raw records by id; used to validate that submitted raw ids belong to a session scope. */
export function listRawFeedbackByIds(ids: string[]): RawFeedbackRecord[] {
  const unique = [...new Set(ids)];
  if (!unique.length) return [];
  const placeholders = unique.map(() => '?').join(', ');
  const rows = getDb().prepare(`SELECT * FROM feedback_raw WHERE id IN (${placeholders}) ORDER BY created_at ASC, rowid ASC`).all(...unique) as RawFeedbackRow[];
  return rows.map(mapRaw);
}

/** Returns unprocessed raw records of the scope, oldest first. */
export function getRawBatch(scope: FeedbackScope, scopeId: string, limit: number): RawFeedbackRecord[] {
  const safeLimit = Math.floor(limit);
  if (!Number.isFinite(safeLimit) || safeLimit <= 0) return [];
  const rows = getDb().prepare(`SELECT * FROM feedback_raw
    WHERE processed = 0 AND ${scopeCondition(scope)}
    ORDER BY created_at ASC, rowid ASC LIMIT ?`).all(scopeId, safeLimit) as RawFeedbackRow[];
  return rows.map(mapRaw);
}

/** Number of unprocessed raw records in the scope. */
export function countUnprocessedRaw(scope: FeedbackScope, scopeId: string): number {
  const row = getDb().prepare(`SELECT count(*) AS count FROM feedback_raw
    WHERE processed = 0 AND ${scopeCondition(scope)}`).get(scopeId) as { count: number };
  return row.count;
}

/** Deletes processed raw records captured or processed at/before the cutoff. */
export function deleteProcessedRawOlderThan(cutoff: string): number {
  return getDb().prepare(`DELETE FROM feedback_raw
    WHERE processed = 1 AND min(created_at, coalesce(processed_at, created_at)) <= ?`).run(cutoff).changes;
}

/** Deletes unprocessed raw records captured at/before the cutoff. */
export function deleteUnprocessedRawOlderThan(cutoff: string): number {
  return getDb().prepare('DELETE FROM feedback_raw WHERE processed = 0 AND created_at <= ?').run(cutoff).changes;
}

/**
 * Cleans the raw buffer: processed rows older than `processedCutoff` and unprocessed rows
 * older than 180 days (or `unprocessedCutoff`, when supplied). Returns the deleted count.
 */
export function cleanupRawFeedback(processedCutoff: string, unprocessedCutoff?: string): number {
  const unprocessed = unprocessedCutoff ?? new Date(Date.now() - UNPROCESSED_RAW_TTL_MS).toISOString();
  return getDb().transaction(() =>
    deleteProcessedRawOlderThan(processedCutoff) + deleteUnprocessedRawOlderThan(unprocessed),
  ).immediate();
}
