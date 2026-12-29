import * as records from '../../infrastructure/db/repositories/workspaces/store';
import { randomUUID } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { DATA_DIR } from '../../infrastructure/paths';
import type { Workspace, WorkspaceMode } from '../../models';
import { DomainError } from '../../models/domain-error';
import { broadcast } from '../shared';

/** Rows created before the mode column existed are ordinary full workspaces. */
function normalizeWorkspace(row: Workspace): Workspace {
  return { ...row, mode: row.mode === 'readonly' ? 'readonly' : 'full' };
}

function sameVolume(a: string, b: string): boolean {
  if (process.platform === 'win32') return path.parse(path.resolve(a)).root.toLowerCase() === path.parse(path.resolve(b)).root.toLowerCase();
  try { return fs.statSync(a).dev === fs.statSync(b).dev; } catch { return true; }
}
const dataWorkspacesRoot = path.resolve(DATA_DIR, 'workspaces');
const appWorkspacesRoot = path.resolve(DATA_DIR, '..', '.plangent-workspaces');

function workspaceParts(projectId: string, taskKey: string): [string, string] {
  const parts: [string, string] = [projectId, taskKey];
  for (const part of parts) {
    if (!part || part === '.' || part === '..' || /[/\\:\x00-\x1f]/.test(part)) throw new DomainError('Invalid workspace path');
  }
  return parts;
}
export function workspaceFolder(project: { id: string; repo_path: string }, taskKey: string): string {
  const root = sameVolume(project.repo_path, DATA_DIR) ? dataWorkspacesRoot : appWorkspacesRoot;
  return path.join(root, ...workspaceParts(project.id, taskKey));
}
export function isManagedWorkspacePath(folder: string, project: { id: string; repo_path: string }, taskKey: string): boolean {
  const parts = workspaceParts(project.id, taskKey);
  const legacyRoot = path.resolve(project.repo_path, '..', '.plangent-workspaces');
  const resolved = path.resolve(folder);
  return [dataWorkspacesRoot, appWorkspacesRoot, legacyRoot].some(root => resolved === path.join(root, ...parts));
}
export function getWorkspace(id: string): Workspace {
  const row = records.getWorkspaceWorkspaces(id) as Workspace | undefined;
  if (!row) throw new DomainError('Workspace not found', 404);
  return normalizeWorkspace(row);
}
export function activeWorkspace(taskId: string): Workspace | null {
  const row = records.findActiveWorkspace(taskId) as Workspace | undefined;
  return row ? normalizeWorkspace(row) : null;
}
export function listWorkspaces(projectId: string): Workspace[] {
  return (records.listWorkspacesWorkspaces(projectId) as Workspace[]).map(normalizeWorkspace);
}
export function listActiveWorkspaces(): Workspace[] {
  return (records.listActiveWorkspacesWorkspaces() as Workspace[]).map(normalizeWorkspace);
}
export function insertWorkspace(input: Pick<Workspace, 'project_id' | 'task_id' | 'branch' | 'base_branch' | 'path'> & { port_slot?: number; mode?: WorkspaceMode }): Workspace {
  const id = randomUUID(), mode = input.mode ?? 'full';
  if (mode !== 'full' && mode !== 'readonly') throw new DomainError('Invalid workspace mode');
  records.insertWorkspaceWorkspaces(id, input.project_id, input.task_id, mode, input.branch, input.base_branch, input.path, input.port_slot ?? 0);
  return updateWorkspace(id, {});
}
export function activePortSlots(projectId: string): number[] {
  return records.activePortSlots(projectId);
}
export function updateWorkspace(id: string, patch: Partial<Pick<Workspace, 'status' | 'error' | 'setup_log' | 'removed_at' | 'setup_done'>>): Workspace {
  const entries = Object.entries(patch).filter(([key]) => ['status', 'error', 'setup_log', 'removed_at', 'setup_done'].includes(key));
  if (entries.length) records.patchWorkspace(id, entries);
  const workspace = getWorkspace(id);
  if (workspace.status !== 'ready' && patch.status) {
    const key = 'workspace:viewing:' + workspace.project_id;
    const cleared = records.clearViewingIfWorkspaceMatches(key, id);
    if (cleared) broadcast({ type: 'workspace:viewing', projectId: workspace.project_id, workspace: null });
  }
  broadcast({ type: 'workspace:update', projectId: workspace.project_id, workspace });
  return workspace;
}
