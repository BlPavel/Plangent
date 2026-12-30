import type { AgentSession } from '../../models';
import type {
  CycleRecommendation,
  ExtractedCardInput,
  FeedbackCard,
  FeedbackCardDraft,
  FeedbackComparison,
  FeedbackCycle,
  FeedbackDashboard,
  FeedbackDigest,
  FeedbackDigestCluster,
  FeedbackScope,
  FeedbackSeverity,
  FeedbackStage,
  RawFeedbackItem,
} from '../../models/feedback';
import { DomainError } from '../../models/domain-error';
import { getProject, groupMembers } from '../projects';
import {
  commitExtractionBatch,
  countUnprocessedRaw,
  getFeedbackRun,
  getLatestFeedbackRun,
  getRawBatch,
  hasFeedbackCardForRawInScope,
  listCycleTasks,
  listCycles,
  listFeedbackCards,
  listFeedbackCategories,
  listRawFeedbackByIds,
  updateFeedbackRun,
} from '../../infrastructure/db/repositories/feedback';
import { addCycleRecommendation, ensureActiveCycle, refreshClosedCycleSummary, type CycleRecommendationInput } from './cycles';
import { getFeedbackSettings } from './settings';
import { computeComparison, computeCycleSummary } from './metrics';
import { FEEDBACK_CATEGORIES } from './prompts';

export * from './settings';
export * from './cycles';
export * from './metrics';
export * from './retention';
export * from './capture';
export * from './prompts';
export * from './pipeline';
import './chat-contexts';

const FEEDBACK_STAGES: readonly FeedbackStage[] = ['architecture', 'planning', 'implementation', 'review', 'qa'];
const SEVERITIES: readonly FeedbackSeverity[] = ['blocker', 'major', 'minor'];
const DEFAULT_RAW_BATCH_LIMIT = 25;
const MAX_RAW_BATCH_LIMIT = 50;
const DEFAULT_CARDS_LIMIT = 50;
const MAX_CARDS_LIMIT = 100;
const MAX_DIGEST_EXAMPLES = 3;
const SEVERITY_PRIORITY: Record<FeedbackSeverity, number> = { blocker: 0, major: 1, minor: 2 };
const MAX_KNOWN_RAW_IDS_PER_SCOPE = 5000;
const knownRawIdsByScope = new Map<string, Set<string>>();

function scopeIssuedKey(scope: FeedbackScope, scopeId: string): string {
  return `${scope}:${scopeId}`;
}

/** Remembers raw ids already issued or processed in a scope, so a parallel batch can be confirmed after cleanup. */
function rememberKnownRawId(scope: FeedbackScope, scopeId: string, rawId: string): void {
  if (!scopeId || !rawId) return;
  const key = scopeIssuedKey(scope, scopeId);
  let ids = knownRawIdsByScope.get(key);
  if (!ids) {
    ids = new Set<string>();
    knownRawIdsByScope.set(key, ids);
  }
  if (ids.has(rawId)) return;
  ids.add(rawId);
  if (ids.size > MAX_KNOWN_RAW_IDS_PER_SCOPE) {
    const oldest = ids.values().next().value;
    if (typeof oldest === 'string') ids.delete(oldest);
  }
}

function isKnownRawId(scope: FeedbackScope, scopeId: string, rawId: string): boolean {
  return knownRawIdsByScope.get(scopeIssuedKey(scope, scopeId))?.has(rawId) === true;
}

function rememberProcessedRaw(record: ReturnType<typeof listRawFeedbackByIds>[number]): void {
  rememberKnownRawId('project', record.project_id, record.id);
  if (record.group_id) rememberKnownRawId('group', record.group_id, record.id);
}

export interface ListCardsFilter {
  scope: FeedbackScope;
  scopeId: string;
  cycleId?: string;
  category?: string;
  stage?: FeedbackStage;
}

