import { getTask, updateTask } from '../tasks';
import { getProject } from '../projects';
import { activeWorkspace, ensureWorkspaceSetup, recreateWorkspace } from '../workspaces';
import { captureTaskBaseCommit } from '../git';
import { listSessions } from '../agents';
import { getQueue } from '../execution';
import { broadcast } from '../shared';
import { DomainError } from '../../models/domain-error';
import { withWorkStart } from './start';
import { retryErrandPreparation } from './errands';

/** Retry the preparation of an open errand or plan task whose workspace failed, keeping its saved branch. */
export async function retryTaskPreparation(taskId: string) {
  const task = getTask(taskId), project = task && getProject(task.project_id);
  if (!task || !project || task.closed_at || task.status === 'done') throw new DomainError('Open work not found', 404);
  if (task.kind === 'errand') return retryErrandPreparation(taskId);
  if (project.kind !== 'project') throw new DomainError('Workspaces require an ordinary project', 409);
  return withWorkStart(taskId, async () => {
    const workspace = activeWorkspace(taskId);
    if (!workspace) throw new DomainError(task.base_commit ? 'Task is already prepared' : 'Workspace not found', 409);
    if (workspace.status === 'preparing') throw new DomainError('Workspace preparation is already running', 409);
    if (workspace.status === 'ready' && task.base_commit) throw new DomainError('Task is already prepared', 409);
    let ready = workspace;
    if (workspace.status === 'failed') {
      const busy = listSessions(project.id).some(s => s.task_id === taskId && ['starting', 'thinking'].includes(s.status))
        || getQueue(taskId, project.id).status === 'running';
      if (busy) throw new DomainError('Сначала остановите агента', 409);
      const recreated = await recreateWorkspace(workspace.id);
      ready = activeWorkspace(taskId) ?? recreated;
      if (ready.status !== 'ready') throw new DomainError(ready.error || 'Workspace is not ready', 409);
    }
    updateTask(taskId, { branch_name: ready.branch, base_branch: ready.base_branch });
    await captureTaskBaseCommit(taskId);
    void ensureWorkspaceSetup(taskId).catch(() => {});
    broadcast({ type: 'task_updated', taskId, projectId: project.id });
    return getTask(taskId)!;
  });
}
