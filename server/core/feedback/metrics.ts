import type {
  CategoryRegressionRow,
  CycleMetricsSummary,
  CycleMetricsSummaryWithBasis,
  CyclePassportEntry,
  FeedbackCard,
  FeedbackComparison,
  FeedbackCycle,
  FeedbackEffectStatus,
  FeedbackStage,
  PassportEffectRow,
} from '../../models/feedback';

const STAGES: readonly FeedbackStage[] = ['architecture', 'planning', 'implementation', 'review', 'qa'];
const EPSILON = 1e-9;

export interface CycleTaskUsage {
  task_id: string;
  models?: string[];
}

export interface ComputeComparisonInput {
  baselineCycle: FeedbackCycle;
  activeCycle: FeedbackCycle;
  activeSummary: CycleMetricsSummary;
  activeCards: FeedbackCard[];
  baselineCards: FeedbackCard[];
  minSampleTasks: number;
}

function compareStrings(a: string, b: string): number {
  if (a < b) return -1;
  if (a > b) return 1;
  return 0;
}

function ratio(count: number, total: number): number {
  return total > 0 ? count / total : 0;
}

function emptyStageCounts(): Record<FeedbackStage, number> {
  const counts = {} as Record<FeedbackStage, number>;
  for (const stage of STAGES) counts[stage] = 0;
  return counts;
}

function addModel(counts: Map<string, number>, model: string | null | undefined): void {
  const normalized = model?.trim();
  if (!normalized) return;
  counts.set(normalized, (counts.get(normalized) ?? 0) + 1);
}

/** Unique models ordered by frequency (the primary model first), then alphabetically. */
function sortedModels(counts: Map<string, number>): string[] {
  return [...counts.entries()]
    .sort((a, b) => (b[1] - a[1]) || compareStrings(a[0], b[0]))
    .map(([model]) => model);
}

function countAffectedTasks(cards: FeedbackCard[], targets: Set<string>): number {
  if (targets.size === 0) return 0;
  const tasks = new Set<string>();
  for (const card of cards) {
    if (!card.task_id) continue;
    if (targets.has(card.category)) tasks.add(card.task_id);
  }
  return tasks.size;
}

function relativeIncreaseAtLeast(before: number, after: number, threshold: number): boolean {
  if (after <= before + EPSILON) return false;
  if (before <= EPSILON) return true;
  return (after - before) / before + EPSILON >= threshold;
}

function relativeDecreaseAtLeast(before: number, after: number, threshold: number): boolean {
  if (after >= before - EPSILON) return false;
  if (before <= EPSILON) return false;
  return (before - after) / before + EPSILON >= threshold;
}

export function computeCycleSummary(cards: FeedbackCard[], cycleTasks: CycleTaskUsage[]): CycleMetricsSummary {
  const taskIds = new Set<string>();
  for (const task of cycleTasks) if (task.task_id) taskIds.add(task.task_id);
  for (const card of cards) if (card.task_id) taskIds.add(card.task_id);
  const tasksCount = taskIds.size;

  const byStage = emptyStageCounts();
  const categories = new Map<string, { count: number; tasks: Set<string> }>();
  const modelCounts = new Map<string, number>();
  let criticalCount = 0;
  let gitlabCount = 0;

  for (const card of cards) {
    byStage[card.stage] += 1;
    if (card.severity === 'blocker') criticalCount += 1;
    if (card.source === 'gitlab') gitlabCount += 1;
    const category = categories.get(card.category) ?? { count: 0, tasks: new Set<string>() };
    category.count += 1;
    if (card.task_id) category.tasks.add(card.task_id);
    categories.set(card.category, category);
    addModel(modelCounts, card.model);
  }
  for (const task of cycleTasks) {
    for (const model of task.models ?? []) addModel(modelCounts, model);
  }

  const byCategory: Record<string, { count: number; task_count: number }> = {};
  for (const name of [...categories.keys()].sort(compareStrings)) {
    const category = categories.get(name)!;
    byCategory[name] = { count: category.count, task_count: category.tasks.size };
  }

  return {
    tasks_count: tasksCount,
    remarks_total: cards.length,
    remarks_per_task: ratio(cards.length, tasksCount),
    critical_count: criticalCount,
    critical_share: ratio(criticalCount, cards.length),
    by_stage: byStage,
    gitlab_count: gitlabCount,
    by_category: byCategory,
    models_used: sortedModels(modelCounts),
  };
}

/**
 * Freezes a closed cycle's summary together with the per-passport affected task counts, so
 * comparison stays correct after the baseline cycle's cards leave retention storage.
 */