export function listCards(filter: ListCardsFilter): FeedbackCard[] {
  return listFeedbackCards(filter);
}

/** Main-screen summary: active cycle, live metrics, deterministic comparison and history. */
export function getDashboard(scope: FeedbackScope, scopeId: string, baselineCycleId?: string): FeedbackDashboard {
  const activeCycle = ensureActiveCycle(scope, scopeId);
  const history = listCycles(scope, scopeId);
  const activeCards = listFeedbackCards({ scope, scopeId, cycleId: activeCycle.id });
  const activeTasks = listCycleTasks(activeCycle.id);
  const activeSummary = computeCycleSummary(activeCards, activeTasks);
  const unprocessedRawCount = countUnprocessedRaw(scope, scopeId);
  const closedCycles = history.filter(cycle => cycle.status === 'closed');

  let baseline: FeedbackCycle | null;
  if (baselineCycleId) {
    baseline = closedCycles.find(cycle => cycle.id === baselineCycleId) ?? null;
    if (!baseline) throw new DomainError('Baseline feedback cycle not found', 404);
  } else {
    baseline = closedCycles[0] ?? null;
  }

  let comparison: FeedbackComparison | null = null;
  if (baseline) {
    const baselineCards = listFeedbackCards({ scope, scopeId, cycleId: baseline.id });
    const minSampleTasks = getFeedbackSettings(scope, scopeId).values.min_sample_tasks;
    comparison = computeComparison({
      baselineCycle: baseline,
      activeCycle,
      activeSummary,
      activeCards,
      baselineCards,
      minSampleTasks,
    });
  }

  return {
    scope,
    scope_id: scopeId,
    active_cycle: activeCycle,
    active_metrics: activeSummary,
    unprocessed_raw_count: unprocessedRawCount,
    comparison,
    comparable_cycles: closedCycles.map(({ id, cycle_number, started_at, closed_at }) => ({
      id,
      cycle_number,
      started_at,
      closed_at,
    })),
    history,
    latest_run: getLatestFeedbackRun(scope, scopeId),
  };
}

export interface FeedbackSessionScope {
  scope: FeedbackScope;
  scopeId: string;
}

/** The feedback scope stored on a feedback session, falling back to the session's project/group. */
export function feedbackScopeForSession(session: Pick<AgentSession, 'project_id' | 'metadata'>): FeedbackSessionScope {
  const metadata = session.metadata ?? {};
  const scope = metadata.feedback_scope;
  const scopeId = metadata.feedback_scope_id;
  if ((scope === 'project' || scope === 'group') && typeof scopeId === 'string' && scopeId.trim()) {
    return { scope, scopeId: scopeId.trim() };
  }
  if (!session.project_id) throw new DomainError('Feedback is unavailable for a global session', 400);
  const project = getProject(session.project_id);
  if (project?.kind === 'group') return { scope: 'group', scopeId: project.id };
  return { scope: 'project', scopeId: session.project_id };
}

function normalizeLimit(value: unknown, fallback: number, max: number): number {
  if (value === undefined || value === null) return fallback;
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 1) {
    throw new DomainError('limit must be a positive integer', 400);
  }
  return Math.min(Math.floor(value), max);
}

function categoryVocabulary(scope: FeedbackScope, scopeId: string): string[] {
  const existing = listFeedbackCategories(scope, scopeId);
  const known = new Set<string>(FEEDBACK_CATEGORIES);
  return [...FEEDBACK_CATEGORIES, ...existing.filter(category => !known.has(category)).sort()];
}

function toRawFeedbackItem(record: ReturnType<typeof getRawBatch>[number]): RawFeedbackItem {
  return {
    id: record.id,
    project_id: record.project_id,
    group_id: record.group_id,
    task_id: record.task_id,
    stage: record.stage,
    source: record.source,
    agent_id: record.agent_id,
    model: record.model,
    developer_text: record.developer_text,
    agent_context: record.agent_context,
    created_at: record.created_at,
  };
}

