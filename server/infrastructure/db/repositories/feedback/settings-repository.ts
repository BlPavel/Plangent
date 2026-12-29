import { getDb } from '../../schema';
import type { FeedbackScope } from '../../../../models/feedback';

export type FeedbackSettingsScope = 'global' | FeedbackScope;

/** `app_settings` keys are `feedback_settings` and `feedback_settings:<scopeId>`. */
export function feedbackSettingsKey(scope: FeedbackSettingsScope, scopeId?: string): string {
  if (scope === 'global') return 'feedback_settings';
  if (!scopeId) throw new Error('scopeId is required for scoped feedback settings');
  return `feedback_settings:${scopeId}`;
}

export function readFeedbackSettingsValue(key: string): string | null {
  const row = getDb().prepare('SELECT value FROM app_settings WHERE key = ?').get(key) as { value: string } | undefined;
  return row ? row.value : null;
}

export function writeFeedbackSettingsValue(key: string, json: string): void {
  getDb().prepare(`INSERT INTO app_settings (key, value, updated_at) VALUES (?, ?, datetime('now'))
    ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = datetime('now')`).run(key, json);
}

export function deleteFeedbackSettingsValue(key: string): boolean {
  return getDb().prepare('DELETE FROM app_settings WHERE key = ?').run(key).changes > 0;
}

/** Reads the JSON string stored for a level without going through Rust `plangent-settings`. */
export function readFeedbackSettingsJson(scope: FeedbackSettingsScope, scopeId?: string): string | null {
  return readFeedbackSettingsValue(feedbackSettingsKey(scope, scopeId));
}

export function writeFeedbackSettingsJson(scope: FeedbackSettingsScope, scopeId: string | undefined, json: string): void {
  writeFeedbackSettingsValue(feedbackSettingsKey(scope, scopeId), json);
}

export function deleteFeedbackSettingsJson(scope: FeedbackSettingsScope, scopeId?: string): boolean {
  return deleteFeedbackSettingsValue(feedbackSettingsKey(scope, scopeId));
}
