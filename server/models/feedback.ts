import type {
  CycleMetricsSummary,
  CycleRecommendation,
  FeedbackAgentSelection,
  FeedbackCard,
  FeedbackComparison,
  FeedbackCycle,
  FeedbackRunKind,
  FeedbackScope,
  FeedbackSeverity,
  FeedbackSource,
  FeedbackStage,
} from '@contracts';

export type * from '@contracts';

/** Frozen inputs the deterministic comparison needs after baseline cards are pruned. */
export interface CycleComparisonBasis {
  passport_counts: Record<string, number>;
}

/** Summary persisted in `feedback_cycles.summary_json`, with its comparison basis. */
export type CycleMetricsSummaryWithBasis = CycleMetricsSummary & {
  comparison_basis?: CycleComparisonBasis;
};

/** A row of `feedback_raw`: one collected signal before extraction. */
export interface RawFeedbackRecord {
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
  processed: 0 | 1;
  processed_at: string | null;
  created_at: string;
}

/** Compact raw item returned to the extractor MCP tool. */
export type RawFeedbackItem = Pick<RawFeedbackRecord,
  'id' | 'project_id' | 'group_id' | 'task_id' | 'stage' | 'source' | 'agent_id' | 'model' |
  'developer_text' | 'agent_context' | 'created_at'>;

/** One card as produced by the lightweight extractor model. */
export interface ExtractedCardInput {
  raw_id: string;
  category: string;
  severity: FeedbackSeverity;
  what_wrong: string;
  expected: string;
}

/** Card row ready to insert into `feedback_cards`; the card copies the raw record metadata. */
export interface FeedbackCardDraft extends Omit<FeedbackCard, 'id' | 'created_at'> {
  raw_id: string;
}

/** Input of `POST /api/feedback/runs` and `startFeedbackRun`. */
export interface StartFeedbackRunInput {
  scope: FeedbackScope;
  scopeId: string;
  kind: FeedbackRunKind;
  extractor?: FeedbackAgentSelection;
  analyzer?: FeedbackAgentSelection;
}

/** Aggregated category cluster of the analyzer digest with representative examples. */
export interface FeedbackDigestCluster {
  category: string;
  count: number;
  task_count: number;
  critical_count: number;
  project_count: number;
  by_stage: Record<FeedbackStage, number>;
  examples: FeedbackCard[];
}

/** A project participating in the scope of a group-level digest. */
export interface FeedbackDigestScopeProject {
  id: string;
  name: string;
}

/** Compact summary passed to the heavy analyzer model. */
export interface FeedbackDigest {
  cycle: FeedbackCycle;
  comparison: FeedbackComparison | null;
  clusters: FeedbackDigestCluster[];
  watchlist_singletons: FeedbackCard[];
  recommendations: CycleRecommendation[];
  scope_projects: FeedbackDigestScopeProject[];
}
