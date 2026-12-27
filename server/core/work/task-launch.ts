import type { RunsPOSTBody } from '@contracts';
import { getTask } from '../tasks';
import { getProject } from '../projects';
import { activeWorkspace } from '../workspaces';
import { launchTaskAgent } from '../preparation';
import { DomainError } from '../../models/domain-error';
import { retryTaskPreparation } from './preparation';

/** A failed task workspace is retried before its chat starts; a still unavailable folder never leaves an error-only session. */
export async function launchTaskWork(projectId: string, taskId: string, input: RunsPOSTBody) {
  const task = getTask(taskId), project = task && getProject(task.project_id);
  if (task && task.project_id === projectId && project?.kind === 'project' && task.kind === 'task'
    && !task.closed_at && task.status !== 'done') {
    const workspace = activeWorkspace(taskId);
    if (workspace?.status === 'failed') {
      try { await retryTaskPreparation(taskId); }
      catch (error) {
        const detail = activeWorkspace(taskId)?.error || (error instanceof Error ? error.message : String(error));
        throw new DomainError(detail, 409);
      }
    } else if (workspace && workspace.status !== 'ready') {
      throw new DomainError(workspace.error || 'Рабочее место ещё готовится', 409);
    }
  }
  return launchTaskAgent(projectId, taskId, input);
}