export function computeCycleSummaryWithBasis(
  cards: FeedbackCard[],
  cycleTasks: CycleTaskUsage[],
  passport: CyclePassportEntry[],
): CycleMetricsSummaryWithBasis {
  const summary = computeCycleSummary(cards, cycleTasks);
  const passportCounts: Record<string, number> = {};
  for (const entry of passport) {
    passportCounts[entry.id] = countAffectedTasks(cards, new Set(entry.target_categories));
  }
  return { ...summary, comparison_basis: { passport_counts: passportCounts } };
}

/**
 * Deterministic "before → after" comparison. `before` comes from the frozen summary of the
 * baseline cycle; `before_count`/`after_count` of passport effects are affected task counts,
 * while regression rows store category card counts.
 */
export function computeComparison(input: ComputeComparisonInput): FeedbackComparison {
  const { baselineCycle, activeCycle, activeSummary, activeCards, baselineCards, minSampleTasks } = input;
  const beforeSummary = baselineCycle.summary ?? computeCycleSummary(baselineCards, []);
  const afterSummary = activeSummary;
  const comparisonBasis = (beforeSummary as CycleMetricsSummaryWithBasis).comparison_basis;
  const baselineComplete = baselineCards.length >= beforeSummary.remarks_total;
  const sampleStatus: FeedbackComparison['sample_status'] = afterSummary.tasks_count < minSampleTasks
    ? 'low_data'
    : 'sufficient';

  const targetCategories = new Set<string>();
  for (const entry of baselineCycle.passport) {
    for (const category of entry.target_categories) {
      if (category) targetCategories.add(category);
    }
  }

  const categories = new Set<string>(Object.keys(beforeSummary.by_category));
  for (const card of activeCards) categories.add(card.category);

  const regressions: CategoryRegressionRow[] = [];
  for (const category of [...categories].sort(compareStrings)) {
    if (targetCategories.has(category)) continue;
    const beforeCount = beforeSummary.by_category[category]?.count ?? 0;
    const afterCount = activeCards.filter(card => card.category === category).length;
    const beforePerTask = ratio(beforeCount, beforeSummary.tasks_count);
    const afterPerTask = ratio(afterCount, afterSummary.tasks_count);
    const cardDelta = afterCount - beforeCount;
    if (cardDelta >= 2 && relativeIncreaseAtLeast(beforePerTask, afterPerTask, 0.25)) {
      regressions.push({
        category,
        before_per_task: beforePerTask,
        after_per_task: afterPerTask,
        before_count: beforeCount,
        after_count: afterCount,
      });
    }
  }

  const passportEffects: PassportEffectRow[] = baselineCycle.passport.map(entry => {
    const targets = new Set(entry.target_categories);
    const storedBeforeCount = comparisonBasis?.passport_counts?.[entry.id];
    const beforeCount = typeof storedBeforeCount === 'number'
      ? storedBeforeCount
      : baselineComplete ? countAffectedTasks(baselineCards, targets) : null;
    const afterCount = countAffectedTasks(activeCards, targets);
    const beforeRate = ratio(beforeCount ?? 0, beforeSummary.tasks_count);
    const afterRate = ratio(afterCount, afterSummary.tasks_count);
    let status: FeedbackEffectStatus;
    if (sampleStatus === 'low_data' || beforeCount === null) {
      status = 'low_data';
    } else if (
      relativeIncreaseAtLeast(beforeRate, afterRate, 0.2)
      || afterRate - beforeRate + EPSILON >= 0.1
    ) {
      status = 'regression';
    } else if (
      regressions.length === 0
      && (
        relativeDecreaseAtLeast(beforeRate, afterRate, 0.25)
        || beforeRate - afterRate + EPSILON >= 0.15
      )
    ) {
      status = 'improved';
    } else {
      status = 'no_effect';
    }
    return {
      entry,
      before_rate: beforeRate,
      after_rate: afterRate,
      before_count: beforeCount ?? 0,
      after_count: afterCount,
      status,
    };
  });

  const modelsBefore = [...beforeSummary.models_used];
  const modelsAfter = [...afterSummary.models_used];
  const primaryBefore = modelsBefore[0] ?? '';
  const primaryAfter = modelsAfter[0] ?? '';
  const modelChanged = Boolean(primaryBefore && primaryAfter && primaryBefore !== primaryAfter);

  return {
    baseline_cycle_id: baselineCycle.id,
    baseline_cycle_number: baselineCycle.cycle_number,
    sample_status: sampleStatus,
    min_sample_tasks: minSampleTasks,
    model_changed: modelChanged,
    models_before: modelsBefore,
    models_after: modelsAfter,
    before: beforeSummary,
    after: afterSummary,
    passport_effects: passportEffects,
    regressions,
  };
}
