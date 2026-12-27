import type { PlanTaskInput, Task } from '../../models';
import { createTask, getTask, parseMultitaskBranchChoices } from '../tasks';
import { getProject, groupMembers } from '../projects';
import { listSessions } from '../agents';
import { broadcast, onBroadcast } from '../shared';
import { DomainError } from '../../models/domain-error';
import { optional, prepareWorkPlace, readReviewAgent, readWorkPlace } from './place';

/** A task with a plan: like an errand it gets its branch at creation; the automatic review is chosen when its execution starts. */
export async function createPlanTask(projectId: string, input: PlanTaskInput, created?: (task: Task) => void) {
  const project = getProject(projectId);
  if (!project || project.kind === 'source') throw new DomainError('Project not found', 404);
  const title = optional(input.title, 'title'), externalKey = optional(input.external_key, 'external_key');
  if ((!title && !externalKey) || title.length > 300 || externalKey.length > 100) throw new DomainError('Укажите номер задачи или описание');
  if (input.auto_review !== undefined && typeof input.auto_review !== 'boolean') throw new DomainError('Invalid auto_review');
  const reviewAgent = readReviewAgent(input.review_agent);
  // Without a place the branch is chosen when the execution starts (a group's work, older clients).
  const place = input.place === undefined ? null : await readWorkPlace(project, input);
  let repoBranches: ReturnType<typeof parseMultitaskBranchChoices> | undefined;
  if (input.repo_branches !== undefined) {
    if (project.kind !== 'group') throw new DomainError('repo_branches is only supported for a group task', 400);
    repoBranches = parseMultitaskBranchChoices(input.repo_branches);
    const memberIds = new Set(groupMembers(project.id).filter(member => member.kind === 'project').map(member => member.id));
    for (const choice of repoBranches) {
      if (!memberIds.has(choice.project_id)) throw new DomainError('repo_branches references a repository outside the group: ' + choice.project_id, 400);
    }
  }
  const task = createTask({ project_id: projectId, kind: 'task', title: title || undefined, external_key: externalKey || null,
    auto_review: input.auto_review ?? false, review_agent: reviewAgent ?? null,
    ...(repoBranches !== undefined ? { repo_branches: repoBranches } : {}) });
  created?.(task);
  if (place) await prepareWorkPlace(task.id, project, place);
  broadcast({ type: 'task_updated', taskId: task.id, projectId });
  return getTask(task.id)!;
}

// The automatic review of a plan runs once, after its queue first finishes without failures, as an errand's after explicit completion.
onBroadcast(event => {
  if (event.type !== 'queue_finished' || event.failed || typeof event.taskId !== 'string') return;
  const task = getTask(event.taskId);
  if (!task || task.kind !== 'task' || !task.auto_review || task.closed_at || task.status === 'done') return;
  // A multitask review runs per child repository in the execution barrier, not on the parent task.
  if (getProject(task.project_id)?.kind === 'group') return;
  if (listSessions(task.project_id).some(s => s.task_id === task.id && s.role === 'task-reviewer')) return;
  void import('../review').then(module => module.codeTaskReview.launchIndependentReview(task.id, { skill_id: '' }))
    .catch(error => console.warn('[plangent] automatic plan review not started:', error instanceof Error ? error.message : error));
});
