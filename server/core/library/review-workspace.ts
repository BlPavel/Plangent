import type { Project } from '../../models';
import { moduleDependencies } from './dependencies';
import { libraryItemsFor } from './index';
import { toInstructionExportItem } from './syncer';
import {
  prepareWorkspaceOverlay,
  restoreWorkspaceOverlay,
  type InstructionExportItem,
} from '../../infrastructure/agent-instructions/adapter';

/** Caller holds the repository lock and keeps all agents using this worktree idle. */
export function prepareReviewLibrary(project: Project, root: string): boolean {
  const agents = moduleDependencies.settings.listAgents(true);
  const items = libraryItemsFor(project)
    .filter(item => item.enabled && item.scope === 'project')
    .map(item => toInstructionExportItem(item, agents))
    .filter((item): item is InstructionExportItem => !!item);
  return prepareWorkspaceOverlay(
    project.repo_path,
    root,
    items,
    agents.map(agent => ({
      agent_id: agent.id,
      agent_name: agent.name,
      active: agent.active,
      layout_profile: agent.layout_profile,
    })),
  );
}

export function restoreReviewLibrary(root: string): void {
  restoreWorkspaceOverlay(root);
}
