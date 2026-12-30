import type { AgentSession } from '../agents';
import { getMultitaskRepoByChildTask, getTask } from '../tasks';
import { getProject } from '../projects';
import { getLatestPlan, selectedStepContext } from '../preparation';
import { activeWorkspace } from '../workspaces';
import { buildDeterministicHandoffSummary } from './handoff';

/** What get_step_context returns to an executor: its steps and the materials they link to. */
export async function stepContextFor(session: AgentSession) {
  const task = session.task_id ? getTask(session.task_id) : null;
  const project = session.project_id ? getProject(session.project_id) : null;
  if (!task || !project) throw new Error('Task not found');
  if (task.parent_task_id) {
    // A multitask child keeps its own task/workspace for execution, while its plan,
    // analysis and materials live on the parent group task.
    const parentTask = getTask(task.parent_task_id);
    const groupProject = parentTask ? getProject(parentTask.project_id) : null;
    if (!parentTask || !groupProject) throw new Error('Parent task not found');
    const workspace = activeWorkspace(task.id);
    const record = getMultitaskRepoByChildTask(task.id);
    let handoff = record?.handoff_summary?.trim() ?? '';
    if (!handoff) handoff = (await buildDeterministicHandoffSummary(task.id)).trim();
    const plan = getLatestPlan(parentTask.id);
    const base = plan
      ? selectedStepContext(parentTask.id, groupProject.repo_path, parentTask.key, plan.content, session.step_ids)
      : { steps: [], analysis: [], materials: [], missing: [] };
    return {
      ...base,
      handoff_summary: handoff,
      task,
      workspace,
    };
  }
  const plan = getLatestPlan(task.id);
  if (!plan) return { steps: [], analysis: [], materials: [], missing: [] };
  return selectedStepContext(task.id, project.repo_path, task.key, plan.content, session.step_ids);
}
