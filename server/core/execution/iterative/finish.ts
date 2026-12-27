/**
 * Finish hook for iterative code tasks.
 *
 * Checkpoint commits keep the task branch clean while the cycle is running,
 * but the developer sees one clean commit once the work goes through finish.
 * The finish workflow asks for this hook before it snapshots the worktree;
 * report tasks never enter it and never receive Git writes here.
 */
import * as repository from '../../../infrastructure/db/repositories/execution/iterative';
import { getTask } from '../../tasks';
import { CheckpointManager } from './checkpoints';

export interface IterativeFinishPreparation {
  baseCommit: string;
  headSha: string;
}

/** True only for an ordinary iterative task whose result mode changes code. */
export function isIterativeCodeTask(taskId: string): boolean {
  const task = getTask(taskId);
  if (!task || task.kind !== 'iterative') return false;
  const run = repository.getIterativeRunByTaskId(taskId);
  return !!run && run.outputMode === 'code';
}

/**
 * Squashes all internal checkpoint commits since the task base into one clean
 * commit and drops the task's hidden alternative refs. Returns the task base
 * commit so finish can diff the final result against it; `null` for every
 * task that is not an iterative code task.
 */
export async function prepareIterativeFinish(
  taskId: string,
  root: string,
  message: string,
): Promise<IterativeFinishPreparation | null> {
  const task = getTask(taskId);
  if (!task || task.kind !== 'iterative') return null;
  const run = repository.getIterativeRunByTaskId(taskId);
  if (!run || run.outputMode !== 'code' || !run.baseCommit) return null;
  const text = typeof message === 'string' && message.trim()
    ? message.trim()
    : (task.title || task.key || taskId);
  const headSha = await CheckpointManager.squashAndCleanup(root, taskId, run.baseCommit, text);
  return { baseCommit: run.baseCommit, headSha };
}
