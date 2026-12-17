import { writeLibraryFile, deleteLibraryFile, rethrowFileError } from './file-transaction';
import { moduleDependencies } from './dependencies';
import fs from 'fs';
import path from 'path';
import os from 'os';
import { gitAdapter, isNotRepository, type ExcludeUpdate } from '../../infrastructure/git/adapter';
import { Agent, LayoutProfile, LayoutSlot, LibraryItem, Project } from '../../models';
import { libraryItemsFor, listLibraryItems } from './index';
import type { listAgents } from '../agents';
import { groupMembers, listProjects } from '../projects';
import type { listWorkspaces } from '../workspaces';
import { readItemContent, readOverrideContent, buildSkillFileContent } from './library-manager';

const NON_SYNC_TYPES = new Set<LibraryItem['type']>(['plan-template', 'instruction-guide', 'code-fixer-instruction', 'commit-rules', 'mr-rules', 'review-skill', 'plan-review-skill', 'plan-review-instruction', 'mr-review-instruction',
  'architecture-template', 'architecture-review-instruction', 'architecture-review-skill', 'qa-template', 'qa-review-instruction', 'qa-review-skill', 'interview-instruction']);

const PLANGENT_MARKER_START = (slug: string) => `<!-- plangent:${slug}:start -->`;
const PLANGENT_MARKER_END = (slug: string) => `<!-- plangent:${slug}:end -->`;

function expandHome(p: string): string {
  if (p.startsWith('~/')) return path.join(os.homedir(), p.slice(2));
  return p;
}

function getLayoutProfile(agent: Agent): LayoutProfile | null {
  return agent.layout_profile;
}

function getSlot(profile: LayoutProfile, type: LibraryItem['type']): LayoutSlot | null {
  if (type === 'skill') return profile.skills ?? null;
  if (type === 'command') return profile.commands ?? null;
  return null;
}

function resolveTargetPath(slot: LayoutSlot, slug: string, scope: 'global' | 'project', repoCwd?: string): string | null {
  const fileTemplate = slot.file.replace('<slug>', slug);
  if (scope === 'global') {
    const dir = expandHome(slot.global);
    return path.join(dir, fileTemplate);
  } else {
    if (!repoCwd) return null;
    return path.join(repoCwd, slot.dir, fileTemplate);
  }
}

function getMainTarget(profile: LayoutProfile, scope: 'global' | 'project', repoCwd?: string): string | null {
  if (!profile.main) return null;
  if (scope === 'global') return expandHome(profile.main.global);
  if (!repoCwd) return null;
  return path.join(repoCwd, profile.main.file);
}

function isOurFile(filePath: string): boolean {
  const base = path.basename(path.dirname(filePath));
  const name = path.basename(filePath);
  return base.startsWith('plangent-') || name.startsWith('plangent-');
}

function safeWrite(targetPath: string, content: string): void {
  if (fs.existsSync(targetPath)) {
    if (!isOurFile(targetPath)) {
      console.warn(`[syncer] Skipping ${targetPath} — not our file`);
      return;
    }
    if (fs.readFileSync(targetPath, 'utf-8') === content) return;
  }
  fs.mkdirSync(path.dirname(targetPath), { recursive: true });
  writeLibraryFile(targetPath, content);
}

function safeDelete(targetPath: string): void {
  if (!isOurFile(targetPath)) return;
  try {
    if (fs.existsSync(targetPath)) deleteLibraryFile(targetPath);
    const dir = path.dirname(targetPath);
    if (isOurFile(dir) && fs.existsSync(dir) && fs.readdirSync(dir).length === 0) {
      fs.rmdirSync(dir);
    }
  } catch (error) { rethrowFileError(error); }
}

/** Removes plangent-* entries in a slot directory that are not expected in this sync. */
function cleanPlangentEntry(target: string, expectedPaths: Set<string>): void {
  let stat: fs.Stats;
  try { stat = fs.lstatSync(target); } catch { return; }
  if (stat.isDirectory()) {
    let entries: string[];
    try { entries = fs.readdirSync(target); } catch { return; }
    for (const entry of entries) cleanPlangentEntry(path.join(target, entry), expectedPaths);
    try {
      if (fs.existsSync(target) && fs.readdirSync(target).length === 0) fs.rmdirSync(target);
    } catch (error) { rethrowFileError(error); }
    return;
  }
  if (!stat.isFile() || expectedPaths.has(target)) return;
  safeDelete(target);
}

