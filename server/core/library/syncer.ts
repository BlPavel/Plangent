import fs from 'fs';
import path from 'path';
import { moduleDependencies } from './dependencies';
import { Agent, LibraryItem, Project } from '../../models';
import { libraryItemsFor, listLibraryItems } from './index';
import { groupMembers, listProjects } from '../projects';
import { readItemContent, readOverrideContent } from './library-manager';
import { recordLibraryBackups } from './file-transaction';
import {
  removeAgentFiles,
  syncAll as nativeSyncAll,
  syncExcludes as nativeSyncExcludes,
  syncItemsFiles as nativeSyncItemsFiles,
  syncWorkspace as nativeSyncWorkspace,
  unsyncItemFiles as nativeUnsyncItemFiles,
  type AgentLayoutDescriptor,
  type InstructionExportItem,
  type ProjectExcludeTarget,
} from '../../infrastructure/agent-instructions/adapter';

const NON_SYNC_TYPES = new Set<LibraryItem['type']>(['plan-template', 'instruction-guide', 'code-fixer-instruction', 'commit-rules', 'mr-rules', 'review-skill', 'plan-review-skill', 'plan-review-instruction', 'mr-review-instruction',
  'architecture-template', 'architecture-review-instruction', 'architecture-review-skill', 'qa-template', 'qa-review-instruction', 'qa-review-skill', 'interview-instruction']);

function mapAgent(agent: Agent): AgentLayoutDescriptor {
  return {
    agent_id: agent.id,
    agent_name: agent.name,
    active: agent.active,
    layout_profile: agent.layout_profile,
  };
}

function mapAgents(agents: Agent[]): AgentLayoutDescriptor[] {
  return agents.map(mapAgent);
}

/** Maps a synced library item to the JSON contract of `plangent-agent-instructions`. */
export function toInstructionExportItem(item: LibraryItem, agents: Agent[]): InstructionExportItem | null {
  if (item.type !== 'skill' && item.type !== 'command' && item.type !== 'main') return null;
  const overrides: Record<string, string> = {};
  for (const agent of agents) {
    const content = readOverrideContent(item, agent.id);
    if (content !== null) overrides[agent.id] = content;
  }
  return {
    slug: item.slug,
    name: item.title,
    description: item.description,
    kind: item.type,
    scope: item.scope,
    enabled: item.enabled,
    agent_filter: item.agent_filter,
    default_body: readItemContent(item),
    overrides,
    target_roots: item.scope === 'global'
      ? []
      : workspaceProjects(itemProjects(item)).filter((project): project is Project => !!project).map(project => project.repo_path),
  };
}

/** Removes every synced file of one agent layout from project workspaces and global folders. */
export function removeAgentLibraryFiles(agent: Agent): void {
  const roots = workspaceProjects(listProjects('project'))
    .filter((project): project is Project => !!project)
    .map(project => project.repo_path);
  removeAgentFiles(mapAgent(agent), roots);
}

/**
 * Where an item is written: null stands for the agents' global folders; a group target covers the group's
 * own service folder and, unless limited to it (`own_only`), every project in it.
 */
function itemProjects(item: LibraryItem): (Project | null)[] {
  if (item.scope === 'global') return [null];
  const all = listProjects();
  const result = new Map<string, Project>();
  for (const target of item.targets) {
    const project = all.find(p => p.id === target);
    if (!project || project.kind === 'source') continue;
    result.set(project.id, project);
    if (project.kind === 'group' && !item.own_only.includes(project.id)) for (const member of groupMembers(project.id)) result.set(member.id, member);
  }
  return [...result.values()].filter(p => !item.excluded.includes(p.id));
}

/**
 * A project joined or left a group: items it had only through the old group are removed, the ones the new
 * group shares are written.
 */
export async function resyncAfterRegroup(before: Project, after: Project): Promise<void> {
  if (before.group_id === after.group_id) return;
  const now = libraryItemsFor(after);
  for (const item of libraryItemsFor(before)) {
    if (item.origin === 'group' && !now.some(i => i.id === item.id)) unsyncItem(item, [after]);
  }
  for (const item of now) if (item.origin === 'group' && item.enabled) await syncItem(item);
}

