import { randomUUID } from 'crypto';
import { getProposalRow, listProposalRows, insertProposal, updateProposalStatus } from '../../infrastructure/db/repositories/work/library-proposals';
import * as workflows from '../../infrastructure/workflows/adapter';
import type { LibraryItem, LibraryItemType, LibraryProposal, LibraryScope, Project } from '../../models';
import { getSession } from '../agents';
import { getProject } from '../projects';
import { broadcast } from '../shared';
import {
  defaultInstructionText,
  getLibraryItem,
  instructionTextFor,
  isGlobalOnlyType,
  isTextInstructionType,
  libraryItemsFor,
  libraryOrigin,
  resolveInstructionGuide,
  textInstructionSlug,
  validateLibraryAvailability as availability,
  type LibraryItemWithContent,
} from '../settings';
import { librarianTargetTypes } from './librarian-context';
import { LIBRARY_TYPES } from '../../../common/library-registry';

export interface ProposalInput {
  action: 'create' | 'update';
  type: LibraryProposal['type'];
  /** Ignored for text instructions: their slug is fixed. */
  slug: string;
  title: string;
  description?: string;
  frontmatter?: Record<string, unknown>;
  content: string;
  explanation: string;
  item_id?: string;
  scope?: LibraryScope;
  targets?: string[];
  own_only?: string[];
  /** Optional child project of the session's group used as the library context. */
  project_id?: string;
  /** Feedback categories the proposal addresses; used to fill the cycle passport. */
  feedback_categories?: string[];
}
export interface ProposalAvailability { scope: LibraryScope; targets: string[]; own_only?: string[] }
export class ProposalConflict extends Error {}

type ProposalAppliedCallback = (proposal: LibraryProposal, item: LibraryItem & { content: string }) => void;
let onProposalApplied: ProposalAppliedCallback | undefined;

/** Registers the feedback passport callback without importing the later feedback layer here. */
export function configureProposalApplied(callback: ProposalAppliedCallback | undefined): void {
  onProposalApplied = callback;
}

function stripOverrides(item: LibraryItemWithContent): LibraryItem & { content: string } {
  const { overrides: _overrides, ...rest } = item;
  return rest as LibraryItem & { content: string };
}

function parse(row: unknown): LibraryProposal {
  const { data, ...rest } = row as Record<string, unknown>;
  const proposal = { ...JSON.parse(String(data)), ...rest } as unknown as LibraryProposal;
  // Legacy creates had no snapshot even when they replaced a built-in instruction.
  proposal.base_content ??= proposal.snapshot?.content ?? (isTextInstructionType(proposal.type) ? defaultInstructionText(proposal.type) : '');
  return proposal;
}
export function getProposal(id: string): LibraryProposal {
  const row = getProposalRow(id);
  if (!row) throw new Error('Proposal not found');
  return parse(row);
}
export function listProposals(filters: { projectId?: string; sessionId?: string } = {}): LibraryProposal[] {
  return listProposalRows(filters).map(parse);
}
/** What the librarian may propose: list items and the single text instructions. */
export const PROPOSAL_TYPES = Object.keys(LIBRARY_TYPES) as LibraryItemType[];
function validate(data: ProposalInput): void {
  if (!['create', 'update'].includes(data.action)) throw new Error('Invalid action');
  if (!PROPOSAL_TYPES.includes(data.type)) throw new Error('Invalid library type');
  if (typeof data.slug !== 'string' || (!isTextInstructionType(data.type) && !/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(data.slug))) throw new Error('Invalid slug: use kebab-case');
  for (const key of ['title', 'content', 'explanation'] as const)
    if (typeof data[key] !== 'string' || !data[key].trim()) throw new Error('Invalid ' + key);
  if (data.description !== undefined && typeof data.description !== 'string') throw new Error('Invalid description');
  if (data.frontmatter !== undefined && (!data.frontmatter || typeof data.frontmatter !== 'object' || Array.isArray(data.frontmatter))) throw new Error('Invalid frontmatter');
  if (data.feedback_categories !== undefined && (!Array.isArray(data.feedback_categories)
    || data.feedback_categories.some(item => typeof item !== 'string' || !item.trim()))) {
    throw new Error('Invalid feedback_categories');
  }
}
function normalizeFeedbackCategories(value: unknown): string[] | undefined {
  if (value === undefined) return undefined;
  if (!Array.isArray(value)) throw new Error('Invalid feedback_categories');
  const categories = value.map(item => {
    if (typeof item !== 'string' || !item.trim()) throw new Error('Invalid feedback_categories');
    return item.trim();
  });
  return [...new Set(categories)];
}
function itemAvailableToGroupChild(item: LibraryItem, groupId: string, targets: string[] | undefined): boolean {
  if (!Array.isArray(targets)) return false;
  return targets.some(targetId => {
    const target = getProject(targetId);
    return !!target && target.kind !== 'source' && target.id !== groupId
      && target.group_id === groupId && libraryOrigin(item, target) !== null;
  });
}
function assertGroupAnalyzerTargets(groupId: string, targets: string[]): void {
  for (const targetId of targets) {
    const target = getProject(targetId);
    if (!target || target.kind === 'source' || (target.id !== groupId && target.group_id !== groupId)) {
      throw new Error('Feedback analyzer may target only the group or its child projects');
    }
  }
}
function notify(proposal: LibraryProposal): LibraryProposal {
  broadcast({ type: 'library_proposal', proposal });
  return proposal;
}