function cleanPlangentDirectory(directory: string, expectedPaths: Set<string>): void {
  if (!directory) return;
  let entries: string[];
  try { entries = fs.readdirSync(directory); } catch { return; }
  for (const entry of entries) {
    if (entry.startsWith('plangent-')) cleanPlangentEntry(path.join(directory, entry), expectedPaths);
  }
}

function layoutDirectories(profile: LayoutProfile | null | undefined): { local: string; global: string }[] {
  const result: { local: string; global: string }[] = [];
  for (const slot of [profile?.skills, profile?.commands]) {
    if (!slot?.dir) continue;
    result.push({ local: slot.dir.replace(/\\/g, '/').replace(/\/+$/, ''), global: slot.global ? expandHome(slot.global) : '' });
  }
  return result;
}

/** Removes every synced file of one agent layout from project workspaces and global folders. */
export function removeAgentLibraryFiles(agent: Agent): void {
  const directories = layoutDirectories(agent.layout_profile);
  if (!directories.length) return;
  const roots = workspaceProjects(listProjects('project')).filter((project): project is Project => !!project);
  for (const slot of directories) {
    if (slot.global) cleanPlangentDirectory(slot.global, new Set());
    for (const project of roots) cleanPlangentDirectory(path.join(project.repo_path, slot.local), new Set());
  }
}

function resolveBody(item: LibraryItem, agentType: string): string {
  const override = readOverrideContent(item, agentType);
  return override ?? readItemContent(item);
}

function buildFileContent(item: LibraryItem, body: string, asSkill = false): string {
  if (item.type === 'skill' || asSkill) return buildSkillFileContent(item, body);
  return body;
}

// Manage plangent sections inside CLAUDE.md / AGENTS.md
function upsertMainSection(mainFile: string, slug: string, content: string): void {
  const start = PLANGENT_MARKER_START(slug);
  const end = PLANGENT_MARKER_END(slug);

  if (!fs.existsSync(mainFile)) {
    const block = `${start}\n${content.trim()}\n${end}`;
    fs.mkdirSync(path.dirname(mainFile), { recursive: true });
    writeLibraryFile(mainFile, block + '\n');
    return;
  }

  const existing = fs.readFileSync(mainFile, 'utf-8');
  // Preserve the file's existing line endings so tracked CLAUDE.md / AGENTS.md stay clean in Git on Windows.
  const eol = existing.includes('\r\n') ? '\r\n' : '\n';
  const body = content.trim().replace(/\r?\n/g, eol);
  const block = `${start}${eol}${body}${eol}${end}`;
  const startIdx = existing.indexOf(start);
  const endIdx = existing.indexOf(end);

  const next = startIdx !== -1 && endIdx !== -1
    ? existing.slice(0, startIdx) + block + existing.slice(endIdx + end.length)
    : existing.trimEnd() + eol + eol + block + eol;

  if (next === existing) return;
  writeLibraryFile(mainFile, next);
}

function removeMainSection(mainFile: string, slug: string): void {
  if (!fs.existsSync(mainFile)) return;
  const start = PLANGENT_MARKER_START(slug);
  const end = PLANGENT_MARKER_END(slug);
  const existing = fs.readFileSync(mainFile, 'utf-8');
  const startIdx = existing.indexOf(start);
  const endIdx = existing.indexOf(end);
  if (startIdx === -1 || endIdx === -1) return;
  const eol = existing.includes('\r\n') ? '\r\n' : '\n';
  const next = (existing.slice(0, startIdx) + existing.slice(endIdx + end.length)).replace(/(?:\r?\n){3,}/g, eol + eol);
  if (next.trim()) {
    if (next !== existing) writeLibraryFile(mainFile, next);
  } else {
    deleteLibraryFile(mainFile);
  }
}

const EXCLUDE_START = '# >>> plangent';
const EXCLUDE_END = '# <<< plangent';

/**
 * A folder outside Git keeps its files as they are; every other failure is a real
 * problem and must reach the caller after the awaited write.
 */
async function updateExcludes(project: Project, update: ExcludeUpdate): Promise<void> {
  // A missing project folder has no Git metadata to update.
  if (!fs.existsSync(project.repo_path)) return;
  try {
    await gitAdapter().repository.updateExcludes(project.repo_path, update);
  } catch (error) {
    if (!isNotRepository(error)) throw error;
  }
}