/** Extractor tool: unprocessed raw signals of the session scope plus the category vocabulary. */
export function getRawBatchForSession(
  session: Pick<AgentSession, 'project_id' | 'metadata'>,
  limit?: number,
): { items: RawFeedbackItem[]; categories: string[]; remaining: number } {
  const { scope, scopeId } = feedbackScopeForSession(session);
  const safeLimit = normalizeLimit(limit, DEFAULT_RAW_BATCH_LIMIT, MAX_RAW_BATCH_LIMIT);
  const items = getRawBatch(scope, scopeId, safeLimit).map(toRawFeedbackItem);
  for (const item of items) rememberKnownRawId(scope, scopeId, item.id);
  return {
    items,
    categories: categoryVocabulary(scope, scopeId),
    remaining: countUnprocessedRaw(scope, scopeId),
  };
}

function parseExtractedCard(raw: unknown, index: number): ExtractedCardInput {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new DomainError(`Invalid card at index ${index}`, 400);
  }
  const input = raw as Record<string, unknown>;
  const rawId = input.raw_id;
  if (typeof rawId !== 'string' || !rawId.trim()) throw new DomainError(`Invalid raw_id at index ${index}`, 400);
  const category = input.category;
  if (typeof category !== 'string' || !category.trim()) throw new DomainError(`Invalid category at index ${index}`, 400);
  const severity = input.severity;
  if (typeof severity !== 'string' || !(SEVERITIES as readonly string[]).includes(severity)) {
    throw new DomainError(`Invalid severity at index ${index}`, 400);
  }
  const whatWrong = input.what_wrong;
  if (typeof whatWrong !== 'string' || !whatWrong.trim()) throw new DomainError(`Invalid what_wrong at index ${index}`, 400);
  const expected = input.expected;
  if (typeof expected !== 'string' || !expected.trim()) throw new DomainError(`Invalid expected at index ${index}`, 400);
  return {
    raw_id: rawId.trim(),
    category: category.trim(),
    severity: severity as FeedbackSeverity,
    what_wrong: whatWrong,
    expected,
  };
}

export interface SubmitExtractionInput {
  cards?: unknown;
  noise_raw_ids?: unknown;
}

export interface SubmitExtractionResult {
  created: number;
  noise: number;
  remaining: number;
}

/**
 * Extractor tool: saves one extraction batch for the session scope. Raw ids are verified to belong
 * to the scope, cards inherit raw metadata and retain the raw record's cycle binding, and closed
 * affected cycles get their frozen summary refreshed.
 */
