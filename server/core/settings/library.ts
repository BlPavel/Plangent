/**
 * Instruction library facade of `core/settings`.
 *
 * Reading, validation, resolution and defaults delegate to `plangent-settings`
 * (SQLite plus `plangent-builtins`); mutations and filesystem synchronization
 * delegate to `plangent-workflows` through the infrastructure adapters. This
 * module never touches `data/library/` or agent directories directly.
 */
import type {
  Agent,
  InstructionTextState,
  LibraryItem,
  LibraryItemType,
  LibraryScope,
  Project,
} from '@contracts';
import {
  LIBRARY_TYPES,
  isLibraryItemType,
  isTextInstructionType,
  type TextInstructionType,
} from '../../../common/library-registry';
import * as settingsAdapter from '../../infrastructure/settings/adapter';
import * as workflows from '../../infrastructure/workflows/adapter';
import { broadcast } from '../shared';

export {
  TEXT_INSTRUCTION_TYPES,
  isTextInstructionType,
  isGlobalOnlyType,
  type TextInstructionType,
} from '../../../common/library-registry';
export type {
  LibraryItemWithContent,
  ResolvedInstructionText,
  ReviewSkillSummary,
} from '../../infrastructure/settings/adapter';

/** How an item reaches a project: everywhere, through the project's group, or directly. */
export type LibraryOrigin = 'global' | 'group' | 'direct';

export interface InstructionText {
  type: TextInstructionType;
  slug: string;
  /** Where the text in force comes from; `default` is the built-in text. */
  level: 'direct' | 'group' | 'global' | 'default';
  item_id: string | null;
  global_only: boolean;
  content: string;
}

export interface ReviewSkill {
  id: string;
  title: string;
  description: string;
  origin: LibraryOrigin;
  is_default?: boolean;
}

export interface ResolvedReviewSkill {
  id: string;
  title: string;
  content: string;
}

export class LibraryOperationError extends Error {
  constructor(message: string, public readonly status = 400) {
    super(message);
    this.name = 'LibraryOperationError';
  }
}

export interface LibraryAvailability {
  scope: LibraryScope;
  targets: string[];
  own_only?: string[];
}

export interface LibraryItemMutationResult<T = LibraryItem & { content: string }> {
  item: T;
  exclude_warnings: workflows.ExcludeSyncWarning[];
}

function statusOf(error: unknown): number {
  const candidate = error as { status?: unknown; code?: unknown } | null;
  if (candidate && typeof candidate.status === 'number') return candidate.status;
  if (candidate?.code === 'conflict') return 409;
  if (candidate?.code === 'not_found') return 404;
  if (candidate?.code === 'validation') return 400;
  return 500;
}

function operationError(error: unknown): LibraryOperationError {
  if (error instanceof LibraryOperationError) return error;
  const message = error instanceof Error ? error.message : String(error);
  return new LibraryOperationError(message, statusOf(error));
}

function logWarnings(warnings: workflows.ExcludeSyncWarning[]): void {
  for (const warning of warnings) {
    console.error(
      `[library] failed to update .git/info/exclude in ${warning.repo_root}: ${warning.message}`,
    );
  }
}

/** Strips internal override maps from public item payloads. */
function publicItem(item: settingsAdapter.LibraryItemWithContent): LibraryItem & { content: string } {
  const { overrides: _overrides, ...rest } = item;
  return rest as LibraryItem & { content: string };
}

function protocolString(name: string): string {
  const value = settingsAdapter.builtinProtocol(name);
  if (typeof value !== 'string') throw new Error(`Built-in protocol ${name} is not a string`);
  return value;
}

/** Built-in default texts resolved by `plangent-builtins`. */
export function defaultInstructionText(type: string): string {
  const value = settingsAdapter.defaultInstructionText(type);
  if (value === null) throw new LibraryOperationError(`Invalid instruction type: ${type}`);
  return value;
}

