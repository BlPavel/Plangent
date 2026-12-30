import type { AgentSession, LibraryItem, LibraryProposal } from '../../models';
import type {
  FeedbackSource,
  FeedbackStage,
} from '../../models/feedback';
import { broadcast } from '../shared';
import { getProject } from '../projects';
import { getSession } from '../agents';
import { getFeedbackSettings } from './settings';
import { appendPassportEntry, ensureActiveCycle, recordCycleTask } from './cycles';
import {
  deleteUnprocessedRawByOrigin,
  insertRawFeedback,
  syncUnprocessedRaw,
  upsertConfirmedRaw,
} from '../../infrastructure/db/repositories/feedback';

const TRACKED_ROLES = new Set<string>([
  'material-author',
  'planner',
  'errand',
  'task-chat',
  'executor',
  'queue-orchestrator',
  'code-fixer',
  'plan-reviewer',
  'task-reviewer',
]);

const VALID_STAGES = new Set<FeedbackStage>([
  'architecture',
  'planning',
  'implementation',
  'review',
  'qa',
]);

const VALID_SOURCES = new Set<FeedbackSource>(['developer', 'agent_reviewer', 'gitlab']);
const MAX_AGENT_CONTEXT_CHARS = 2000;

/** Activity of a session turn, used to record the task and model in the active cycle(s). */
export interface TaskActivityInput {
  sessionId?: string;
  projectId?: string;
  taskId?: string | null;
  role: AgentSession['role'] | string;
  metadata?: Record<string, unknown>;
  agentId?: string;
  model?: string;
  project_id?: string;
  task_id?: string | null;
  agent_id?: string;
  [key: string]: unknown;
}

export interface CaptureDeveloperMessageInput {
  sessionId: string;
  projectId: string;
  taskId: string | null;
  role: AgentSession['role'];
  metadata: Record<string, unknown>;
  agentId: string;
  model: string;
  seq: number;
  developerText: string;
  previousAgentText: string;
}

export interface CaptureReviewRemarkInput {
  projectId: string;
  taskId: string | null;
  stage: FeedbackStage;
  source: FeedbackSource;
  originRef: string;
  agentId?: string;
  model?: string;
  text: string;
  context: string;
}

export interface ConfirmGitLabRemarkInput extends Omit<CaptureReviewRemarkInput, 'stage' | 'source'> {
  stage?: FeedbackStage;
  source?: FeedbackSource;
}

function nonEmptyString(value: unknown): string | null {
  return typeof value === 'string' && value.trim() ? value : null;
}

/** Maps a session role (and its metadata) to the feedback stage it belongs to. */
export function stageForSession(role: string, metadata: Record<string, unknown> = {}): FeedbackStage | null {
  if (!TRACKED_ROLES.has(role)) return null;
  if (role === 'material-author') {
    const materialType = metadata.material_type ?? metadata.materialType;
    if (materialType === 'architecture') return 'architecture';
    if (materialType === 'qa') return 'qa';
    return null;
  }
  if (role === 'planner') return 'planning';
  if (role === 'plan-reviewer') {
    const target = metadata.review_target ?? metadata.reviewTarget;
    if (target === 'architecture') return 'architecture';
    if (target === 'qa') return 'qa';
    return 'planning';
  }
  if (role === 'task-reviewer') return 'review';
  if (['errand', 'task-chat', 'executor', 'queue-orchestrator', 'code-fixer'].includes(role)) {
    return 'implementation';
  }
  return null;
}

function captureEnabled(projectId: string): boolean {
  const project = getProject(projectId);
  if (!project) return false;
  const scope = project.kind === 'group' ? 'group' : 'project';
  return getFeedbackSettings(scope, projectId).values.capture_enabled !== false;
}

interface CaptureCycles {
  groupId: string | null;
  projectCycleId: string | null;
  groupCycleId: string | null;
}

function captureCycles(projectId: string): CaptureCycles {
  const project = getProject(projectId);
  if (project?.kind === 'group') {
    const groupCycle = ensureActiveCycle('group', project.id);
    return { groupId: project.id, projectCycleId: null, groupCycleId: groupCycle.id };
  }
  const projectCycle = ensureActiveCycle('project', projectId);
  const groupId = project?.group_id ?? null;
  const groupCycle = groupId ? ensureActiveCycle('group', groupId) : null;
  return {
    groupId,
    projectCycleId: projectCycle.id,
    groupCycleId: groupCycle?.id ?? null,
  };
}

function notifyRawCaptured(projectId: string, groupId: string | null): void {
  broadcast({
    type: 'feedback_updated',
    scope: 'project',
    scopeId: projectId,
    reason: 'raw_captured',
  });
  if (groupId) {
    broadcast({
      type: 'feedback_updated',
      scope: 'group',
      scopeId: groupId,
      reason: 'raw_captured',
    });
  }
}

