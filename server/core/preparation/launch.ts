import { DomainError } from '../../models/domain-error';
import type { RunsPOSTBody, PreparationAutoReviewConfig, PlanReviewAutoFixConfig, MaterialType, LaunchPlanReview, ReviewTarget } from '@contracts';
import { agentPreferences, getAgent, history } from '../agents';
import { createPlannerSession } from './planner-session';
import { getPlanFilePath } from '../tasks';
import { getTask } from '../tasks';
import { getProject } from '../projects';
import { activeWorkspace } from '../workspaces';
import { getLatestPlan } from './plans';
import { selectAgent } from '../agents';
import { resolvePlanTemplate, reviewAgent } from '../settings';
import { buildPrompt, EXECUTION_REPORT } from './prompts';
import { createAgentSession as createChat, runAgentWork, onAgentEvent, getSession, markAgentWorkFinished, updateSession } from '../agents';
import type { AgentSession } from '../agents';
import { materializePlanFile, watchPlanFile, watchPlanDirForCreate } from './plan-file';
import { onPlanSaved } from './plan-events';
import { onMaterialSaved } from './materials/events';
import { moduleDependencies } from './dependencies';

function optionalAgentId(value: unknown, message: string): string | undefined {
  if (value === undefined || value === null) return undefined;
  if (typeof value !== 'string') throw new DomainError(message);
  const trimmed = value.trim();
  if (!trimmed) return undefined;
  if (!getAgent(trimmed)) throw new DomainError('Агент не найден', 400);
  return trimmed;
}

function validatePlanReviewAutoFixInput(value: unknown): PlanReviewAutoFixConfig | undefined {
  if (value === undefined || value === null) return undefined;
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new DomainError('Invalid auto_fix');
  const raw = value as Record<string, unknown>;
  if (typeof raw.enabled !== 'boolean') throw new DomainError('Invalid auto_fix enabled');
  if (raw.target !== 'author' && raw.target !== 'new') throw new DomainError('Invalid auto_fix target');
  const config: PlanReviewAutoFixConfig = { enabled: raw.enabled, target: raw.target };
  if (raw.session_id !== undefined) {
    if (raw.session_id === null) config.session_id = null;
    else if (typeof raw.session_id === 'string' && raw.session_id.trim()) config.session_id = raw.session_id.trim();
    else throw new DomainError('Invalid auto_fix session_id');
  }
  const agentId = optionalAgentId(raw.agent_id, 'Invalid auto_fix agent');
  if (agentId) config.agent_id = agentId;
  if (raw.model !== undefined && raw.model !== null) {
    if (typeof raw.model !== 'string') throw new DomainError('Invalid auto_fix model');
    if (raw.model.trim()) config.model = raw.model.trim();
  }
  if (raw.reasoning_effort !== undefined && raw.reasoning_effort !== null) {
    if (typeof raw.reasoning_effort !== 'string') throw new DomainError('Invalid auto_fix reasoning_effort');
    if (raw.reasoning_effort.trim()) config.reasoning_effort = raw.reasoning_effort.trim();
  }
  return config;
}

function validatePreparationAutoReview(value: unknown, purpose: string): PreparationAutoReviewConfig | undefined {
  if (value === undefined || value === null) return undefined;
  if (!['plan', 'architecture', 'qa'].includes(purpose))
    throw new DomainError('auto_review is available only for preparation documents', 400);
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new DomainError('Invalid auto_review');
  const raw = value as Record<string, unknown>;
  if (typeof raw.enabled !== 'boolean') throw new DomainError('Invalid auto_review enabled');
  const config: PreparationAutoReviewConfig = { enabled: raw.enabled };
  const agentId = optionalAgentId(raw.agent_id, 'Invalid auto_review agent');
  if (agentId) config.agent_id = agentId;
  if (raw.model !== undefined && raw.model !== null) {
    if (typeof raw.model !== 'string') throw new DomainError('Invalid auto_review model');
    if (raw.model.trim()) config.model = raw.model.trim();
  }
  if (raw.reasoning_effort !== undefined && raw.reasoning_effort !== null) {
    if (typeof raw.reasoning_effort !== 'string') throw new DomainError('Invalid auto_review reasoning_effort');
    if (raw.reasoning_effort.trim()) config.reasoning_effort = raw.reasoning_effort.trim();
  }
  if (raw.skill_id !== undefined && raw.skill_id !== null) {
    if (typeof raw.skill_id !== 'string') throw new DomainError('Invalid auto_review skill_id');
    config.skill_id = raw.skill_id.trim();
  }
  if (raw.wish !== undefined && raw.wish !== null) {
    if (typeof raw.wish !== 'string') throw new DomainError('Invalid auto_review wish');
    config.wish = raw.wish;
  }
  const autoFix = validatePlanReviewAutoFixInput(raw.auto_fix);
  if (autoFix) config.auto_fix = autoFix;
  return config;
}

