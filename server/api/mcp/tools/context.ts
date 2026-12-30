import type { AgentSession } from '../../../core/agents';
import { getLatestPlan } from '../../../core/preparation/plans';
import { submitPlan } from '../../../core/preparation/plan-file';
import { getOrchestrator } from '../../../core/execution/orchestrator';
import { planningToolContext } from '../../../core/preparation/prompts';
import { resolvePlanTemplate } from '../../../core/settings';
import { getTask } from '../../../core/tasks';
import { getProject } from '../../../core/projects';
export function planTask(session: AgentSession) {
  const task = session.task_id ? getTask(session.task_id) : null;
  const project = session.project_id ? getProject(session.project_id) : null;
  if (!task || !project) throw new Error('Task not found');
  return { task, project };
}
export async function planResult(name: 'get_plan' | 'submit_plan', session: AgentSession, args: Record<string, unknown>): Promise<unknown> {
  const { task, project } = planTask(session);
  if (name === 'submit_plan') {
    const executing = !!getOrchestrator(task.id);
    try {
      const { steps, removed } = await submitPlan(task, project.repo_path, String(args.content), !executing, session.id);
      return { saved: true, steps, ...(removed.length ? { removedSteps: removed } : {}) };
    } catch (error) {
      throw new Error(error instanceof Error ? error.message : String(error));
    }
  }
  return planningToolContext({ taskId: task.id, repoPath: project.repo_path, projectName: project.name, taskKey: task.key, taskTitle: task.title ?? undefined,
    taskDescription: task.description ?? undefined, planContent: getLatestPlan(task.id)?.content, planTemplate: resolvePlanTemplate(project.id), });
}