/** Built-in protocol constants resolved by `plangent-builtins`. */
export function builtinProtocol(name: string): string | string[] {
  return settingsAdapter.builtinProtocol(name);
}

export const PLAN_PROTOCOL_LOCKED = protocolString('plan-protocol-locked');
export const CODE_FIXER_PROTOCOL = builtinProtocol('code-fixer-protocol') as string[];
export const REVIEW_SKILL_AUTHORING = protocolString('review-skill-authoring');
export const PLAN_REVIEW_SKILL_AUTHORING = protocolString('plan-review-skill-authoring');
export const ARCHITECTURE_PROTOCOL = protocolString('architecture-protocol');
export const QA_PROTOCOL = protocolString('qa-protocol');
export const ARCHITECTURE_REVIEW_SKILL_AUTHORING = protocolString(
  'architecture-review-skill-authoring',
);
export const QA_REVIEW_SKILL_AUTHORING = protocolString('qa-review-skill-authoring');

export const DEFAULT_COMMIT_RULES = defaultInstructionText('commit-rules');
export const DEFAULT_MR_RULES = defaultInstructionText('mr-rules');
export const DEFAULT_CODE_FIXER_INSTRUCTION = defaultInstructionText('code-fixer-instruction');
export const DEFAULT_INSTRUCTION_GUIDE = defaultInstructionText('instruction-guide');
export const DEFAULT_MR_REVIEW_INSTRUCTION = defaultInstructionText('mr-review-instruction');
export const DEFAULT_PLAN_TEMPLATE = defaultInstructionText('plan-template');
export const DEFAULT_PLAN_REVIEW_INSTRUCTION = defaultInstructionText('plan-review-instruction');
export const DEFAULT_QUEUE_ORCHESTRATOR_INSTRUCTION = defaultInstructionText(
  'queue-orchestrator-instruction',
);
export const DEFAULT_INTERVIEW_INSTRUCTION = defaultInstructionText('interview-instruction');

/** The slug of a text instruction is fixed: there is one of them per level. */
export const textInstructionSlug = (type: TextInstructionType) => type.replaceAll('-', '_');

// ---------------------------------------------------------------------------
// Reads, hierarchy and resolution

export function listLibraryItems(filters: {
  type?: LibraryItemType;
  scope?: LibraryScope;
  projectId?: string;
  enabledOnly?: boolean;
} = {}): LibraryItem[] {
  return settingsAdapter.listLibraryItems(filters);
}

export function getLibraryItemWithOverrides(
  id: string,
): settingsAdapter.LibraryItemWithContent | null {
  return settingsAdapter.getLibraryItem(id);
}

export function getLibraryItem(id: string): (LibraryItem & { content: string }) | null {
  const item = settingsAdapter.getLibraryItem(id);
  return item ? publicItem(item) : null;
}

/** Convenience reader kept for callers that already hold item metadata. */
export function readItemContent(item: { id: string }): string {
  return getLibraryItem(item.id)?.content ?? '';
}

/** Reads one agent override; an explicit empty override is preserved as `''`. */
export function readOverrideContent(item: { id: string }, agentType: string): string | null {
  const raw = settingsAdapter.getLibraryItem(item.id);
  return raw?.overrides?.[agentType] ?? null;
}

export function getLibraryItemOverride(id: string, agentType: string): string | null {
  return readOverrideContent({ id }, agentType);
}

export function libraryOrigin(item: LibraryItem, project: Project): LibraryOrigin | null {
  if (item.scope === 'global') return 'global';
  if (item.excluded.includes(project.id)) return null;
  if (item.targets.includes(project.id)) return 'direct';
  if (
    project.group_id &&
    item.targets.includes(project.group_id) &&
    !item.own_only.includes(project.group_id)
  ) {
    return 'group';
  }
  return null;
}