function autoReviewOf(metadata: Record<string, unknown>): PreparationAutoReviewConfig | undefined {
  const value = metadata.auto_review;
  return value && typeof value === 'object' && !Array.isArray(value)
    && typeof (value as PreparationAutoReviewConfig).enabled === 'boolean'
    ? value as PreparationAutoReviewConfig : undefined;
}

function authorForSave(sessionId: string | null | undefined, kind: 'plan' | MaterialType) {
  if (!sessionId) return undefined;
  try {
    const session = getSession(sessionId);
    const autoReview = autoReviewOf(session.metadata);
    if (!autoReview?.enabled || session.metadata.auto_review_triggered === true) return undefined;
    if (session.role === 'planner') return kind === 'plan' ? session : undefined;
    if (session.role === 'material-author') {
      return kind !== 'plan' && session.metadata.material_type === kind ? session : undefined;
    }
  } catch { /* the author chat may already be gone */ }
  return undefined;
}

function markDocumentSaved(sessionId: string | null | undefined, kind: 'plan' | MaterialType) {
  const session = authorForSave(sessionId, kind);
  if (!session) return;
  updateSession(session.id, { metadata: { ...session.metadata, document_saved_in_turn: true } });
}

function resetDocumentSaved(sessionId: string) {
  try {
    const session = getSession(sessionId);
    if (session.metadata.document_saved_in_turn !== true) return;
    updateSession(sessionId, { metadata: { ...session.metadata, document_saved_in_turn: false } });
  } catch { /* the author chat may already be gone */ }
}

function reportAutoReviewFailure(sessionId: string, error: unknown) {
  try {
    const current = getSession(sessionId);
    const detail = error instanceof Error ? error.message : String(error);
    updateSession(sessionId, { reason: (current.reason ? current.reason + '\n' : '') + 'Ревью не запущено: ' + detail });
  } catch { /* the author chat may already be gone */ }
}

function triggerAutoReview(session: AgentSession, autoReview: PreparationAutoReviewConfig) {
  if (!session.task_id || !session.project_id) return;
  const projectId = session.project_id;
  const target: ReviewTarget | undefined = session.role === 'planner'
    ? 'plan'
    : session.metadata.material_type === 'architecture' || session.metadata.material_type === 'qa'
      ? session.metadata.material_type : undefined;
  if (!target) return;
  let agentId = autoReview.agent_id;
  let model = autoReview.model;
  let effort = autoReview.reasoning_effort;
  if (!agentId) {
    try {
      const chosen = reviewAgent(projectId, { model, effort });
      agentId = chosen.agentId;
      model = model || chosen.model;
      effort = effort || chosen.effort;
    } catch (error) {
      reportAutoReviewFailure(session.id, error);
      return;
    }
  }
  const autoFix = autoReview.auto_fix && autoReview.auto_fix.target === 'author' && !autoReview.auto_fix.session_id
    ? { ...autoReview.auto_fix, session_id: session.id }
    : autoReview.auto_fix;
  const input: LaunchPlanReview & { target: ReviewTarget } = {
    target,
    ...(agentId ? { agent_id: agentId } : {}),
    ...(model ? { model } : {}),
    ...(effort ? { reasoning_effort: effort } : {}),
    ...(autoReview.skill_id !== undefined ? { skill_id: autoReview.skill_id } : {}),
    ...(autoReview.wish !== undefined ? { wish: autoReview.wish } : {}),
    ...(autoFix ? { auto_fix: autoFix } : {}),
  } as LaunchPlanReview & { target: ReviewTarget };
  try {
    void Promise.resolve(moduleDependencies.review.launchPlanReview(projectId, session.task_id, input))
      .catch(error => reportAutoReviewFailure(session.id, error));
  } catch (error) {
    reportAutoReviewFailure(session.id, error);
  }
}

function onAuthorTurnEnded(sessionId: string) {
  let session: AgentSession;
  try { session = getSession(sessionId); } catch { return; }
  const autoReview = autoReviewOf(session.metadata);
  if (!autoReview) return;
  if (session.role !== 'planner' && session.role !== 'material-author') return;
  if (session.metadata.document_saved_in_turn !== true) return;
  const ended = history(sessionId).filter(event => event.type === 'turn_end').at(-1);
  const cancelled = ended?.payload.stopReason === 'cancelled';
  const failed = session.status === 'error';
  if (!autoReview.enabled || session.metadata.auto_review_triggered === true || cancelled || failed) {
    updateSession(sessionId, { metadata: { ...session.metadata, document_saved_in_turn: false } });
    return;
  }
  updateSession(sessionId, {
    metadata: { ...session.metadata, document_saved_in_turn: false, auto_review_triggered: true },
  });
  triggerAutoReview(session, autoReview);
}

function onAuthorEvent(sessionId: string, event: 'turn_end' | 'error-state') {
  if (event === 'error-state') {
    resetDocumentSaved(sessionId);
    return;
  }
  onAuthorTurnEnded(sessionId);
}

