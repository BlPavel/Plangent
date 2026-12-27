import { createAgentSession, listSessions, closeSession, getAgent } from '../agents';
import { getTask } from '../tasks';
import { getProject } from '../projects';
import { effectiveGitSettings, fixerAgent } from '../settings';
import { assertTaskWorkspaceReady, activeWorkspace } from '../workspaces';
import { withWorkStart } from './start';
import { DomainError } from '../../models/domain-error';

export const TASK_CHAT_BRIEFING = 'You are the task follow-up agent: you fix the developer\'s review remarks and answer questions about this task\'s changes in this chat. '
  + 'Call get_task_context when you need the task, plan, analysis, executor reports or the changed files; read only what the remark needs. '
  + 'When a message announces a review round, call get_review, start_review_item, and reply_review_item. Do not mark plan steps complete. Respond in the developer’s language, Russian by default.';

const FIXER_POLICIES = ['ask', 'allow-edits', 'allow-all'] as const;

export interface TaskChatOptions {
  /** Start a fresh follow-up agent even though one exists (its context is full or the developer wants another agent). */
  replace?: boolean;
  model?: string;
  reasoningEffort?: string;
  /** Permission policy of a new fixer chat; defaults to the project's fixer_agent_policy, then allow-all. */
  policy?: string;
  config?: Record<string, string>;
}
/**
 * The follow-up agent of a task. The newest one takes every round; none yet — it is created from the project's fixer
 * agent settings (falling back to the review agent, then the project/group default). A task's agent is changed with
 * `replace`: the old chat stays as a journal.
 */
export async function taskChat(taskId: string, agentId?: string, options: TaskChatOptions = {}) {
  return withWorkStart(taskId, async () => {
    const task = getTask(taskId), project = task && getProject(task.project_id);
    if (!task || !project) throw new DomainError('Task not found', 404);
    if (task.closed_at || task.status === 'done') throw new DomainError('Работа закрыта', 409);
    assertTaskWorkspaceReady(taskId);
    const sessions = listSessions(project.id).filter(s => s.task_id === taskId); // newest first
    const existing = sessions.find(s => s.role === 'errand' || s.role === 'task-chat');
    if (task.kind === 'errand') {
      if (!existing) throw new DomainError('Чат поручения не найден', 409);
      return existing;
    }
    if (existing && !options.replace) return existing;
    if (existing && ['starting', 'thinking', 'waiting'].includes(existing.status)) throw new DomainError('Агент ещё работает: дождитесь конца хода', 409);
    const chosen = fixerAgent(project.id, { agentId: agentId || undefined, model: options.model, effort: options.reasoningEffort });
    const agent = getAgent(chosen.agentId);
    if (!agent) throw new DomainError('Агент не найден');
    if (existing) await closeSession(existing.id);
    const model = chosen.model || agent.model, effort = chosen.effort || agent.reasoning_effort;
    const rawPolicy = options.policy || (effectiveGitSettings(project.id).values.fixer_agent_policy || 'allow-all');
    if (!FIXER_POLICIES.includes(rawPolicy as typeof FIXER_POLICIES[number])) throw new DomainError('Invalid policy');
    return createAgentSession({ project_id: project.id, task_id: taskId, agent_id: agent.id, model,
      role: 'task-chat', policy: rawPolicy as typeof FIXER_POLICIES[number], title: task.key + ' · Агент исправлений',
      config: options.config,
      metadata: { workspace_id: activeWorkspace(taskId)?.id, reasoningEffort: effort, briefing: TASK_CHAT_BRIEFING } });
  });
}

/** Auto-fix entry point: resolve/create the fixer chat of a task and its project. */
export async function ensureTaskChat(projectId: string, taskId: string, options: {
  agent_id?: string; model?: string; reasoning_effort?: string; policy?: string;
  config?: Record<string, string>; replace?: boolean;
} = {}) {
  const task = getTask(taskId);
  if (!task || task.project_id !== projectId) throw new DomainError('Task not found', 404);
  return taskChat(taskId, options.agent_id, { replace: options.replace, model: options.model,
    reasoningEffort: options.reasoning_effort, policy: options.policy, config: options.config });
}