export function libraryItemsFor(
  projectOrId: Project | string,
  type?: LibraryItemType,
): (LibraryItem & { origin: LibraryOrigin })[] {
  const projectId = typeof projectOrId === 'string' ? projectOrId : projectOrId.id;
  return settingsAdapter.libraryItemsFor(projectId, type) as (LibraryItem & {
    origin: LibraryOrigin;
  })[];
}

function resolveNative(
  type: LibraryItemType,
  projectId?: string | null,
): settingsAdapter.ResolvedInstructionText {
  const id = projectId ? projectId : null;
  try {
    return settingsAdapter.resolveInstructionText(type, id);
  } catch (error) {
    // Historical callers pass a project id that may not exist (for example the
    // global settings editor); treat it as no project and resolve global/default.
    if (id && statusOf(error) === 404) {
      return settingsAdapter.resolveInstructionText(type, null);
    }
    throw error;
  }
}

/** Effective instruction text with the explicit fallback for a missing item. */
export function resolveInstructionText(
  type: LibraryItemType,
  projectId: string | undefined,
  fallback: string,
): string {
  const resolved = resolveNative(type, projectId);
  return resolved.level === 'default' ? fallback : resolved.content;
}

/** The global instruction text of a type; without one the given default applies. */
export function resolveGlobalText(type: LibraryItemType, fallback: string): string {
  const resolved = settingsAdapter.resolveInstructionText(type, null);
  return resolved.level === 'default' ? fallback : resolved.content;
}

/** The text at the closest level; `''` when there is none. */
export function resolveLevelText(type: LibraryItemType, projectId?: string): string {
  const resolved = resolveNative(type, projectId);
  return resolved.level === 'default' ? '' : resolved.content;
}

export function resolveCommitRules(projectId?: string): string {
  const item = resolveNative('commit-rules', projectId ?? null);
  const text = item.level === 'default' ? '' : item.content.trim();
  return text || defaultInstructionText('commit-rules');
}

export function resolveMrRules(projectId: string): string {
  return resolveInstructionText('mr-rules', projectId, defaultInstructionText('mr-rules'));
}

export function resolveMrReplyInstruction(projectId: string): string {
  return resolveNative('mr-reply-instruction', projectId).content;
}

/** The nearest template; a saved empty plan template stays empty. */
export function resolvePlanTemplate(projectId: string): string {
  return resolveInstructionText(
    'plan-template',
    projectId,
    defaultInstructionText('plan-template'),
  );
}

export function resolveInstructionGuide(projectId: string): string {
  return resolveInstructionText(
    'instruction-guide',
    projectId,
    defaultInstructionText('instruction-guide'),
  );
}

export function resolveMrReviewInstruction(projectId: string): string {
  return resolveInstructionText(
    'mr-review-instruction',
    projectId,
    defaultInstructionText('mr-review-instruction'),
  );
}

export function resolvePlanReviewInstruction(projectId: string): string {
  return resolveInstructionText(
    'plan-review-instruction',
    projectId,
    defaultInstructionText('plan-review-instruction'),
  );
}

export function resolveCodeFixerInstruction(projectId: string): string {
  return resolveInstructionText(
    'code-fixer-instruction',
    projectId,
    defaultInstructionText('code-fixer-instruction'),
  );
}

export function resolveQueueOrchestratorInstruction(projectId: string): string {
  return resolveInstructionText(
    'queue-orchestrator-instruction',
    projectId,
    defaultInstructionText('queue-orchestrator-instruction'),
  );
}

/** The text in force for a project, or a global-scope text when requested. */
export function instructionTextFor(
  type: TextInstructionType,
  projectId: string,
  scope?: 'global' | 'project',
): InstructionText {
  const globalOnly = !LIBRARY_TYPES[type].scopes.includes('project');
  const resolved = resolveNative(type, globalOnly || scope === 'global' ? null : projectId);
  return {
    type,
    slug: resolved.slug,
    level: resolved.level,
    item_id: resolved.item_id,
    global_only: resolved.global_only,
    content: resolved.content,
  };
}