export async function launchTaskAgent(projectId: string, taskId: string, input: RunsPOSTBody) {

  const project = getProject(projectId);
  if (!project) throw new DomainError('Project not found', 404);

  const task = getTask(taskId);
  if (!task || task.project_id !== projectId) throw new DomainError('Task not found', 404);
  if (task.status === 'done') throw new DomainError('Завершённая задача доступна только для чтения', 409);
  if (project.kind === 'project') {
    const workspace = activeWorkspace(task.id);
    if (workspace && workspace.status !== 'ready')
      throw new DomainError(workspace.error || (workspace.status === 'preparing' ? 'Рабочее место ещё готовится' : 'Рабочее место не готово'), 409);
  }

  const baseAgent = selectAgent(projectId, { explicit: input.agent_id });
  if (!baseAgent) throw new DomainError('Agent not found: ' + (input.agent_id ?? project.default_agent_id ?? ''), 400);
  const agent = {
    ...baseAgent,
    model: input.model || baseAgent.model,
    reasoning_effort: input.reasoning_effort || baseAgent.reasoning_effort,
  };

  const purpose: 'analysis' | 'plan' | 'execute' | 'preflight' | 'architecture' | 'qa' =
    input.purpose === 'architecture' ? 'architecture' : input.purpose === 'qa' ? 'qa' : input.purpose === 'analysis' ? 'analysis' : input.purpose === 'plan' ? 'plan' : input.purpose === 'preflight' ? 'preflight' : 'execute';
  const autoReview = validatePreparationAutoReview(input.auto_review, purpose);
  const latestPlan = getLatestPlan(task.id);
  const planFilePath = getPlanFilePath(project.repo_path, task.key);

  const prompt = buildPrompt({
    taskId: task.id, repoPath: project.repo_path,
    projectName: project.name,
    taskKey: task.key,
    taskTitle: task.title ?? undefined,
    taskDescription: task.description ?? undefined,
    planContent: latestPlan?.content,
    planFilePath,
    planTemplate: resolvePlanTemplate(projectId),
    purpose,
  });


  // Wire plan-file watching. The planner saves through submit_plan, which writes the file itself.
  if (purpose === 'plan' || purpose === 'preflight') {
    if (latestPlan) {
      await materializePlanFile(task, latestPlan, project.repo_path);
      watchPlanFile(task, latestPlan.id, project.repo_path);
    } else if (purpose === 'preflight') {
      await watchPlanDirForCreate(task, project.repo_path);
    }
  }

  try {
    if (purpose === 'plan' || purpose === 'analysis' || purpose === 'architecture' || purpose === 'qa') {
      // Nothing is sent yet: the briefing goes out, hidden, with the developer's first message.
      const { mode, config } = input;
      const chat = (purpose === 'plan' ? createPlannerSession : createChat)({ project_id: projectId, task_id: taskId, agent_id: agent.id, role: purpose === 'analysis' ? 'analyst' : purpose === 'plan' ? 'planner' : 'material-author', policy: 'read-only',
        model: agent.model, title: task.key + ' · ' + (purpose === 'analysis' ? 'Анализ' : purpose === 'plan' ? 'Планирование' : purpose === 'qa' ? 'QA' : 'Архитектура'), metadata: { briefing: prompt, reasoningEffort: agent.reasoning_effort,
          ...(purpose === 'architecture' || purpose === 'qa' ? { material_type: purpose } : {}),
          ...(autoReview ? { auto_review: autoReview } : {}),
          ...agentPreferences(mode, config) } });
      void runAgentWork(chat.id).catch(() => {});
      return { session_id: chat.id, mode: 'acp' as const };
    }
    const chat = createChat({ project_id: projectId, task_id: taskId, agent_id: agent.id,
      role: 'executor', policy: purpose === 'preflight' ? 'read-only' : 'allow-all',
      metadata: { taskLaunchPurpose: purpose },
      model: agent.model, title: task.key + ' · Выполнение' });
    await runAgentWork(chat.id, [{ type: 'text', text: prompt + (purpose === 'execute' ? EXECUTION_REPORT : '') }]);
    return { session_id: chat.id, mode: 'acp' as const, prompt };
  } catch (err) {
    throw new DomainError('Failed to start agent: ' + String(err), 500);
  }
}

onPlanSaved(event => markDocumentSaved(event.sessionId, 'plan'));
onMaterialSaved(event => markDocumentSaved(event.sessionId, event.type));
onAgentEvent('turn_start', id => resetDocumentSaved(id));
onAgentEvent('turn_end', id => onAuthorEvent(id, 'turn_end'));
onAgentEvent('error-state', id => onAuthorEvent(id, 'error-state'));

onAgentEvent('turn_end', id => {
  if (getSession(id).metadata.taskLaunchPurpose === 'preflight') markAgentWorkFinished(id);
});