function sanitizeAgentContext(text: unknown): string {
  if (typeof text !== 'string') return '';
  return text.trim().slice(0, MAX_AGENT_CONTEXT_CHARS);
}

function normalizeTaskActivity(input: TaskActivityInput): {
  projectId: string;
  taskId: string | null;
  role: string;
  metadata: Record<string, unknown>;
  model: string;
} {
  const projectId = nonEmptyString(input.projectId) ?? nonEmptyString(input.project_id) ?? '';
  const taskId = nonEmptyString(input.taskId) ?? nonEmptyString(input.task_id);
  const metadata = input.metadata && typeof input.metadata === 'object' && !Array.isArray(input.metadata)
    ? input.metadata
    : {};
  const role = typeof input.role === 'string' ? input.role : '';
  const model = typeof input.model === 'string' ? input.model : '';
  return { projectId, taskId, role, metadata, model };
}

/**
 * Records that a session turn started on a tracked stage. The task is stored in the active
 * cycle(s) even when there are no developer remarks, keeping the metrics denominator honest.
 */
export function recordTaskActivity(input: TaskActivityInput): void {
  try {
    if (!input) return;
    const { projectId, taskId, role, metadata, model } = normalizeTaskActivity(input);
    if (!projectId || !taskId) return;
    if (!captureEnabled(projectId)) return;
    if (!stageForSession(role, metadata)) return;
    recordCycleTask(projectId, taskId, model);
  } catch (error) {
    console.error('[feedback] recordTaskActivity failed:', error);
  }
}

/** Chat event subscriber: a started turn records the task activity of tracked stages. */
export function recordChatThinking(sessionId: string): void {
  try {
    const session = getSession(sessionId);
    recordTaskActivity({
      sessionId: session.id,
      projectId: session.project_id ?? undefined,
      taskId: session.task_id,
      role: session.role,
      metadata: session.metadata,
      agentId: session.agent_id,
      model: session.model,
    });
  } catch (error) {
    console.error('[feedback] recordChatThinking failed:', error);
  }
}

function isInterviewMessage(blocks: unknown[]): boolean {
  return blocks.some(block => {
    if (!block || typeof block !== 'object') return false;
    const meta = (block as { _meta?: unknown })._meta;
    return !!meta && typeof meta === 'object' && 'plangent_interview' in (meta as Record<string, unknown>);
  });
}

/** Chat event subscriber: captures a developer message, skipping interview answers. */
export function captureChatDeveloperMessage(event: {
  session_id: string;
  seq: number;
  text: string;
  content_blocks?: unknown[];
  previous_assistant_text: string;
}): void {
  try {
    if (isInterviewMessage(event.content_blocks ?? [])) return;
    const session = getSession(event.session_id);
    if (!session.project_id) return;
    captureDeveloperMessage({
      sessionId: session.id,
      projectId: session.project_id,
      taskId: session.task_id,
      role: session.role,
      metadata: session.metadata,
      agentId: session.agent_id,
      model: session.model,
      seq: event.seq,
      developerText: event.text,
      previousAgentText: event.previous_assistant_text,
    });
  } catch (error) {
    console.error('[feedback] captureChatDeveloperMessage failed:', error);
  }
}

function insertRemark(
  input: CaptureReviewRemarkInput,
  mode: 'insert' | 'confirm',
): boolean {
  if (!input || !nonEmptyString(input.projectId) || !nonEmptyString(input.originRef)) return false;
  if (!captureEnabled(input.projectId)) return false;
  if (!VALID_STAGES.has(input.stage)) return false;
  if (!VALID_SOURCES.has(input.source)) return false;
  const text = typeof input.text === 'string' ? input.text : '';
  if (!text.trim()) return false;
  const context = typeof input.context === 'string' ? input.context : '';
  if (input.taskId) recordCycleTask(input.projectId, input.taskId, input.model ?? '');
  const cycles = captureCycles(input.projectId);
  const record = {
    project_id: input.projectId,
    group_id: cycles.groupId,
    task_id: input.taskId ?? null,
    stage: input.stage,
    source: input.source,
    agent_id: input.agentId ?? '',
    model: input.model ?? '',
    origin_ref: input.originRef,
    developer_text: text,
    agent_context: context,
    project_cycle_id: cycles.projectCycleId,
    group_cycle_id: cycles.groupCycleId,
  };
  const changed = mode === 'confirm'
    ? upsertConfirmedRaw(record)
    : syncUnprocessedRaw(record);
  if (changed) notifyRawCaptured(input.projectId, cycles.groupId);
  return changed;
}