export function submitExtractionForSession(
  session: Pick<AgentSession, 'project_id' | 'metadata'>,
  input: SubmitExtractionInput,
): SubmitExtractionResult {
  const { scope, scopeId } = feedbackScopeForSession(session);
  if (!input || typeof input !== 'object' || Array.isArray(input)) {
    throw new DomainError('Invalid extraction payload', 400);
  }
  const rawCards = input.cards ?? [];
  const rawNoise = input.noise_raw_ids ?? [];
  if (!Array.isArray(rawCards)) throw new DomainError('cards must be an array', 400);
  if (!Array.isArray(rawNoise)) throw new DomainError('noise_raw_ids must be an array', 400);
  const cards = rawCards.map((card, index) => parseExtractedCard(card, index));
  const noiseIds = rawNoise.map((rawId, index) => {
    if (typeof rawId !== 'string' || !rawId.trim()) throw new DomainError(`Invalid noise_raw_ids item at index ${index}`, 400);
    return rawId.trim();
  });
  const allIds = [...new Set([...cards.map(card => card.raw_id), ...noiseIds])];
  const records = listRawFeedbackByIds(allIds);
  const byId = new Map(records.map(record => [record.id, record]));
  for (const id of allIds) {
    const record = byId.get(id);
    if (!record) {
      // A parallel extractor may have processed and cleaned this record after issuing it
      // to this batch; confirming it again is a no-op, not an unknown id.
      if (isKnownRawId(scope, scopeId, id) || hasFeedbackCardForRawInScope(id, scope, scopeId)) continue;
      throw new DomainError(`Raw feedback not found: ${id}`, 404);
    }
    const inScope = scope === 'project' ? record.project_id === scopeId : record.group_id === scopeId;
    if (!inScope) throw new DomainError('Raw feedback is outside the session scope', 403);
    if (record.processed === 1) rememberProcessedRaw(record);
  }

  const drafts: FeedbackCardDraft[] = cards.flatMap(card => {
    const record = byId.get(card.raw_id);
    if (!record) return [];
    const projectCycleId = record.project_cycle_id ?? ensureActiveCycle('project', record.project_id).id;
    const groupCycleId = record.group_id
      ? (record.group_cycle_id ?? ensureActiveCycle('group', record.group_id).id)
      : null;
    return [{
      raw_id: record.id,
      project_id: record.project_id,
      group_id: record.group_id,
      task_id: record.task_id,
      stage: record.stage,
      source: record.source,
      agent_id: record.agent_id,
      model: record.model,
      category: card.category,
      severity: card.severity,
      what_wrong: card.what_wrong,
      expected: card.expected,
      project_cycle_id: projectCycleId,
      group_cycle_id: groupCycleId,
    }];
  });

  const result = commitExtractionBatch(drafts, allIds);
  for (const id of result.claimedRawIds) {
    const record = byId.get(id);
    if (record) rememberProcessedRaw(record);
  }
  for (const cycleId of result.affectedCycleIds) {
    refreshClosedCycleSummary(cycleId);
  }
  recordRunExtractionCounters(session, result);
  return {
    created: result.created,
    noise: result.noise,
    remaining: countUnprocessedRaw(scope, scopeId),
  };
}

function recordRunExtractionCounters(
  session: Pick<AgentSession, 'metadata'>,
  result: { claimedRawIds: string[]; created: number; noise: number },
): void {
  const runId = session.metadata?.feedback_run_id;
  if (typeof runId !== 'string' || !runId.trim()) return;
  if (result.claimedRawIds.length === 0 && result.created === 0 && result.noise === 0) return;
  try {
    const run = getFeedbackRun(runId);
    if (!run || run.status !== 'running') return;
    updateFeedbackRun(runId, {
      raw_processed: run.raw_processed + result.claimedRawIds.length,
      cards_created: run.cards_created + result.created,
      noise_filtered: run.noise_filtered + result.noise,
    });
  } catch (error) {
    console.error('[feedback] failed to update feedback run counters:', error);
  }
}

function emptyStageCounts(): Record<FeedbackStage, number> {
  const counts = {} as Record<FeedbackStage, number>;
  for (const stage of FEEDBACK_STAGES) counts[stage] = 0;
  return counts;
}

function compareStrings(a: string, b: string): number {
  if (a < b) return -1;
  if (a > b) return 1;
  return 0;
}

function compareExampleCards(a: FeedbackCard, b: FeedbackCard): number {
  return (SEVERITY_PRIORITY[a.severity] - SEVERITY_PRIORITY[b.severity])
    || compareStrings(a.created_at, b.created_at)
    || compareStrings(a.id, b.id);
}

