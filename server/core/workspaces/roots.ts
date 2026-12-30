import { moduleDependencies } from './dependencies';
import path from 'node:path';
import fs from 'node:fs/promises';
import { getProject } from '../projects';
import { getTask } from '../tasks';
import { writableRoots } from '../projects';
import { activeWorkspace, getWorkspace } from './store';
import { workspaceEnv } from './ports';
import { DomainError } from '../../models/domain-error';
import type { AgentSession } from '../agents';

export function rootForTask(taskId: string): string {
  const task = getTask(taskId), project = task && getProject(task.project_id);
  if (!task || !project) throw new DomainError('Task not found', 404);
  return project.kind === 'project' ? activeWorkspace(taskId)?.path ?? project.repo_path : project.repo_path;
}
export async function rootForSession(session: AgentSession): Promise<string> {
  if (session.metadata.preparation_pending) throw new DomainError('Подготовка поручения не завершена. Повторите подготовку.', 409);
  if (session.metadata.mr_private) return (await Promise.resolve(moduleDependencies.review).then(module => module.branch)).reviewWorkspace(session.id);
  const project = session.project_id ? getProject(session.project_id) : null;
  if (!project) throw new DomainError('Project not found', 404);
  if (!session.task_id) return rootForWorkspace(project.id, session.metadata.workspace_id);
  if (getTask(session.task_id)?.project_id !== project.id) throw new DomainError('Task not found', 404);
  if (session.metadata.workspace_id && getWorkspace(String(session.metadata.workspace_id)).task_id !== session.task_id)
    throw new DomainError('Workspace belongs to another task', 409);
  if (getTask(session.task_id)?.status === 'done') throw new DomainError('Работа закрыта', 409);
  assertTaskWorkspaceReady(session.task_id);
  return rootForTask(session.task_id);
}
/** An agent working in a task's workspace starts the app on that workspace's ports, like its terminals. */
export function envForSession(session: AgentSession): Record<string, string> {
  if (session.metadata.mr_private) return {};
  const workspace = session.task_id ? activeWorkspace(session.task_id)
    : session.metadata.workspace_id ? getWorkspace(String(session.metadata.workspace_id)) : null;
  return workspace && workspace.status !== 'removed' ? workspaceEnv(workspace) : {};
}
export function assertTaskWorkspaceReady(taskId: string): void {
  const workspace = activeWorkspace(taskId);
  if (workspace && workspace.status !== 'ready') throw new DomainError(workspace.error || 'Workspace is not ready', 409);
}
export async function writableRootsForSession(session: AgentSession): Promise<string[]> {
  const project = session.project_id ? getProject(session.project_id) : null;
  if (!project) throw new DomainError('Project not found', 404);
  const root = await rootForSession(session);
  if (session.metadata.mr_private) return [];
  if (project.kind === 'group') return writableRoots(project);
  if (session.role === 'code-fixer' || session.role === 'conflict-resolver') return [root];
  const task = session.task_id ? getTask(session.task_id) : null;
  if (!task || !activeWorkspace(task.id)) return [root];
  // The task's files in the main folder exist only for a task with a plan; an errand has none, and an agent refuses a missing folder.
  const files = path.join(project.repo_path, '.plangent', task.key);
  return await fs.stat(files).then(stat => stat.isDirectory(), () => false) ? [root, files] : [root];
}

/** Resolve an explicitly selected worktree; never fall back on an invalid selection. */
export function rootForWorkspace(projectId: string, workspaceId?: unknown): string {
  const project = getProject(projectId);
  if (!project) throw new DomainError('Project not found', 404);
  if (workspaceId === undefined || workspaceId === null) return project.repo_path;
  if (typeof workspaceId !== 'string' || !workspaceId) throw new DomainError('Invalid workspace');
  const workspace = getWorkspace(workspaceId);
  if (project.kind !== 'project' || workspace.project_id !== projectId || workspace.status === 'removed')
    throw new DomainError('Workspace not found', 404);
  if (workspace.status !== 'ready') throw new DomainError(workspace.error || 'Workspace is not ready', 409);
  return workspace.path;
}