/** Captures a reviewer remark from a plan/architecture/QA review or a local code review card. */
export function captureReviewRemark(input: CaptureReviewRemarkInput): void {
  try {
    insertRemark(input, 'insert');
  } catch (error) {
    console.error('[feedback] captureReviewRemark failed:', error);
  }
}

/** Confirms a GitLab thread as an implementation request and returns it to the raw queue if needed. */
export function confirmGitLabRemark(input: ConfirmGitLabRemarkInput): void {
  try {
    if (!input) return;
    insertRemark({
      ...input,
      stage: input.stage ?? 'review',
      source: input.source ?? 'gitlab',
    }, 'confirm');
  } catch (error) {
    console.error('[feedback] confirmGitLabRemark failed:', error);
  }
}

/** Removes an unprocessed raw signal when the developer rejects the corresponding remark. */
export function removeUnprocessedRawByOrigin(originRef: string): void {
  try {
    if (!nonEmptyString(originRef)) return;
    deleteUnprocessedRawByOrigin(originRef);
  } catch (error) {
    console.error('[feedback] removeUnprocessedRawByOrigin failed:', error);
  }
}

export function captureDeveloperMessage(input: CaptureDeveloperMessageInput): void {
  try {
    if (!input || !nonEmptyString(input.projectId)) return;
    if (!captureEnabled(input.projectId)) return;
    const stage = stageForSession(input.role, input.metadata ?? {});
    if (!stage) return;
    if (input.taskId) recordCycleTask(input.projectId, input.taskId, input.model ?? '');
    const agentContext = sanitizeAgentContext(input.previousAgentText);
    if (!agentContext) return;
    const developerText = typeof input.developerText === 'string' ? input.developerText : '';
    if (!developerText.trim()) return;
    if (!nonEmptyString(input.sessionId) || typeof input.seq !== 'number') return;
    const cycles = captureCycles(input.projectId);
    const inserted = insertRawFeedback({
      project_id: input.projectId,
      group_id: cycles.groupId,
      task_id: input.taskId ?? null,
      stage,
      source: 'developer',
      agent_id: input.agentId ?? '',
      model: input.model ?? '',
      origin_ref: `chat:${input.sessionId}:${input.seq}`,
      developer_text: developerText,
      agent_context: agentContext,
      project_cycle_id: cycles.projectCycleId,
      group_cycle_id: cycles.groupCycleId,
    });
    if (inserted) notifyRawCaptured(input.projectId, cycles.groupId);
  } catch (error) {
    console.error('[feedback] captureDeveloperMessage failed:', error);
  }
}

/**
 * Adds an applied analyzer proposal to the active cycle passport of the scope that actually
 * received the change: each target of a project-scoped item (a project or group), or the
 * session's feedback scope for global items.
 */
export function recordAppliedProposalToPassport(proposal: LibraryProposal, item: LibraryItem): void {
  try {
    if (!proposal || !item) return;
    const categories = Array.isArray(proposal.feedback_categories)
      ? [...new Set(proposal.feedback_categories
        .filter((category): category is string => typeof category === 'string')
        .map(category => category.trim())
        .filter(Boolean))]
      : [];
    let session: AgentSession | null = null;
    if (typeof proposal.session_id === 'string' && proposal.session_id) {
      try {
        session = getSession(proposal.session_id);
      } catch {
        session = null;
      }
    }
    if (session?.role !== 'feedback-analyzer' && categories.length === 0) return;

    const entry = {
      source: 'proposal' as const,
      proposal_id: proposal.id,
      target_kind: item.type === 'skill' || item.type.endsWith('-skill')
        ? 'skill' as const
        : 'instruction' as const,
      target_ref: item.id,
      summary: proposal.title || proposal.explanation || item.title || item.slug,
      target_categories: categories,
    };

    const cycleIds = new Set<string>();
    if (item.scope === 'global') {
      const scope = session?.metadata?.feedback_scope;
      const scopeId = session?.metadata?.feedback_scope_id;
      if ((scope === 'project' || scope === 'group') && typeof scopeId === 'string' && scopeId.trim()) {
        cycleIds.add(ensureActiveCycle(scope, scopeId).id);
      }
    } else if (item.scope === 'project') {
      for (const targetId of item.targets ?? []) {
        if (typeof targetId !== 'string' || !targetId.trim()) continue;
        const target = getProject(targetId);
        if (!target) continue;
        if (target.kind === 'group') cycleIds.add(ensureActiveCycle('group', target.id).id);
        else if (target.kind === 'project') cycleIds.add(ensureActiveCycle('project', target.id).id);
      }
    }
    for (const cycleId of cycleIds) appendPassportEntry(cycleId, entry);
  } catch (error) {
    console.error('[feedback] recordAppliedProposalToPassport failed:', error);
  }
}
