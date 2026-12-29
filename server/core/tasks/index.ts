import { moduleDependencies } from './dependencies';
import { transaction } from '../../infrastructure/db/repositories/tasks/transaction';
import * as queries from '../../infrastructure/db/repositories/tasks/index';
import { listMultitaskRepoRecords } from '../../infrastructure/db/repositories/tasks/multitask-repos';
import type { activeWorkspace, removeWorkspace } from '../workspaces';
import { broadcast } from '../shared';
import { v4 as uuidv4 } from 'uuid';
import type { createAnalysisSection } from '../preparation';
import type { deletePlanFile } from '../preparation';
import { getProject } from '../projects';
import type { MultitaskBranchChoice, Task, Workspace } from '../../models';

function parseRepoBranches(value: unknown): MultitaskBranchChoice[] {
  try {
    const parsed = typeof value === 'string' && value ? JSON.parse(value) : [];
    return Array.isArray(parsed) ? parsed : [];
  } catch { return []; }
}

function parseTask(row: Record<string, unknown>): Task {
  return { ...row, auto_review: !!row.auto_review, review_agent: parseReviewAgent(row.review_agent),
    review_reviewers: parseReviewReviewers(row.review_reviewers), review_context: typeof row.review_context === 'string' ? row.review_context : null,
    review_auto_fix: parseReviewAutoFix(row.review_auto_fix), repo_branches: parseRepoBranches(row.repo_branches_json) } as unknown as Task;
}

function parseReviewAgent(value: unknown): Task['review_agent'] {
  try { return typeof value === 'string' && value ? JSON.parse(value) : null; } catch { return null; }
}

function parseReviewReviewers(value: unknown): Task['review_reviewers'] {
  try {
    const parsed = typeof value === 'string' && value ? JSON.parse(value) : null;
    return Array.isArray(parsed) ? parsed : null;
  } catch { return null; }
}

function parseReviewAutoFix(value: unknown): Task['review_auto_fix'] {
  try {
    const parsed = typeof value === 'string' && value ? JSON.parse(value) : null;
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed as Task['review_auto_fix'] : null;
  } catch { return null; }
}

function validateWorkFields(data: Partial<Task>): void {
  if (data.kind !== undefined && !['task', 'errand', 'iterative'].includes(data.kind)) throw new Error('Invalid task kind');
  if (data.auto_review !== undefined && typeof data.auto_review !== 'boolean') throw new Error('Invalid auto_review');
  if (data.review_agent != null && (typeof data.review_agent !== 'object' || typeof data.review_agent.agent_id !== 'string' || !data.review_agent.agent_id)) throw new Error('Invalid review_agent');
  if (data.review_reviewers != null && (!Array.isArray(data.review_reviewers) || data.review_reviewers.some(reviewer => !reviewer || typeof reviewer !== 'object' || typeof reviewer.agent_id !== 'string' || !reviewer.agent_id))) throw new Error('Invalid review_reviewers');
  if (data.review_context != null && typeof data.review_context !== 'string') throw new Error('Invalid review_context');
  if (data.review_auto_fix != null && (typeof data.review_auto_fix !== 'object' || Array.isArray(data.review_auto_fix))) throw new Error('Invalid review_auto_fix');
  if (data.close_reason != null && !['done', 'cancelled'].includes(data.close_reason)) throw new Error('Invalid close reason');
  if (data.closed_at != null && (typeof data.closed_at !== 'string' || !Number.isFinite(Date.parse(data.closed_at)))) throw new Error('Invalid closed_at');
  if (data.origin_task_id != null && (typeof data.origin_task_id !== 'string' || !getTask(data.origin_task_id))) throw new Error('Origin task not found');
  if (data.parent_task_id != null && (typeof data.parent_task_id !== 'string' || !getTask(data.parent_task_id))) throw new Error('Parent task not found');
  if (data.repo_branches !== undefined && !Array.isArray(data.repo_branches)) throw new Error('Invalid repo_branches');
  if (data.kind === 'errand' && data.project_id && getProject(data.project_id)?.kind === 'group') throw new Error('Поручение нельзя создать для группы — выберите проект группы');
  // Номер задачи: unique within a project (any short line: a tracker key, a number).
  if (data.external_key != null && (typeof data.external_key !== 'string' || data.external_key.length > 100 || /[\r\n\0]/.test(data.external_key))) throw new Error('Номер задачи: одна строка до 100 символов');
}