/** Editor state and agent reads share the same enabled/availability/priority rules. */
export function instructionTextState(
  type: string,
  scope: string,
  projectId?: string | null,
): InstructionTextState {
  if (typeof type !== 'string' || !isTextInstructionType(type)) {
    throw new LibraryOperationError('Invalid instruction type');
  }
  if (scope !== 'global' && scope !== 'project') {
    throw new LibraryOperationError('Invalid scope');
  }
  try {
    const state = settingsAdapter.instructionTextState(
      type,
      scope,
      projectId ?? null,
    );
    const own = state.own as settingsAdapter.LibraryItemWithContent | null;
    return {
      ...state,
      own: own ? publicItem(own) : null,
    };
  } catch (error) {
    throw operationError(error);
  }
}

// ---------------------------------------------------------------------------
// Review skills and material settings

function materialTypes(material: 'architecture' | 'qa'): {
  template: LibraryItemType;
  reviewInstruction: LibraryItemType;
  reviewSkill: 'architecture-review-skill' | 'qa-review-skill';
} {
  return material === 'architecture'
    ? {
        template: 'architecture-template',
        reviewInstruction: 'architecture-review-instruction',
        reviewSkill: 'architecture-review-skill',
      }
    : {
        template: 'qa-template',
        reviewInstruction: 'qa-review-instruction',
        reviewSkill: 'qa-review-skill',
      };
}

export function reviewSkills(projectId: string): ReviewSkill[] {
  return settingsAdapter.listReviewSkills('review-skill', projectId);
}

/** Review skills that apply to a project: its own, its group's and global ones. */
export function planReviewSkills(projectId: string): ReviewSkill[] {
  return settingsAdapter.listReviewSkills('plan-review-skill', projectId);
}

export function materialReviewSkills(
  material: 'architecture' | 'qa',
  projectId: string,
): ReviewSkill[] {
  return settingsAdapter.listReviewSkills(materialTypes(material).reviewSkill, projectId);
}

/** An omitted pick uses the project default. An empty or unavailable pick adds no skill. */
export function resolveReviewSkill(
  projectId: string,
  skillId?: string | null,
): ResolvedReviewSkill | null {
  const selection: settingsAdapter.CodeReviewSkillSelection =
    skillId === undefined
      ? { kind: 'default' }
      : skillId === null || skillId === ''
        ? { kind: 'none' }
        : { kind: 'skill', id: skillId };
  return settingsAdapter.resolveCodeReviewSkill(projectId, selection);
}

export function resolveMaterialReviewSkill(
  material: 'architecture' | 'qa',
  projectId: string,
  skillId?: string | null,
): ResolvedReviewSkill | null {
  return settingsAdapter.resolveMaterialReviewSkill(
    materialTypes(material).reviewSkill,
    projectId,
    skillId ?? null,
  );
}

export function resolvePlanReviewSkill(
  projectId: string,
  skillId?: string | null,
): ResolvedReviewSkill | null {
  return settingsAdapter.resolveMaterialReviewSkill(
    'plan-review-skill',
    projectId,
    skillId ?? null,
  );
}

export function resolveMaterialTemplate(
  material: 'architecture' | 'qa',
  projectId: string,
): string {
  const type = materialTypes(material).template;
  const fallback = defaultInstructionText(type);
  const resolved = resolveNative(type, projectId);
  return resolved.level === 'default' ? fallback : resolved.content || fallback;
}

export function resolveMaterialReviewInstruction(
  material: 'architecture' | 'qa',
  projectId: string,
): string {
  const type = materialTypes(material).reviewInstruction;
  return resolveInstructionText(type, projectId, defaultInstructionText(type));
}

// ---------------------------------------------------------------------------
// Availability and mutations

