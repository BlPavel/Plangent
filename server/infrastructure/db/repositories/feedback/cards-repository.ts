import { randomUUID } from 'node:crypto';
import { getDb } from '../../schema';
import type { FeedbackCard, FeedbackCardDraft, FeedbackScope, FeedbackStage } from '../../../../models/feedback';

export interface CommitExtractionBatchResult {
  created: number;
  noise: number;
  claimedRawIds: string[];
  affectedCycleIds: string[];
}

export interface FeedbackCardFilter {
  scope: FeedbackScope;
  scopeId: string;
  cycleId?: string;
  category?: string;
  stage?: FeedbackStage;
}

export interface PruneFeedbackCardsInput {
  cutoff: string;
  keepProjectCycleIds: string[];
  keepGroupCycleIds: string[];
}

const CARD_COLUMNS = `id, project_id, group_id, task_id, stage, source, agent_id, model, category,
  severity, what_wrong, expected, project_cycle_id, group_cycle_id, created_at`;

function cardConditions(filter: FeedbackCardFilter): { where: string; params: string[] } {
  const conditions: string[] = [];
  const params: string[] = [];
  conditions.push(filter.scope === 'project' ? 'project_id = ?' : 'group_id = ?');
  params.push(filter.scopeId);
  if (filter.cycleId) {
    conditions.push(filter.scope === 'project' ? 'project_cycle_id = ?' : 'group_cycle_id = ?');
    params.push(filter.cycleId);
  }
  if (filter.category) {
    conditions.push('category = ?');
    params.push(filter.category);
  }
  if (filter.stage) {
    conditions.push('stage = ?');
    params.push(filter.stage);
  }
  return { where: conditions.join(' AND '), params };
}

/**
 * Atomically claims the still-unprocessed raw ids and inserts cards only for those claimed
 * raw records. Repeating the same batch or overlapping project/group runs creates no duplicates.
 */
export function commitExtractionBatch(cards: FeedbackCardDraft[], rawIds: string[]): CommitExtractionBatchResult {
  const db = getDb();
  return db.transaction(() => {
    const uniqueRawIds = [...new Set(rawIds)];
    let claimedRawIds: string[] = [];
    if (uniqueRawIds.length) {
      const placeholders = uniqueRawIds.map(() => '?').join(', ');
      const rows = db.prepare(`SELECT id FROM feedback_raw
        WHERE processed = 0 AND id IN (${placeholders})`).all(...uniqueRawIds) as { id: string }[];
      const unprocessed = new Set(rows.map(row => row.id));
      claimedRawIds = uniqueRawIds.filter(id => unprocessed.has(id));
      if (claimedRawIds.length) {
        const claimedPlaceholders = claimedRawIds.map(() => '?').join(', ');
        db.prepare(`UPDATE feedback_raw
          SET processed = 1, processed_at = ?
          WHERE processed = 0 AND id IN (${claimedPlaceholders})`).run(new Date().toISOString(), ...claimedRawIds);
      }
    }
    const claimed = new Set(claimedRawIds);
    const batchCards = cards.filter(card => claimed.has(card.raw_id));
    const createdAt = new Date().toISOString();
    const insert = db.prepare(`INSERT INTO feedback_cards
      (id, raw_id, project_id, group_id, task_id, stage, source, agent_id, model, category,
       severity, what_wrong, expected, project_cycle_id, group_cycle_id, created_at)
      VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`);
    const cardRawIds = new Set<string>();
    const affectedCycleIds = new Set<string>();
    for (const card of batchCards) {
      insert.run(
        randomUUID(),
        card.raw_id,
        card.project_id,
        card.group_id,
        card.task_id,
        card.stage,
        card.source,
        card.agent_id,
        card.model,
        card.category,
        card.severity,
        card.what_wrong,
        card.expected,
        card.project_cycle_id,
        card.group_cycle_id,
        createdAt,
      );
      cardRawIds.add(card.raw_id);
      affectedCycleIds.add(card.project_cycle_id);
      if (card.group_cycle_id) affectedCycleIds.add(card.group_cycle_id);
    }
    const noise = claimedRawIds.reduce((count, id) => count + (cardRawIds.has(id) ? 0 : 1), 0);
    return {
      created: batchCards.length,
      noise,
      claimedRawIds,
      affectedCycleIds: [...affectedCycleIds],
    };
  }).immediate();
}

/** Lists cards of a scope (project or group), optionally narrowed by cycle, category and stage. */
export function listFeedbackCards(filter: FeedbackCardFilter): FeedbackCard[] {
  const { where, params } = cardConditions(filter);
  return getDb().prepare(`SELECT ${CARD_COLUMNS} FROM feedback_cards
    WHERE ${where} ORDER BY created_at ASC, rowid ASC`).all(...params) as FeedbackCard[];
}

/** Whether the raw id already produced at least one card visible in the scope. */
export function hasFeedbackCardForRawInScope(rawId: string, scope: FeedbackScope, scopeId: string): boolean {
  const column = scope === 'project' ? 'project_id' : 'group_id';
  const row = getDb().prepare(`SELECT 1 AS found FROM feedback_cards
    WHERE raw_id = ? AND ${column} = ? LIMIT 1`).get(rawId, scopeId) as { found: number } | undefined;
  return !!row;
}

/** Distinct card categories known in the scope, sorted alphabetically. */
export function listFeedbackCategories(scope: FeedbackScope, scopeId: string, cycleId?: string): string[] {
  const conditions = [scope === 'project' ? 'project_id = ?' : 'group_id = ?'];
  const params = [scopeId];
  if (cycleId) {
    conditions.push(scope === 'project' ? 'project_cycle_id = ?' : 'group_cycle_id = ?');
    params.push(cycleId);
  }
  const rows = getDb().prepare(`SELECT DISTINCT category FROM feedback_cards
    WHERE ${conditions.join(' AND ')} ORDER BY category ASC`).all(...params) as { category: string }[];
  return rows.map(row => row.category);
}

/** Deletes cards at/before the cutoff (the 180-day hard retention bound). */
export function deleteFeedbackCardsBefore(cutoff: string): number {
  return getDb().prepare('DELETE FROM feedback_cards WHERE created_at <= ?').run(cutoff).changes;
}

/**
 * Deletes cards older than the cutoff or outside the recent-cycle windows of both their
 * project and group. A card survives only while it belongs to a kept cycle of at least
 * one of its scopes and is not older than the hard cutoff.
 */
export function pruneFeedbackCards(input: PruneFeedbackCardsInput): number {
  const projectKeep = [...new Set(input.keepProjectCycleIds)];
  const groupKeep = [...new Set(input.keepGroupCycleIds)];
  const projectOutside = projectKeep.length
    ? `project_cycle_id NOT IN (${projectKeep.map(() => '?').join(', ')})`
    : '1 = 1';
  const groupOutside = groupKeep.length
    ? `(group_id IS NULL OR group_cycle_id IS NULL OR group_cycle_id NOT IN (${groupKeep.map(() => '?').join(', ')}))`
    : '1 = 1';
  const sql = `DELETE FROM feedback_cards WHERE created_at <= ? OR (${projectOutside} AND ${groupOutside})`;
  const params = [input.cutoff, ...projectKeep, ...groupKeep];
  return getDb().prepare(sql).run(...params).changes;
}