/** Analyzer tool: compact active-cycle digest with clusters, watchlist and deterministic comparison. */
export function getDigestForSession(
  session: Pick<AgentSession, 'project_id' | 'metadata'>,
  baselineCycleId?: string,
): FeedbackDigest {
  const { scope, scopeId } = feedbackScopeForSession(session);
  if (baselineCycleId !== undefined && (typeof baselineCycleId !== 'string' || !baselineCycleId.trim())) {
    throw new DomainError('Invalid baseline feedback cycle', 400);
  }
  const dashboard = getDashboard(scope, scopeId, baselineCycleId?.trim() || undefined);
  const cycle = dashboard.active_cycle;
  const cards = listFeedbackCards({ scope, scopeId, cycleId: cycle.id });
  const counts = new Map<string, number>();
  for (const card of cards) counts.set(card.category, (counts.get(card.category) ?? 0) + 1);

  const watchlist: FeedbackCard[] = [];
  const clusterCards = new Map<string, FeedbackCard[]>();
  for (const card of cards) {
    if ((counts.get(card.category) ?? 0) === 1 && card.severity !== 'blocker') {
      watchlist.push(card);
      continue;
    }
    const list = clusterCards.get(card.category);
    if (list) list.push(card);
    else clusterCards.set(card.category, [card]);
  }

  const clusters: FeedbackDigestCluster[] = [...clusterCards.entries()].map(([category, list]) => {
    const byStage = emptyStageCounts();
    const tasks = new Set<string>();
    const projects = new Set<string>();
    let criticalCount = 0;
    for (const card of list) {
      byStage[card.stage] += 1;
      if (card.severity === 'blocker') criticalCount += 1;
      if (card.task_id) tasks.add(card.task_id);
      projects.add(card.project_id);
    }
    const examples = [...list].sort(compareExampleCards).slice(0, MAX_DIGEST_EXAMPLES);
    return {
      category,
      count: list.length,
      task_count: tasks.size,
      critical_count: criticalCount,
      project_count: projects.size,
      by_stage: byStage,
      examples,
    };
  }).sort((a, b) => (b.count - a.count)
    || (b.critical_count - a.critical_count)
    || compareStrings(a.category, b.category));

  return {
    cycle,
    comparison: dashboard.comparison,
    clusters,
    watchlist_singletons: watchlist,
    recommendations: cycle.recommendations,
    scope_projects: scope === 'group'
      ? groupMembers(scopeId).map(project => ({ id: project.id, name: project.name }))
      : [],
  };
}

export interface FeedbackCardsQuery {
  category?: string;
  stage?: FeedbackStage;
  limit?: number;
}

/** Analyzer tool: load concrete cards of the active cycle on demand. */
export function getCardsForSession(
  session: Pick<AgentSession, 'project_id' | 'metadata'>,
  filter: FeedbackCardsQuery = {},
): FeedbackCard[] {
  const { scope, scopeId } = feedbackScopeForSession(session);
  if (!filter || typeof filter !== 'object' || Array.isArray(filter)) {
    throw new DomainError('Invalid card filter', 400);
  }
  let category: string | undefined;
  if (filter.category !== undefined) {
    if (typeof filter.category !== 'string') throw new DomainError('category must be a string', 400);
    if (filter.category.trim()) category = filter.category.trim();
  }
  let stage: FeedbackStage | undefined;
  if (filter.stage !== undefined) {
    if (typeof filter.stage !== 'string' || !(FEEDBACK_STAGES as readonly string[]).includes(filter.stage)) {
      throw new DomainError('Invalid feedback stage', 400);
    }
    stage = filter.stage;
  }
  const limit = normalizeLimit(filter.limit, DEFAULT_CARDS_LIMIT, MAX_CARDS_LIMIT);
  const cycle = ensureActiveCycle(scope, scopeId);
  const cards = listFeedbackCards({ scope, scopeId, cycleId: cycle.id, category, stage });
  return cards.slice(0, limit);
}

/** Analyzer tool: add an external recommendation to the active cycle. */
export function recordRecommendationForSession(
  session: Pick<AgentSession, 'project_id' | 'metadata'>,
  input: CycleRecommendationInput,
): CycleRecommendation {
  const { scope, scopeId } = feedbackScopeForSession(session);
  const cycle = ensureActiveCycle(scope, scopeId);
  return addCycleRecommendation(cycle.id, input);
}
