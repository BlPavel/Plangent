import type {
  FeedbackAgentSelection,
  FeedbackScope,
  FeedbackSettings,
  FeedbackSettingsState,
} from '../../models/feedback';
import { DomainError } from '../../models/domain-error';
import * as adapter from '../../infrastructure/settings/adapter';

export type FeedbackSettingsScope = 'global' | FeedbackScope;

export interface SaveFeedbackSettingsInput {
  settings?: Partial<FeedbackSettings>;
  reset?: (keyof FeedbackSettings)[];
}

export const FEEDBACK_SETTING_KEYS = [
  'capture_enabled',
  'extractor_agent',
  'analyzer_agent',
  'min_sample_tasks',
  'raw_buffer_days',
] as const satisfies readonly (keyof FeedbackSettings)[];

export type FeedbackSettingKey = (typeof FEEDBACK_SETTING_KEYS)[number];

/** Built-in defaults used when no level of the inheritance chain defines a key. */
export const defaultFeedbackSettings: FeedbackSettings = {
  capture_enabled: true,
  extractor_agent: null,
  analyzer_agent: null,
  min_sample_tasks: 5,
  raw_buffer_days: 7,
};

export const DEFAULT_FEEDBACK_SETTINGS = defaultFeedbackSettings;

type AgentLookup = (id: string) => unknown | null;

function hasOwn(object: object, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(object, key);
}

function validateAgentSelection(
  key: 'extractor_agent' | 'analyzer_agent',
  value: unknown,
  lookupAgent: AgentLookup,
): FeedbackAgentSelection | null {
  if (value === null) return null;
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new DomainError(`${key} must be an agent selection or null`, 400);
  }
  const selection = value as Record<string, unknown>;
  for (const field of Object.keys(selection)) {
    if (field !== 'agent_id' && field !== 'model' && field !== 'effort') {
      throw new DomainError(`Unknown field ${field} in ${key}`, 400);
    }
  }
  if (typeof selection.agent_id !== 'string' || !selection.agent_id.trim()) {
    throw new DomainError(`${key}.agent_id must be a non-empty string`, 400);
  }
  if (selection.model !== undefined && typeof selection.model !== 'string') {
    throw new DomainError(`${key}.model must be a string`, 400);
  }
  if (selection.effort !== undefined && typeof selection.effort !== 'string') {
    throw new DomainError(`${key}.effort must be a string`, 400);
  }
  if (!lookupAgent(selection.agent_id)) {
    throw new DomainError(`Agent not found: ${selection.agent_id}`, 400);
  }
  const normalized: FeedbackAgentSelection = { agent_id: selection.agent_id };
  if (typeof selection.model === 'string' && selection.model.length > 0) normalized.model = selection.model;
  if (typeof selection.effort === 'string' && selection.effort.length > 0) normalized.effort = selection.effort;
  return normalized;
}

function agentFromCoreSettings(id: string): unknown | null {
  // Lazy require avoids loading native instruction defaults when only thresholds are read.
  const settings = require('../settings') as typeof import('../settings');
  return settings.getAgent(id);
}