/** The managed block is replaced as a whole, so user lines outside it stay untouched. */
async function applyGitExclude(project: Project): Promise<void> {
  const paths = ['.plangent/'];
  for (const agent of moduleDependencies.agents.listAgents(true)) {
    for (const slot of [agent.layout_profile?.skills, agent.layout_profile?.commands]) {
      const pattern = slot?.dir && `${slot.dir.replace(/\/+$/, '')}/plangent-*`;
      if (pattern && !paths.includes(pattern)) paths.push(pattern);
    }
  }

  // Main files (CLAUDE.md / AGENTS.md) — hide them too, but only if this project
  // actually has a main item. info/exclude only affects UNTRACKED files, so a
  // CLAUDE.md the user already committed stays visible; a fully Plangent-managed one
  // (untracked) gets hidden.
  const hasMain = libraryItemsFor(project, 'main').some(item => item.enabled && item.origin !== 'global');
  if (hasMain) {
    for (const agent of moduleDependencies.agents.listAgents(true)) {
      const mainFile = agent.layout_profile?.main?.file;
      if (mainFile && !paths.includes(mainFile)) paths.push(mainFile);
    }
  }

  await updateExcludes(project, { replaceBlock: { start: EXCLUDE_START, end: EXCLUDE_END, lines: paths } });
}