function normalizeExternalKey(value: string | null | undefined): string | null {
  if (value == null) return null;
  const trimmed = value.trim();
  return trimmed || null;
}

function assertUniqueExternalKey(projectId: string, externalKey: string | null, excludeId?: string): void {
  if (!externalKey) return;
  const exists = excludeId
    ? queries.externalKeyConflictTasks(projectId, externalKey, excludeId)
    : queries.externalKeyExistsTasks(projectId, externalKey);
  if (exists) throw new Error(`Задача или поручение с номером «${externalKey}» уже существует`);
}

export function listTasks(project_id: string): Task[] {
  const rows = queries.rowsSelectTasks(project_id) as Record<string, unknown>[];
  return rows.map(parseTask);
}

export function getTask(id: string): Task | null {
  const row = queries.rowSelectTasks(id) as Record<string, unknown> | undefined;
  return row ? parseTask(row) : null;
}

export function createTask(data: { project_id: string; key?: string; title?: string; description?: string; jira_url?: string; branch_name?: string; repo_branches?: MultitaskBranchChoice[] } & Partial<Pick<Task, 'kind' | 'auto_review' | 'review_agent' | 'review_reviewers' | 'review_context' | 'review_auto_fix' | 'closed_at' | 'close_reason' | 'origin_task_id' | 'external_key' | 'parent_task_id'>>): Task {
  const id = uuidv4();
  validateWorkFields(data);
  if (data.key !== undefined && (typeof data.key !== 'string' || !data.key.trim())) throw new Error('Invalid task key');
  const externalKey = normalizeExternalKey(data.external_key);
  return transaction(() => {
    assertUniqueExternalKey(data.project_id, externalKey);
    const lastNumber = (queries.lastNumberSelectTasks(data.project_id) as { key: string }[])
      .reduce((max, row) => { const match = /^Задача-(\d+)$/.exec(row.key); return match ? Math.max(max, Number(match[1])) : max; }, 0);
    const key = data.key ?? 'Задача-' + (lastNumber + 1);
    queries.createTaskInsertTasks(id, data.project_id, key, data.title ?? null, data.description ?? null, data.jira_url ?? null, data.branch_name ?? null, data.kind ?? 'task', +(data.auto_review ?? false), data.closed_at ?? null, data.close_reason ?? null, data.origin_task_id ?? null, externalKey, data.review_agent ? JSON.stringify(data.review_agent) : null, data.review_reviewers ? JSON.stringify(data.review_reviewers) : null, data.review_context ?? null, data.review_auto_fix ? JSON.stringify(data.review_auto_fix) : null, data.parent_task_id ?? null, JSON.stringify(data.repo_branches ?? []));
    if (data.description?.trim()) {
      moduleDependencies.preparation.createAnalysisSection({ task_id: id, title: 'Описание задачи', description: data.description, kind: 'source', author: 'developer' });
    }
    queries.createTaskUpdateTasks(id);
    const task = getTask(id)!;
    broadcast({ type: 'task_updated', taskId: id, projectId: task.project_id });
    return task;
  }, 'immediate');
}

