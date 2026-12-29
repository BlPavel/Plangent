import type {
  FeedbackAgentSelection,
  FeedbackScope,
  FeedbackSettings,
  FeedbackSettingsState,
} from '../../models/feedback';
import { DomainError } from '../../models/domain-error';
import { getProject } from '../projects';
import {
  deleteFeedbackSettingsJson,
  readFeedbackSettingsJson,
  writeFeedbackSettingsJson,
} from '../../infrastructure/db/repositories/feedback';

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

function assertScope(scope: FeedbackSettingsScope, scopeId?: string): void {
  if (scope !== 'global' && scope !== 'group' && scope !== 'project') {
    throw new DomainError('Invalid feedback settings scope', 400);
  }
  if (scope !== 'global' && (typeof scopeId !== 'string' || !scopeId.trim())) {
    throw new DomainError('scopeId is required for scoped feedback settings', 400);
  }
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

function parseStoredSettings(raw: string | null): Partial<FeedbackSettings> {
  if (!raw) return {};
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return {};
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
  const record = parsed as Record<string, unknown>;
  const own: Partial<FeedbackSettings> = {};
  if (typeof record.capture_enabled === 'boolean') own.capture_enabled = record.capture_enabled;
  if (typeof record.min_sample_tasks === 'number'
    && Number.isInteger(record.min_sample_tasks)
    && record.min_sample_tasks >= 1) {
    own.min_sample_tasks = record.min_sample_tasks;
  }
  if (typeof record.raw_buffer_days === 'number'
    && Number.isInteger(record.raw_buffer_days)
    && record.raw_buffer_days >= 0) {
    own.raw_buffer_days = record.raw_buffer_days;
  }
  for (const key of ['extractor_agent', 'analyzer_agent'] as const) {
    if (!hasOwn(record, key)) continue;
    const value = record[key];
    if (value === null) {
      own[key] = null;
      continue;
    }
    if (!value || typeof value !== 'object' || Array.isArray(value)) continue;
    const selection = value as Record<string, unknown>;
    if (typeof selection.agent_id !== 'string' || !selection.agent_id.trim()) continue;
    const normalized: FeedbackAgentSelection = { agent_id: selection.agent_id };
    if (typeof selection.model === 'string' && selection.model.length > 0) normalized.model = selection.model;
    if (typeof selection.effort === 'string' && selection.effort.length > 0) normalized.effort = selection.effort;
    own[key] = normalized;
  }
  return own;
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

function groupIdForProject(projectId: string): string | null {
  const project = getProject(projectId);
  if (!project) throw new DomainError('Project not found', 404);
  return project.group_id;
}

export function getFeedbackSettings(scope: FeedbackSettingsScope, scopeId?: string): FeedbackSettingsState {
  assertScope(scope, scopeId);
  const global = parseStoredSettings(readFeedbackSettingsJson('global'));
  if (scope === 'global') return resolveFeedbackSettingsState('global', { global });
  if (scope === 'group') {
    const group = parseStoredSettings(readFeedbackSettingsJson('group', scopeId));
    return resolveFeedbackSettingsState('group', { group, global });
  }
  const project = parseStoredSettings(readFeedbackSettingsJson('project', scopeId));
  const groupId = groupIdForProject(scopeId as string);
  const group = groupId ? parseStoredSettings(readFeedbackSettingsJson('group', groupId)) : {};
  return resolveFeedbackSettingsState('project', { project, group, global });
}

export function saveFeedbackSettings(
  scope: FeedbackSettingsScope,
  scopeId: string | undefined,
  patch: SaveFeedbackSettingsInput,
): FeedbackSettingsState {
  assertScope(scope, scopeId);
  if (!patch || typeof patch !== 'object' || Array.isArray(patch)) {
    throw new DomainError('Invalid feedback settings payload', 400);
  }
  const reset = patch.reset ?? [];
  if (!Array.isArray(reset)) throw new DomainError('reset must be an array', 400);
  for (const key of reset) {
    if (!(FEEDBACK_SETTING_KEYS as readonly unknown[]).includes(key)) {
      throw new DomainError(`Unknown feedback setting: ${String(key)}`, 400);
    }
  }
  const normalized = patch.settings === undefined ? {} : validateFeedbackSettingsPatch(patch.settings);
  const normalizedScopeId = scope === 'global' ? undefined : scopeId;
  const own: Partial<FeedbackSettings> = {
    ...parseStoredSettings(readFeedbackSettingsJson(scope, normalizedScopeId)),
  };
  for (const key of reset) delete own[key];
  for (const key of Object.keys(normalized) as FeedbackSettingKey[]) {
    if (normalized[key] !== undefined) Object.assign(own, { [key]: normalized[key] });
  }
  if (Object.keys(own).length === 0) deleteFeedbackSettingsJson(scope, normalizedScopeId);
  else writeFeedbackSettingsJson(scope, normalizedScopeId, JSON.stringify(own));
  return getFeedbackSettings(scope, scopeId);
}
