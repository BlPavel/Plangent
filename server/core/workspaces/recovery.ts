import * as records from '../../infrastructure/db/repositories/workspaces/recovery';
import fs from 'node:fs/promises';
import path from 'node:path';
import type { Workspace } from '../../models';
import { getProject } from '../projects';
import { listWorktrees, type WorktreeInfo } from '../../infrastructure/git/operations';
import { updateWorkspace } from './store';
export async function recoverWorkspaces() {
  const rows = records.recoverWorkspacesWorkspaces() as Workspace[];
  const projects = new Map<string, WorktreeInfo[]>();
  for (const workspace of rows) {
    try {
      if (workspace.status === 'preparing') throw new Error('Подготовка прервана перезапуском. Пересоздайте рабочее место.');
      if (workspace.status === 'failed') continue;
      if (!projects.has(workspace.project_id)) {
        const project = getProject(workspace.project_id);
        if (!project) throw new Error('Проект не найден');
        projects.set(workspace.project_id, await listWorktrees(project.repo_path));
      }
      const canonical = (p: string) => process.platform === 'win32' ? path.resolve(p).toLowerCase() : path.resolve(p);
      const record = projects.get(workspace.project_id)!.find(entry => canonical(entry.path) === canonical(workspace.path));
      // A readonly workspace is a detached checkout: it has no branch to match.
      const matchingCheckout = !!record && (workspace.mode === 'readonly'
        ? record.detached && !workspace.branch
        : record.branch === workspace.branch);
      if (!matchingCheckout
        || !(await fs.stat(workspace.path).then(stat => stat.isDirectory(), () => false)))
        throw new Error('Папка рабочего места или его ветка не найдена. Пересоздайте рабочее место.');
    } catch (error) {
      updateWorkspace(workspace.id, { status: 'failed', error: error instanceof Error ? error.message : String(error) });
    }
  }
}