export function validateLibraryAvailability(
  data: LibraryAvailability,
): Required<LibraryAvailability> {
  if (!data || (data.scope !== 'global' && data.scope !== 'project')) {
    throw new LibraryOperationError('Invalid scope');
  }
  if (!Array.isArray(data.targets)) throw new LibraryOperationError('Invalid targets');
  if (data.own_only !== undefined && !Array.isArray(data.own_only)) {
    throw new LibraryOperationError('Invalid own_only');
  }
  try {
    const normalized = settingsAdapter.validateLibraryAvailability({
      scope: data.scope,
      targets: data.targets,
      own_only: data.own_only ?? [],
    });
    return {
      scope: normalized.scope,
      targets: normalized.targets,
      own_only: normalized.own_only,
    };
  } catch (error) {
    throw operationError(error);
  }
}

function buildSaveInput(
  data: Record<string, unknown>,
  options: { id?: string; projectId?: string },
): Record<string, unknown> {
  const input: Record<string, unknown> = {};
  if (options.id !== undefined) input.id = options.id;
  if (options.projectId !== undefined) input.project_id = options.projectId;

  const copyString = (key: string, label = key) => {
    if (data[key] === undefined) return;
    if (typeof data[key] !== 'string') throw new LibraryOperationError(`Invalid ${label}`);
    input[key] = data[key];
  };
  if (data.type !== undefined) {
    if (typeof data.type !== 'string' || !isLibraryItemType(data.type)) {
      throw new LibraryOperationError('Invalid library type');
    }
    input.type = data.type;
  }
  if (data.scope !== undefined) {
    if (data.scope !== 'global' && data.scope !== 'project') {
      throw new LibraryOperationError('Invalid scope');
    }
    input.scope = data.scope;
  }
  copyString('slug');
  copyString('title');
  copyString('description');
  copyString('content');
  if (data.targets !== undefined) {
    if (!Array.isArray(data.targets) || data.targets.some(id => typeof id !== 'string')) {
      throw new LibraryOperationError('Invalid targets');
    }
    input.targets = data.targets;
  }
  if (data.own_only !== undefined) {
    if (!Array.isArray(data.own_only) || data.own_only.some(id => typeof id !== 'string')) {
      throw new LibraryOperationError('Invalid own_only');
    }
    input.own_only = data.own_only;
  }
  if (data.frontmatter !== undefined) {
    if (!data.frontmatter || typeof data.frontmatter !== 'object' || Array.isArray(data.frontmatter)) {
      throw new LibraryOperationError('Invalid frontmatter');
    }
    input.frontmatter = data.frontmatter;
  }
  if (data.agent_filter !== undefined) {
    if (!Array.isArray(data.agent_filter) || data.agent_filter.some(id => typeof id !== 'string')) {
      throw new LibraryOperationError('Invalid agent_filter');
    }
    input.agent_filter = data.agent_filter;
  }
  if (data.enabled !== undefined) {
    if (typeof data.enabled !== 'boolean') throw new LibraryOperationError('Invalid enabled');
    input.enabled = data.enabled;
  }
  return input;
}

export async function saveLibraryItem(
  data: Record<string, unknown>,
  options: { id?: string; projectId?: string } = {},
): Promise<LibraryItem & { content: string }> {
  const input = buildSaveInput(data, options);
  let result: workflows.LibraryMutationResult<settingsAdapter.LibraryItemWithContent>;
  try {
    result = await workflows.saveLibraryItem(input);
  } catch (error) {
    throw operationError(error);
  }
  logWarnings(result.exclude_warnings);
  const item = publicItem(result.item);
  broadcast({
    type: 'library_changed',
    projectId: options.projectId ?? item.targets[0] ?? '',
    item,
  });
  return item;
}

export async function detachLibraryItem(
  id: string,
  projectId: string,
  changes: Record<string, unknown> = {},
): Promise<LibraryItem & { content: string }> {
  if (typeof projectId !== 'string' || !projectId) {
    throw new LibraryOperationError('projectId required');
  }
  const before = getLibraryItem(id);
  if (!before) throw new LibraryOperationError('Not found', 404);
  return saveLibraryItem(
    { ...changes, scope: 'project', targets: [projectId], own_only: [] },
    { id, projectId },
  );
}

