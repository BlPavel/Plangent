import {
  getCardsForSession,
  getDigestForSession,
  getRawBatchForSession,
  recordRecommendationForSession,
  submitExtractionForSession,
} from '../../../core/feedback';
import type { FeedbackStage } from '../../../models/feedback';
import type { AgentSession } from '../../../core/agents';
import { defineTools, type ToolEvent } from './types';

const definitions = {
  get_feedback_raw_batch: {
    description: 'Read up to limit (default 25, max 50) unprocessed feedback signals of this session scope, oldest first, with the current category vocabulary and remaining unprocessed count. Call repeatedly until items is empty.',
    fields: { limit: { type: 'integer', minimum: 1, maximum: 50 } },
  },
  submit_feedback_extraction: {
    description: 'Save one extraction batch for the session scope. Every raw_id must belong to this scope and appear either in cards or in noise_raw_ids. Cards inherit raw metadata and retain the cycle binding of the raw record.',
    fields: {
      cards: {
        type: 'array',
        items: {
          type: 'object', additionalProperties: false,
          required: ['raw_id', 'category', 'severity', 'what_wrong', 'expected'],
          properties: {
            raw_id: { type: 'string' },
            category: { type: 'string' },
            severity: { type: 'string', enum: ['blocker', 'major', 'minor'] },
            what_wrong: { type: 'string' },
            expected: { type: 'string' },
          },
        },
      },
      noise_raw_ids: { type: 'array', items: { type: 'string' } },
    },
  },
  get_feedback_digest: {
    description: 'Read the compact analyzer digest of the active cycle: category clusters with representative examples, watchlist_singletons, deterministic "before → after" comparison, passport effects and recommendations.',
    fields: { baseline_cycle_id: { type: 'string' } },
  },
  get_feedback_cards: {
    description: 'Load concrete cards of the active cycle on demand, optionally filtered by category and stage.',
    fields: {
      category: { type: 'string' },
      stage: { type: 'string', enum: ['architecture', 'planning', 'implementation', 'review', 'qa'] },
      limit: { type: 'integer', minimum: 1, maximum: 100 },
    },
  },
  record_cycle_recommendation: {
    description: 'Record an external recommendation (linter, CI, process or tooling) in the active cycle for the developer.',
    fields: {
      kind: { type: 'string', enum: ['linter', 'ci', 'process', 'tooling'] },
      title: { type: 'string' },
      detail: { type: 'string' },
      categories: { type: 'array', items: { type: 'string' } },
    },
  },
};

async function handle(name: keyof typeof definitions, session: AgentSession, args: Record<string, unknown>, emit: ToolEvent) {
  if (name === 'get_feedback_raw_batch') {
    return getRawBatchForSession(session, args.limit as number | undefined);
  }
  if (name === 'submit_feedback_extraction') {
    const result = submitExtractionForSession(session, {
      cards: args.cards,
      noise_raw_ids: args.noise_raw_ids,
    });
    emit(name, { summary: `Разобрано карточек: ${result.created}, шума: ${result.noise}`, ...result });
    return result;
  }
  if (name === 'get_feedback_digest') {
    if (args.baseline_cycle_id !== undefined && typeof args.baseline_cycle_id !== 'string') {
      throw new Error('Invalid baseline_cycle_id');
    }
    return getDigestForSession(session, args.baseline_cycle_id as string | undefined);
  }
  if (name === 'get_feedback_cards') {
    return getCardsForSession(session, {
      category: args.category as string | undefined,
      stage: args.stage as FeedbackStage | undefined,
      limit: args.limit as number | undefined,
    });
  }
  const recommendation = recordRecommendationForSession(session, {
    kind: args.kind as Parameters<typeof recordRecommendationForSession>[1]['kind'],
    title: args.title as string,
    detail: args.detail as string,
    categories: args.categories as string[],
  });
  emit(name, { summary: `Рекомендация добавлена: ${recommendation.title}`, recommendation_id: recommendation.id });
  return recommendation;
}

export const tools = defineTools(definitions, {
  get_feedback_raw_batch: { roles: { 'feedback-extractor': 0 }, required: [], validateStrings: [] },
  submit_feedback_extraction: { roles: { 'feedback-extractor': 1 }, required: ['cards', 'noise_raw_ids'], validateStrings: [] },
  get_feedback_digest: { roles: { 'feedback-analyzer': 0 }, required: [], validateStrings: [] },
  get_feedback_cards: { roles: { 'feedback-analyzer': 1 }, required: [], validateStrings: [] },
  record_cycle_recommendation: { roles: { 'feedback-analyzer': 2 }, required: ['kind', 'title', 'detail', 'categories'], validateStrings: [] },
}, handle);
