import fs from 'node:fs';
import path from 'node:path';
import type { Agent, Project } from '../../models';
import {
  getLibraryItemWithOverrides,
  libraryItemsFor,
  listAgents,
} from '../settings';
import { groupMembers, listProjects } from '../projects';
import { listWorkspaces } from '../workspaces';
import {
  prepareWorkspaceOverlay,
  restoreWorkspaceOverlay,
  type AgentLayoutDescriptor,
  type InstructionExportItem,
} from '../../infrastructure/agent-instructions/adapter';

function mapAgent(agent: Agent): AgentLayoutDescriptor {
  return {
    agent_id: agent.id,
    agent_name: agent.name,
    active: agent.active,
    layout_profile: agent.layout_profile ?? null,
  };
}

/** Expands a project to its main folder and existing git worktrees. */
function workspaceProjects(projects: Project[]): Project[] {
  return projects.flatMap(project =>
    project.kind === 'project'
      ? [
          project,
          ...listWorkspaces(project.id)
            .filter(workspace => fs.existsSync(path.join(workspace.path, '.git')))
            .map(workspace => ({ ...project, repo_path: workspace.path })),
        ]
      : [project],
  );
}

function itemProjects(item: { scope: string; targets: string[]; own_only: string[]; excluded: string[] }): Project[] {
  if (item.scope === 'global') return [];
  const all = listProjects();
  const result = new Map<string, Project>();
  for (const target of item.targets) {
    const project = all.find(candidate => candidate.id === target);
    if (!project || project.kind === 'source') continue;
    result.set(project.id, project);
    if (project.kind === 'group' && !item.own_only.includes(project.id)) {
      for (const member of groupMembers(project.id)) result.set(member.id, member);
    }
  }
  return [...result.values()].filter(project => !item.excluded.includes(project.id));
}

function toInstructionExportItem(
  item: { id: string; scope: string },
  agents: Agent[],
): InstructionExportItem | null {
  const full = getLibraryItemWithOverrides(item.id);
  if (!full) return null;
  if (full.type !== 'skill' && full.type !== 'command' && full.type !== 'main') return null;
  const activeAgentIds = new Set(agents.map(agent => agent.id));
  const overrides: Record<string, string> = {};
  for (const [agentId, content] of Object.entries(full.overrides ?? {})) {
    if (activeAgentIds.has(agentId)) overrides[agentId] = content;
  }
  return {
    slug: full.slug,
    name: full.title,
    description: full.description,
    kind: full.type,
    scope: full.scope,
    enabled: full.enabled,
    agent_filter: full.agent_filter,
    default_body: full.content,
    overrides,
    target_roots:
      full.scope === 'global'
        ? []
        : workspaceProjects(itemProjects(full)).map(project => project.repo_path),
  };
}

/** Caller holds the repository lock and keeps all agents using this worktree idle. */
export function prepareReviewLibrary(project: Project, root: string): boolean {
  const agents = listAgents(true);
  const items = libraryItemsFor(project)
    .filter(item => item.enabled && item.scope === 'project')
    .map(item => toInstructionExportItem(item, agents))
    .filter((item): item is InstructionExportItem => !!item);
  return prepareWorkspaceOverlay(
    project.repo_path,
    root,
    items,
    agents.map(mapAgent),
  );
}

export function restoreReviewLibrary(root: string): void {
  restoreWorkspaceOverlay(root);
}