/** Validates a settings patch and returns its normalized form. */
export function validateFeedbackSettingsPatch(
  patch: Partial<FeedbackSettings>,
  lookupAgent: AgentLookup = agentFromCoreSettings,
): Partial<FeedbackSettings> {
  if (!patch || typeof patch !== 'object' || Array.isArray(patch)) {
    throw new DomainError('settings must be an object', 400);
  }
  const result: Partial<FeedbackSettings> = {};
  for (const key of Object.keys(patch)) {
    if (!(FEEDBACK_SETTING_KEYS as readonly string[]).includes(key)) {
      throw new DomainError(`Unknown feedback setting: ${key}`, 400);
    }
  }
  const source = patch as Record<string, unknown>;
  if (hasOwn(source, 'capture_enabled') && source.capture_enabled !== undefined) {
    if (typeof source.capture_enabled !== 'boolean') {
      throw new DomainError('capture_enabled must be a boolean', 400);
    }
    result.capture_enabled = source.capture_enabled;
  }
  if (hasOwn(source, 'min_sample_tasks') && source.min_sample_tasks !== undefined) {
    if (typeof source.min_sample_tasks !== 'number'
      || !Number.isInteger(source.min_sample_tasks)
      || source.min_sample_tasks < 1) {
      throw new DomainError('min_sample_tasks must be an integer >= 1', 400);
    }
    result.min_sample_tasks = source.min_sample_tasks;
  }
  if (hasOwn(source, 'raw_buffer_days') && source.raw_buffer_days !== undefined) {
    if (typeof source.raw_buffer_days !== 'number'
      || !Number.isInteger(source.raw_buffer_days)
      || source.raw_buffer_days < 0) {
      throw new DomainError('raw_buffer_days must be an integer >= 0', 400);
    }
    result.raw_buffer_days = source.raw_buffer_days;
  }
  for (const key of ['extractor_agent', 'analyzer_agent'] as const) {
    if (hasOwn(source, key) && source[key] !== undefined) {
      result[key] = validateAgentSelection(key, source[key], lookupAgent);
    }
  }
  return result;
}

function resolveField<K extends FeedbackSettingKey>(
  scope: FeedbackSettingsScope,
  key: K,
  project: Partial<FeedbackSettings>,
  group: Partial<FeedbackSettings>,
  global: Partial<FeedbackSettings>,
): { value: FeedbackSettings[K]; source: FeedbackSettingsState['sources'][K] } {
  if (scope === 'project' && hasOwn(project, key) && project[key] !== undefined) {
    return { value: project[key] as FeedbackSettings[K], source: 'own' };
  }
  if ((scope === 'project' || scope === 'group') && hasOwn(group, key) && group[key] !== undefined) {
    return { value: group[key] as FeedbackSettings[K], source: scope === 'group' ? 'own' : 'group' };
  }
  if (hasOwn(global, key) && global[key] !== undefined) {
    return { value: global[key] as FeedbackSettings[K], source: scope === 'global' ? 'own' : 'global' };
  }
  return { value: defaultFeedbackSettings[key], source: 'default' };
}

/** Resolves the project → group → global → default chain for a preloaded set of levels. */
export function resolveFeedbackSettingsState(
  scope: FeedbackSettingsScope,
  levels: {
    project?: Partial<FeedbackSettings>;
    group?: Partial<FeedbackSettings>;
    global?: Partial<FeedbackSettings>;
  },
): FeedbackSettingsState {
  const project = levels.project ?? {};
  const group = levels.group ?? {};
  const global = levels.global ?? {};
  const own: Partial<FeedbackSettings> = scope === 'global' ? global : scope === 'group' ? group : project;
  const values = {} as FeedbackSettings;
  const sources = {} as FeedbackSettingsState['sources'];
  for (const key of FEEDBACK_SETTING_KEYS) {
    const resolved = resolveField(scope, key, project, group, global);
    Object.assign(values, { [key]: resolved.value });
    sources[key] = resolved.source;
  }
  return { own: { ...own }, values, sources };
}

function asDomainError(error: unknown): never {
  if (error instanceof DomainError) throw error;
  if (error instanceof Error) {
    const status = (error as { status?: unknown }).status;
    if (typeof status === 'number' && status >= 400 && status < 500) {
      throw new DomainError(error.message, status);
    }
  }
  throw error;
}

export function getFeedbackSettings(scope: FeedbackSettingsScope, scopeId?: string): FeedbackSettingsState {
  try {
    return adapter.getFeedbackSettings(scope, scopeId);
  } catch (error) {
    asDomainError(error);
  }
}

export function saveFeedbackSettings(
  scope: FeedbackSettingsScope,
  scopeId: string | undefined,
  patch: SaveFeedbackSettingsInput,
): FeedbackSettingsState {
  try {
    return adapter.saveFeedbackSettings(scope, scopeId, patch);
  } catch (error) {
    asDomainError(error);
  }
}