/**
 * Resolves the project whose library/instruction context a library tool reads. A group session
 * may select one of its child projects; the selection must pass the membership check.
 */
export function libraryProjectForSession(
  session: { project_id: string | null; role?: string; metadata?: Record<string, unknown> },
  requestedProjectId?: unknown,
): Project {
  const sessionProject = session.project_id ? getProject(session.project_id) : null;
  if (!sessionProject || sessionProject.kind === 'source') {
    throw new Error('A librarian or feedback analyzer project session is required');
  }
  if (requestedProjectId === undefined || requestedProjectId === null) return sessionProject;
  if (typeof requestedProjectId !== 'string' || !requestedProjectId.trim()) {
    throw new Error('Invalid project_id');
  }
  const projectId = requestedProjectId.trim();
  if (projectId === sessionProject.id) return sessionProject;
  const selected = getProject(projectId);
  if (!selected || selected.kind === 'source') throw new Error('Project not found');
  if (sessionProject.kind === 'group' && selected.kind === 'project' && selected.group_id === sessionProject.id) {
    return selected;
  }
  throw new Error('Project is not a child of this group');
}

export function proposeLibraryChange(sessionId: string, input: ProposalInput): LibraryProposal {
  const session = getSession(sessionId), project = session.project_id ? getProject(session.project_id) : null;
  const feedbackAnalyzer = session.role === 'feedback-analyzer';
  if ((session.role !== 'librarian' && !feedbackAnalyzer) || !project || project.kind === 'source') {
    throw new Error('A librarian or feedback analyzer project session is required');
  }
  if (feedbackAnalyzer && input.type === 'command') {
    throw new Error('Feedback analyzer may propose only instructions and skills, not commands');
  }
  const targetTypes = librarianTargetTypes(session.metadata);
  if (targetTypes.length && !targetTypes.includes(input.type)) throw new Error(`This chat edits ${targetTypes.join(', ')}. Read the target instruction and propose a change of the matching type.`);
  const item = input.action === 'update' ? getLibraryItem(String(input.item_id ?? '')) : null;
  if (session.metadata.library_scope === 'global') {
    if (item && item.scope !== 'global') throw new Error('This chat edits global instructions. Read the global instruction with get_instruction_text before proposing a change.');
    input = { ...input, scope: 'global', targets: [], own_only: [] };
  }
  if (isTextInstructionType(input.type)) input = { ...input, slug: item?.slug ?? textInstructionSlug(input.type) };
  // A group analyzer addressing a child project also uses that child as the context for the
  // instruction snapshot; an explicit project_id wins, otherwise a single child target selects it.
  let selectedProjectId: unknown = input.project_id;
  if (selectedProjectId === undefined && feedbackAnalyzer && project.kind === 'group' && Array.isArray(input.targets)) {
    const childTarget = input.targets.find(targetId => {
      if (typeof targetId !== 'string' || targetId === project.id) return false;
      const candidate = getProject(targetId);
      return !!candidate && candidate.kind === 'project' && candidate.group_id === project.id;
    });
    if (childTarget !== undefined) selectedProjectId = childTarget;
  }
  const contextProject = libraryProjectForSession(session, selectedProjectId);
  validate(input);
  const groupAnalyzer = feedbackAnalyzer && project.kind === 'group';
  const childUpdateAvailable = groupAnalyzer && item !== null
    && itemAvailableToGroupChild(item, project.id, input.targets);
  if (input.action === 'update' && (!item || (!libraryOrigin(item, contextProject) && !childUpdateAvailable))) {
    throw new Error('Library item is not available in this project');
  }
  if (item && (input.type !== item.type || input.slug !== item.slug)) throw new Error('Updates must preserve type and slug');
  if (input.action === 'create' && input.item_id !== undefined) throw new Error('Create must not specify item_id');
  const shared = item && libraryOrigin(item, contextProject) === 'group';
  const scope = input.scope ?? (isGlobalOnlyType(input.type) ? 'global' : shared ? 'project' : item?.scope ?? 'project');
  const targets = input.targets ?? (scope === 'global' ? [] : shared ? [contextProject.id] : item?.targets ?? [contextProject.id]);
  if (groupAnalyzer && scope !== 'global') assertGroupAnalyzerTargets(project.id, targets);
  const access = availability({
    scope,
    targets,
    own_only: input.own_only ?? (scope === 'global' || shared ? [] : item?.own_only ?? []),
  });
  const before = item ? { ...item } : null;
  if (isGlobalOnlyType(input.type) && scope !== 'global') throw new Error('This instruction is global only');
  const instructionSnapshot = isTextInstructionType(input.type) ? instructionTextFor(input.type, contextProject.id, scope) : undefined;
  const baseContent = instructionSnapshot?.content ?? before?.content ?? '';
  const feedbackCategories = normalizeFeedbackCategories(input.feedback_categories);
  const { project_id: _selectedProjectId, ...proposalFields } = input;
  const data = { ...proposalFields, ...(feedbackCategories !== undefined ? { feedback_categories: feedbackCategories } : {}),
    description: input.description ?? item?.description ?? '', frontmatter: input.frontmatter ?? item?.frontmatter ?? {},
    ...access, item_id: item?.id ?? null, snapshot: before, base_content: baseContent, instruction_snapshot: instructionSnapshot };
  const id = randomUUID();
  insertProposal(id, project.id, session.id, JSON.stringify(data));
  return notify(getProposal(id));
}
function setStatus(id: string, status: LibraryProposal['status'], appliedId?: string): LibraryProposal {
  updateProposalStatus(id, status, appliedId);
  return getProposal(id);
}
export function rejectProposal(id: string): LibraryProposal {
  const p = getProposal(id);
  if (p.status !== 'pending') throw new ProposalConflict('Proposal is ' + p.status);
  return notify(setStatus(id, 'rejected'));
}
export async function applyProposal(id: string, override?: ProposalAvailability): Promise<LibraryItem & { content: string }> {
  const p = getProposal(id);
  if (p.status !== 'pending') throw new ProposalConflict('Proposal is ' + p.status);
  const project = getProject(p.project_id);
  if (!project) throw new Error('Project not found');
  try {
    const outcome = await workflows.applyLibraryProposal(id, override);
    if (outcome.outcome === 'stale') {
      // Stale was committed by the workflow; publish the new status before 409.
      notify(getProposal(id));
      throw new ProposalConflict(outcome.reason);
    }
    for (const warning of outcome.exclude_warnings) {
      console.error(`[library] failed to update .git/info/exclude in ${warning.repo_root}: ${warning.message}`);
    }
    const item = stripOverrides(outcome.item);
    const detached = item.detached_from !== null && item.detached_from !== undefined;
    broadcast({
      type: 'library_changed',
      projectId: detached ? p.project_id : item.targets[0] ?? '',
      item,
    });
    const applied = notify(getProposal(id));
    if (onProposalApplied) {
      try {
        onProposalApplied(applied, item);
      } catch (error) {
        console.error('[library] onProposalApplied failed:', error);
      }
    }
    return item;
  } catch (error) {
    if (error instanceof ProposalConflict) throw error;
    const status = (error as { status?: unknown; code?: unknown } | null)?.status;
    const code = (error as { code?: unknown } | null)?.code;
    if (status === 409 || code === 'conflict') {
      throw new ProposalConflict(error instanceof Error ? error.message : String(error));
    }
    throw error;
  }
}

export function libraryToolContext(projectId: string): Record<string, unknown> {
  const project = getProject(projectId);
  if (!project) throw new Error('Project not found');
  return {
    items: libraryItemsFor(project).map(item => ({ id: item.id, type: item.type, slug: item.slug, title: item.title, description: item.description,
      origin: item.origin, shared: item.origin === 'group', scope: item.scope, targets: item.targets, own_only: item.own_only, enabled: item.enabled })),
    guide: resolveInstructionGuide(projectId),
    levels: [{ id: project.id, name: project.name, kind: project.kind },
      ...(project.group_id ? [{ id: project.group_id, name: getProject(project.group_id)?.name, kind: 'group' }] : []),
      { id: null, name: 'Global', kind: 'global' }],
  };
}
export function libraryToolItem(projectId: string, id: string): LibraryItem & { content: string } {
  const project = getProject(projectId), item = getLibraryItem(id);
  if (!project || !item || !libraryOrigin(item, project)) throw new Error('Library item is not available in this project');
  return item;
}