async function removeGitExclude(project: Project): Promise<void> {
  await updateExcludes(project, { removeBlock: { start: EXCLUDE_START, end: EXCLUDE_END } });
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

interface SyncTarget {
  path: string;
  content: string;
  isMain?: boolean;
  mainSlug?: string;
}

function workspaceProjects(projects: (Project | null)[]): (Project | null)[] {
  return projects.flatMap(project => project?.kind === 'project'
    ? [project, ...moduleDependencies.workspaces.listWorkspaces(project.id).filter(w => fs.existsSync(path.join(w.path, '.git'))).map(w => ({ ...project, repo_path: w.path }))]
    : [project]);
}

/** Populate ignored library files in a new worktree. */
export function syncWorkspaceLibrary(project: Project, root: string): void {
  const target = { ...project, repo_path: root };
  for (const item of libraryItemsFor(project)) {
    if (!item.enabled || item.scope === 'global') continue;
    for (const agent of moduleDependencies.agents.listAgents(true)) for (const t of targetsForItem(item, agent, target)) {
      if (t.isMain && t.mainSlug) upsertMainSection(t.path, t.mainSlug, t.content);
      else safeWrite(t.path, t.content);
    }
  }
}

function targetsForItem(item: LibraryItem, agent: Agent, project: Project | null): SyncTarget[] {
  if (NON_SYNC_TYPES.has(item.type)) return [];

  const profile = getLayoutProfile(agent);
  if (!profile) return [];

  const agentFilter = item.agent_filter;
  if (agentFilter.length > 0 && !agentFilter.includes(agent.id) && !agentFilter.includes(agent.name)) {
    return [];
  }

  const body = resolveBody(item, agent.id);
  const targets: SyncTarget[] = [];

  if (item.type === 'main') {
    const mainPath = getMainTarget(profile, item.scope, project?.repo_path);
    if (mainPath) {
      targets.push({ path: mainPath, content: body, isMain: true, mainSlug: item.slug });
    }
    return targets;
  }

  const slot = getSlot(profile, item.type);
  if (!slot) return [];

  if (slot.asMerged) {
    const mainPath = getMainTarget(profile, item.scope, project?.repo_path);
    if (mainPath) {
      const content = buildFileContent(item, body, !!slot.asSkill);
      targets.push({ path: mainPath, content, isMain: true, mainSlug: `${item.type}-${item.slug}` });
    }
    return targets;
  }

  const targetPath = resolveTargetPath(slot, item.slug, item.scope, project?.repo_path);
  if (targetPath) {
    targets.push({ path: targetPath, content: buildFileContent(item, body, !!slot.asSkill) });
  }
  return targets;
}

/** Writes the item's files without touching Git; runs inside the library file transaction. */
export function syncItemFiles(item: LibraryItem): void {
  if (NON_SYNC_TYPES.has(item.type)) return;
  if (!item.enabled) { unsyncItem(item); return; }

  const agents = moduleDependencies.agents.listAgents(true);
  const projects = workspaceProjects(itemProjects(item));

  for (const agent of agents) {
    for (const project of projects) {
      const targets = targetsForItem(item, agent, project);
      for (const t of targets) {
        if (t.isMain && t.mainSlug) {
          upsertMainSection(t.path, t.mainSlug, t.content);
        } else {
          safeWrite(t.path, t.content);
        }
      }
    }
  }
}

/** Keeps the service files of affected projects out of Git status. */
export async function syncItemExcludes(item: LibraryItem): Promise<void> {
  if (NON_SYNC_TYPES.has(item.type) || !item.enabled) return;
  const projects = workspaceProjects(itemProjects(item));
  for (const project of projects) if (project?.hide_from_git) await applyGitExclude(project);
}

export async function syncItem(item: LibraryItem): Promise<void> {
  syncItemFiles(item);
  await syncItemExcludes(item);
}

/** Removes the item's files; `only` limits that to some projects (e.g. one that lost access to the item). */
export function unsyncItem(item: LibraryItem, only?: Project[]): void {
  if (NON_SYNC_TYPES.has(item.type)) return;
  const agents = moduleDependencies.agents.listAgents(true);
  const projects = workspaceProjects(only ?? itemProjects(item));

  for (const agent of agents) {
    for (const project of projects) {
      const profile = getLayoutProfile(agent);
      if (!profile) continue;

      if (item.type === 'main') {
        const mainPath = getMainTarget(profile, item.scope, project?.repo_path);
        if (mainPath) removeMainSection(mainPath, item.slug);
        continue;
      }

      const slot = getSlot(profile, item.type);
      if (!slot) continue;

      if (slot.asMerged) {
        const mainPath = getMainTarget(profile, item.scope, project?.repo_path);
        if (mainPath) removeMainSection(mainPath, `${item.type}-${item.slug}`);
        continue;
      }

      const targetPath = resolveTargetPath(slot, item.slug, item.scope, project?.repo_path);
      if (targetPath) safeDelete(targetPath);
    }
  }
}

export async function syncAll(): Promise<void> {
  const items = listLibraryItems({ enabledOnly: true });
  const agents = moduleDependencies.agents.listAgents(true);
  // Reference sources are never written to; a group's service folder has no git.
  const projects = listProjects('project');
  const knownAgents = moduleDependencies.agents.listAllAgents();

  // Collect expected paths
  const expectedPaths = new Set<string>();
  const expectedMainSections = new Map<string, Set<string>>(); // mainFilePath → Set<slug>

  for (const item of items) {
    const scopedProjects = workspaceProjects(itemProjects(item));

    for (const agent of agents) {
      for (const project of scopedProjects) {
        const targets = targetsForItem(item, agent, project);
        for (const t of targets) {
          if (t.isMain && t.mainSlug) {
            if (!expectedMainSections.has(t.path)) expectedMainSections.set(t.path, new Set());
            expectedMainSections.get(t.path)!.add(t.mainSlug);
          } else {
            expectedPaths.add(t.path);
          }
        }
      }
    }
  }

  // Write all expected files; the exclude write is awaited before the next item.
  for (const item of items) {
    await syncItem(item);
  }

  // Cleanup orphaned plangent-* files in known directories, including layouts of
  // inactive and deleted agents whose exclude patterns are no longer managed.
  const dirsToScan = new Set<string>();
  for (const p of expectedPaths) {
    dirsToScan.add(path.dirname(p));
    // Also scan parent (e.g. .claude/skills/ to find stale plangent-<slug>/ dirs)
    dirsToScan.add(path.dirname(path.dirname(p)));
  }
  const projectRoots = workspaceProjects(projects).filter((project): project is Project => !!project);
  for (const agent of knownAgents) {
    for (const slot of layoutDirectories(agent.layout_profile)) {
      for (const project of projectRoots) dirsToScan.add(path.join(project.repo_path, slot.local));
    }
  }
  for (const dir of dirsToScan) cleanPlangentDirectory(dir, expectedPaths);

  // Apply git exclude for projects with hide_from_git
  for (const project of projects) {
    if (project.hide_from_git) await applyGitExclude(project);
    else await removeGitExclude(project);
  }

  console.log(`[syncer] syncAll complete: ${items.length} items, ${agents.length} agents`);
}