function workspaceProjects(projects: (Project | null)[]): (Project | null)[] {
  return projects.flatMap(project => project?.kind === 'project'
    ? [project, ...moduleDependencies.workspaces.listWorkspaces(project.id).filter(w => fs.existsSync(path.join(w.path, '.git'))).map(w => ({ ...project, repo_path: w.path }))]
    : [project]);
}

function excludeTargets(projects: (Project | null)[], hiddenOnly: boolean): ProjectExcludeTarget[] {
  const result: ProjectExcludeTarget[] = [];
  for (const project of projects) {
    if (!project || (hiddenOnly && !project.hide_from_git)) continue;
    const has_project_main = libraryItemsFor(project, 'main').some(item => item.enabled && item.origin !== 'global');
    result.push({ repo_path: project.repo_path, hide_from_git: project.hide_from_git, has_project_main });
  }
  return result;
}

/** Populate ignored library files in a new worktree. */
export function syncWorkspaceLibrary(project: Project, root: string): void {
  const agents = moduleDependencies.settings.listAgents(true);
  const items = libraryItemsFor(project)
    .filter(item => item.enabled && item.scope !== 'global')
    .map(item => toInstructionExportItem(item, agents))
    .filter((item): item is InstructionExportItem => !!item);
  recordLibraryBackups(nativeSyncWorkspace(root, items, mapAgents(agents)));
}

/** Writes the item's files without touching Git; runs inside the library file transaction. */
export function syncItemFiles(item: LibraryItem): void {
  if (NON_SYNC_TYPES.has(item.type)) return;
  const agents = moduleDependencies.settings.listAgents(true);
  const exportItem = toInstructionExportItem(item, agents);
  if (!exportItem) return;
  recordLibraryBackups(nativeSyncItemsFiles([exportItem], mapAgents(agents)));
}

/** Keeps the service files of affected projects out of Git status. */
export async function syncItemExcludes(item: LibraryItem): Promise<void> {
  if (NON_SYNC_TYPES.has(item.type) || !item.enabled) return;
  const agents = moduleDependencies.settings.listAgents(true);
  const targets = excludeTargets(workspaceProjects(itemProjects(item)), true);
  if (!targets.length) return;
  await nativeSyncExcludes(targets, mapAgents(agents));
}

export async function syncItem(item: LibraryItem): Promise<void> {
  syncItemFiles(item);
  await syncItemExcludes(item);
}

/** Removes the item's files; `only` limits that to some projects (e.g. one that lost access to the item). */
export function unsyncItem(item: LibraryItem, only?: Project[]): void {
  if (NON_SYNC_TYPES.has(item.type)) return;
  const agents = moduleDependencies.settings.listAgents(true);
  const exportItem = toInstructionExportItem(item, agents);
  if (!exportItem) return;
  const onlyRoots = only
    ? workspaceProjects(only).filter((project): project is Project => !!project).map(project => project.repo_path)
    : null;
  recordLibraryBackups(nativeUnsyncItemFiles(exportItem, mapAgents(agents), onlyRoots));
}

export async function syncAll(): Promise<void> {
  const items = listLibraryItems({ enabledOnly: true });
  const activeAgents = moduleDependencies.settings.listAgents(true);
  const allAgents = moduleDependencies.settings.listAllAgents();
  // Reference sources are never written to; a group's service folder has no git.
  const projects = listProjects('project');
  const exportItems = items
    .filter(item => !NON_SYNC_TYPES.has(item.type))
    .map(item => toInstructionExportItem(item, activeAgents))
    .filter((item): item is InstructionExportItem => !!item);
  const projectRoots = workspaceProjects(projects);
  await nativeSyncAll(exportItems, mapAgents(allAgents), excludeTargets(projectRoots, false));
  console.log(`[syncer] syncAll complete: ${items.length} items, ${activeAgents.length} agents`);
}