export function updateTask(id: string, data: Partial<Task>): Task | null {
  validateWorkFields(data);
  if (data.finish_scenario != null && !['nothing','commits','push','full'].includes(data.finish_scenario)) throw new Error('Invalid finish scenario');
  if (data.target_branch != null && (typeof data.target_branch !== 'string' || /[\r\n\0]/.test(data.target_branch))) throw new Error('Invalid target branch');
  if (data.base_branch != null && (typeof data.base_branch !== 'string' || /[\r\n\0]/.test(data.base_branch))) throw new Error('Invalid base branch');
  const normalizedData = data.external_key !== undefined ? { ...data, external_key: normalizeExternalKey(data.external_key) } : data;
  return transaction(() => {
    const current = getTask(id);
    if (!current) return null;
    const u = { ...current, ...Object.fromEntries(Object.entries(normalizedData).filter(([,v]) => v !== undefined)) };
    if (u.kind === 'errand' && getProject(current.project_id)?.kind === 'group') throw new Error('Поручение нельзя создать для группы — выберите проект группы');
    assertUniqueExternalKey(current.project_id, u.external_key ?? null, id);
    queries.updateTaskUpdateTasks(u.key, u.title ?? null, u.description ?? null, u.jira_url ?? null, u.branch_name ?? null, u.status, u.finish_scenario ?? null, u.target_branch ?? null, u.external_key ?? null, u.base_branch ?? null, u.kind, +u.auto_review, u.closed_at ?? null, u.close_reason ?? null, u.origin_task_id ?? null, u.review_agent ? JSON.stringify(u.review_agent) : null, u.review_reviewers ? JSON.stringify(u.review_reviewers) : null, u.review_context ?? null, u.review_auto_fix ? JSON.stringify(u.review_auto_fix) : null, JSON.stringify(u.repo_branches ?? []), id);
    broadcast({ type: 'task_updated', taskId: id, projectId: current.project_id });
    return getTask(id);
  }, 'immediate');
}

export async function deleteTask(id: string, input: { discard?: boolean } = {}): Promise<boolean> {
  const task = getTask(id);
  const multitaskRepos = listMultitaskRepoRecords(id);
  if (multitaskRepos.length) {
    const workspaces = multitaskRepos
      .map(record => moduleDependencies.workspaces.activeWorkspace(record.child_task_id))
      .filter((workspace): workspace is Workspace => !!workspace);
    if (!input.discard) {
      const blockers = { files: [] as string[], commits: [] as string[] };
      for (const workspace of workspaces) {
        const current = await moduleDependencies.workspaces.removalBlockers(workspace.id);
        blockers.files.push(...current.files);
        blockers.commits.push(...current.commits);
      }
      if (blockers.files.length) throw new moduleDependencies.workspaces.WorkspaceRemovalError(blockers);
    }
    for (const workspace of workspaces) {
      await moduleDependencies.workspaces.removeWorkspace(workspace.id, { discard: input.discard });
    }
    await moduleDependencies.workspaces.removeSharedDir(id);
  }
  const workspace = moduleDependencies.workspaces.activeWorkspace(id);
  if (workspace) await moduleDependencies.workspaces.removeWorkspace(workspace.id, { discard: input.discard });
  if (task) {
    const project = getProject(task.project_id);
    if (project) moduleDependencies.preparation.deletePlanFile(task, project.repo_path);
  }
  const deleted = queries.deletedDeleteTasks(id).changes > 0;
  if (task && deleted) broadcast({ type: 'task_updated', taskId: id, projectId: task.project_id });
  return deleted;
}

export { getPlanFilePath } from './task-files';
export { getAnalysisDirectory } from './task-files';
export { materializeAnalysis } from './task-files';
export { deleteTaskDirectory } from './task-files';
export { materializeMaterial } from './task-files';
export { getIterativeReportPath } from './task-files';
export { materializeIterativeReport } from './task-files';
export { getTaskDirectory } from './task-files';
export { migratePlanFile } from './task-files';
export { initTaskFile } from './task-files-startup';
export { configureDependencies as configureTasksDependencies } from './dependencies';
export * from './multitask';
export * from './repo-branches';