export async function excludeLibraryItem(id: string, projectId: string): Promise<void> {
  if (typeof projectId !== 'string' || !projectId) {
    throw new LibraryOperationError('projectId required');
  }
  await removeLibraryItem(id, projectId);
}

export async function removeLibraryItem(
  id: string,
  projectId?: string,
): Promise<LibraryItem & { content: string }> {
  const before = getLibraryItem(id);
  if (!before) throw new LibraryOperationError('Not found', 404);
  let result: workflows.LibraryMutationResult<settingsAdapter.LibraryItemWithContent>;
  try {
    result = await workflows.removeLibraryItem(id, projectId);
  } catch (error) {
    throw operationError(error);
  }
  logWarnings(result.exclude_warnings);
  const item = publicItem(result.item);
  broadcast({
    type: 'library_changed',
    projectId: projectId ?? item.targets[0] ?? '',
    item,
  });
  return item;
}

export async function saveLibraryOverride(
  id: string,
  agentType: string,
  content: string,
): Promise<void> {
  if (typeof content !== 'string') throw new LibraryOperationError('content required');
  await changeLibraryOverride(id, agentType, content);
}

export async function removeLibraryOverride(id: string, agentType: string): Promise<void> {
  await changeLibraryOverride(id, agentType, null);
}

async function changeLibraryOverride(
  id: string,
  agentType: string,
  content: string | null,
): Promise<void> {
  const item = getLibraryItem(id);
  if (!item) throw new LibraryOperationError('Not found', 404);
  if (typeof agentType !== 'string' || !/^[a-zA-Z0-9_-]+$/.test(agentType)) {
    throw new LibraryOperationError('Invalid agent type');
  }
  let result: workflows.LibraryMutationResult<settingsAdapter.LibraryItemWithContent>;
  try {
    result = await workflows.setLibraryOverride(id, agentType, content);
  } catch (error) {
    throw operationError(error);
  }
  logWarnings(result.exclude_warnings);
  const after = publicItem(result.item);
  broadcast({ type: 'library_changed', projectId: after.targets[0] ?? '', item: after });
}

// ---------------------------------------------------------------------------
// Synchronization

export async function syncAllInstructions(): Promise<void> {
  try {
    const warnings = await workflows.syncAllInstructions();
    logWarnings(warnings);
  } catch (error) {
    throw operationError(error);
  }
}

/** Backwards-compatible name used by startup and existing callers. */
export const syncAll = syncAllInstructions;

export async function syncExcludes(projectIds?: string[]): Promise<workflows.ExcludeSyncWarning[]> {
  try {
    const warnings = await workflows.syncExcludes(projectIds ?? null);
    logWarnings(warnings);
    return warnings;
  } catch (error) {
    throw operationError(error);
  }
}

/** Materializes project instructions in a new worktree root. */
export function syncWorkspaceLibrary(projectOrId: Project | string, root: string): void {
  const projectId = typeof projectOrId === 'string' ? projectOrId : projectOrId.id;
  try {
    workflows.syncWorkspaceInstructions(projectId, root);
  } catch (error) {
    throw operationError(error);
  }
}

function agentLayoutDescriptor(agent: Agent) {
  return {
    agent_id: agent.id,
    agent_name: agent.name,
    active: agent.active,
    layout_profile: agent.layout_profile ?? null,
  };
}

/** Removes every synced file of one agent layout from project workspaces and global folders. */
export function removeAgentLibraryFiles(agent: Agent): void {
  try {
    workflows.cleanupAgentLayout(agentLayoutDescriptor(agent));
  } catch (error) {
    throw operationError(error);
  }
}

export async function resyncAfterRegroup(before: Project, after: Project): Promise<void> {
  if (before.group_id === after.group_id) return;
  try {
    await workflows.resyncAfterRegroup(before, after);
  } catch (error) {
    throw operationError(error);
  }
}
