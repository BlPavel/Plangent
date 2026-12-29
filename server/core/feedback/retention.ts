import type { FeedbackCycle } from '../../models/feedback';
import {
  cleanupRawFeedback,
  listAllCycles,
  pruneFeedbackCards,
} from '../../infrastructure/db/repositories/feedback';
import { getFeedbackSettings } from './settings';

const DAY_MS = 24 * 60 * 60 * 1000;
const UNPROCESSED_RAW_TTL_DAYS = 180;
const HARD_CARD_TTL_DAYS = 180;
const KEPT_CLOSED_CYCLES = 2;

/**
 * Applies the retention policy: processed raw is removed after the global `raw_buffer_days`,
 * unprocessed raw after 180 days, and cards leave once they fall outside the active plus two
 * last closed cycle window of both their project and group (or exceed 180 days). Cycles stay.
 */
export function runRetentionCleanup(): { deletedRaw: number; deletedCards: number } {
  const now = Date.now();
  const rawBufferDays = Math.max(0, getFeedbackSettings('global').values.raw_buffer_days);
  const processedCutoff = new Date(now - rawBufferDays * DAY_MS).toISOString();
  const unprocessedCutoff = new Date(now - UNPROCESSED_RAW_TTL_DAYS * DAY_MS).toISOString();
  const deletedRaw = cleanupRawFeedback(processedCutoff, unprocessedCutoff);

  const cycles = listAllCycles();
  const groups = new Map<string, FeedbackCycle[]>();
  for (const cycle of cycles) {
    const key = `${cycle.scope}:${cycle.scope_id}`;
    const list = groups.get(key);
    if (list) list.push(cycle);
    else groups.set(key, [cycle]);
  }
  const keepProjectCycleIds: string[] = [];
  const keepGroupCycleIds: string[] = [];
  for (const list of groups.values()) {
    const sorted = [...list].sort((a, b) => b.cycle_number - a.cycle_number);
    const active = sorted.filter(cycle => cycle.status === 'active');
    const closed = sorted
      .filter(cycle => cycle.status === 'closed')
      .slice(0, KEPT_CLOSED_CYCLES);
    const keepIds = [...active, ...closed].map(cycle => cycle.id);
    if (sorted[0]?.scope === 'group') keepGroupCycleIds.push(...keepIds);
    else keepProjectCycleIds.push(...keepIds);
  }
  const cardCutoff = new Date(now - HARD_CARD_TTL_DAYS * DAY_MS).toISOString();
  const deletedCards = pruneFeedbackCards({
    cutoff: cardCutoff,
    keepProjectCycleIds,
    keepGroupCycleIds,
  });
  return { deletedRaw, deletedCards };
}
