import fs from 'node:fs/promises';
import path from 'node:path';
import { DATA_DIR } from '../../infrastructure/paths';
import { changedFiles, discard, isRepository, listFiles } from '../../infrastructure/git/operations';
import type { GroupRepoLink, GroupRepoLinkCopyRule, Project, Workspace } from '../../models';
import { DomainError } from '../../models/domain-error';
import { getProject, listGroupRepoLinks } from '../projects';
import {
  getMultitaskRepoByChildTask,
  getTask,
  listMultitaskRepoRecords,
  updateMultitaskRepo,
  type MultitaskCleanupFile,
  type MultitaskRepoRecord,
} from '../tasks';
import { activeWorkspace } from './store';
import { globRegex, runSetupCommand, safePath } from './prepare';
import { workspaceEnv } from './ports';

export interface LinkHookOptions {
  signal?: AbortSignal;
  timeoutMs?: number;
  onLog?: (text: string) => void;
}

export interface LinkRunResult {
  ok: boolean;
  log: string;
  error: string;
}

const DEFAULT_HOOK_TIMEOUT_MS = 10 * 60_000;
const MAX_LOG_LENGTH = 1024 * 1024;

function createLog(options: LinkHookOptions) {
  let text = '';
  return {
    append(chunk: string): void {
      if (!chunk) return;
      text = (text + chunk).slice(-MAX_LOG_LENGTH);
      options.onLog?.(chunk);
    },
    get text(): string { return text; },
  };
}

function safeTaskId(taskId: string): string {
  if (!taskId || taskId === '.' || taskId === '..' || /[/\\\0]/.test(taskId)) throw new DomainError('Invalid task id');
  return taskId;
}

/** `<DATA_DIR>/_multitask/<parentTaskId>/shared` without touching the filesystem. */
export function sharedDirPath(parentTaskId: string): string {
  return path.resolve(DATA_DIR, '_multitask', safeTaskId(parentTaskId), 'shared');
}

export async function sharedDirForMultitask(parentTaskId: string): Promise<string> {
  const dir = sharedDirPath(parentTaskId);
  await fs.mkdir(dir, { recursive: true });
  return dir;
}

export async function removeSharedDir(parentTaskId: string): Promise<void> {
  const dir = sharedDirPath(parentTaskId);
  await fs.rm(dir, { recursive: true, force: true });
  await fs.rmdir(path.dirname(dir)).catch(() => {});
  await fs.rmdir(path.dirname(path.dirname(dir))).catch(() => {});
}

/**
 * Upstream repositories of a multitask repository are the repos of earlier stages only.
 * Parallel repos of the same stage (or later ones) never enter the set, even with an explicit link.
 */
export function resolveUpstreamRepos(parentTaskId: string, childTaskId: string): MultitaskRepoRecord[] {
  const records = listMultitaskRepoRecords(parentTaskId);
  const current = records.find(record => record.child_task_id === childTaskId);
  if (!current) return [];
  return records
    .filter(record => record.parent_task_id === parentTaskId && record.stage_order < current.stage_order)
    .sort((a, b) => a.stage_order - b.stage_order
      || a.position - b.position
      || a.created_at.localeCompare(b.created_at)
      || a.id.localeCompare(b.id));
}

/** Worktree roots of all upstream repositories of a multitask child repository. */
export function upstreamWorkspaceRoots(childTaskId: string): string[] {
  const task = getTask(childTaskId);
  if (!task?.parent_task_id) return [];
  return resolveUpstreamRepos(task.parent_task_id, childTaskId)
    .map(record => activeWorkspace(record.child_task_id))
    .filter((workspace): workspace is Workspace => !!workspace && workspace.status !== 'removed')
    .map(workspace => workspace.path);
}

function normalizeStoredPath(value: string): string {
  return value.replace(/\\/g, '/').replace(/^\.\//, '');
}

function groupIdFor(projectId: string, parentTaskId: string): string | null {
  const project = getProject(projectId);
  if (project?.group_id) return project.group_id;
  const parent = getTask(parentTaskId);
  const parentProject = parent ? getProject(parent.project_id) : null;
  return parentProject?.kind === 'group' ? parentProject.id : null;
}

interface ActiveLink {
  link: GroupRepoLink;
  upstream: MultitaskRepoRecord;
  upstreamProject: Project;
}

/** Links from the resolved upstream set to the target repo, ordered by upstream stage/position then link position. */
function activeLinksForTarget(record: MultitaskRepoRecord): ActiveLink[] {
  const upstreamRepos = resolveUpstreamRepos(record.parent_task_id, record.child_task_id);
  if (!upstreamRepos.length) return [];
  const groupId = groupIdFor(record.project_id, record.parent_task_id);
  if (!groupId) return [];
  const group = getProject(groupId);
  if (!group || group.kind !== 'group') return [];
  const links = listGroupRepoLinks(groupId);
  const active: ActiveLink[] = [];
  for (const upstream of upstreamRepos) {
    const upstreamProject = getProject(upstream.project_id);
    if (!upstreamProject) continue;
    const matching = links
      .filter(link => link.upstream_project_id === upstream.project_id && link.target_project_id === record.project_id)
      .sort((a, b) => a.position - b.position
        || a.created_at.localeCompare(b.created_at)
        || a.id.localeCompare(b.id));
    for (const link of matching) active.push({ link, upstream, upstreamProject });
  }
  return active;
}

async function lstatOrNull(absolute: string) {
  return fs.lstat(absolute).catch((error: NodeJS.ErrnoException) => {
    if (error.code === 'ENOENT' || error.code === 'ENOTDIR') return null;
    throw error;
  });
}

/** Normalize a link path and refuse absolute paths, traversal and `.git`. */
function normalizeRulePath(value: unknown, field: string): string {
  if (typeof value !== 'string' || !value.trim()) throw new Error(`${field} must be a non-empty path`);
  if (value.includes('\0')) throw new Error(`${field} is invalid`);
  const normalized = value.replace(/\\/g, '/');
  if (normalized.startsWith('/') || /^[a-zA-Z]:/.test(normalized)) throw new Error(`${field} must be a relative path`);
  const parts: string[] = [];
  for (const segment of normalized.split('/')) {
    if (!segment || segment === '.') continue;
    if (segment === '..') throw new Error(`${field} escapes workspace`);
    if (segment.toLowerCase() === '.git') throw new Error(`${field} must not reference .git`);
    parts.push(segment);
  }
  if (!parts.length) throw new Error(`${field} must be a non-empty path`);
  return parts.join('/');
}

function hasGlob(pattern: string): boolean {
  return /[*?{[]/.test(pattern);
}

function matchesGlobPrefix(parts: string[], pattern: string[], index = 0, offset = 0): boolean {
  if (index === parts.length) return true;
  if (offset === pattern.length) return false;
  if (pattern[offset] === '**') {
    return matchesGlobPrefix(parts, pattern, index, offset + 1)
      || matchesGlobPrefix(parts, pattern, index + 1, offset);
  }
  return globRegex(pattern[offset]).test(parts[index])
    && matchesGlobPrefix(parts, pattern, index + 1, offset + 1);
}

interface CopyContext {
  upstreamRoot: string;
  targetRoot: string;
  cleanup: boolean;
  tracked: Set<string>;
  recordCleanup(relative: string, tracked: boolean): void;
  append(text: string): void;
}

async function copyFile(ctx: CopyContext, sourceRel: string, destRel: string): Promise<void> {
  const sourceAbs = await safePath(ctx.upstreamRoot, sourceRel);
  const stat = await lstatOrNull(sourceAbs);
  if (!stat) return;
  if (stat.isSymbolicLink()) throw new Error('Workspace copy cannot follow links: ' + sourceRel);
  if (!stat.isFile()) throw new Error('Unsupported workspace copy entry: ' + sourceRel);
  const destAbs = await safePath(ctx.targetRoot, destRel);
  const destStat = await lstatOrNull(destAbs);
  if (destStat) {
    if (destStat.isSymbolicLink()) throw new Error('Workspace copy cannot follow links: ' + destRel);
    if (destStat.isDirectory()) throw new Error('Copy destination is a directory: ' + destRel);
  }
  await fs.mkdir(path.dirname(destAbs), { recursive: true });
  await fs.copyFile(sourceAbs, destAbs);
  ctx.append(`Copied ${sourceRel} -> ${destRel}\n`);
  if (ctx.cleanup) ctx.recordCleanup(destRel, ctx.tracked.has(destRel));
}

async function copyDirectory(ctx: CopyContext, sourceRel: string, destRel: string): Promise<void> {
  const sourceAbs = await safePath(ctx.upstreamRoot, sourceRel);
  const stat = await lstatOrNull(sourceAbs);
  if (!stat) return;
  if (stat.isSymbolicLink()) throw new Error('Workspace copy cannot follow links: ' + sourceRel);
  if (!stat.isDirectory()) throw new Error('Copy source is not a directory: ' + sourceRel);
  const destAbs = await safePath(ctx.targetRoot, destRel);
  const destStat = await lstatOrNull(destAbs);
  if (destStat && !destStat.isDirectory()) throw new Error('Copy destination is not a directory: ' + destRel);
  await fs.mkdir(destAbs, { recursive: true });
  const entries = await fs.readdir(sourceAbs);
  for (const child of entries) {
    if (child.toLowerCase() === '.git') continue;
    const childSource = sourceRel ? `${sourceRel}/${child}` : child;
    const childDest = destRel ? `${destRel}/${child}` : child;
    const childAbs = await safePath(ctx.upstreamRoot, childSource);
    const childStat = await lstatOrNull(childAbs);
    if (!childStat) continue;
    if (childStat.isSymbolicLink()) throw new Error('Workspace copy cannot follow links: ' + childSource);
    if (childStat.isDirectory()) await copyDirectory(ctx, childSource, childDest);
    else if (childStat.isFile()) await copyFile(ctx, childSource, childDest);
    else throw new Error('Unsupported workspace copy entry: ' + childSource);
  }
}

async function applyCopyRule(ctx: CopyContext, rule: GroupRepoLinkCopyRule): Promise<void> {
  if (!rule || typeof rule !== 'object') throw new Error('Invalid copy_files rule');
  const from = normalizeRulePath(rule.from, 'copy_files.from');
  const to = normalizeRulePath(rule.to, 'copy_files.to');
  ctx.cleanup = rule.cleanup === true;
  if (!hasGlob(from)) {
    const fromAbs = await safePath(ctx.upstreamRoot, from);
    const stat = await lstatOrNull(fromAbs);
    if (!stat) {
      ctx.append(`Skipped ${from}: no such path in upstream\n`);
      return;
    }
    if (stat.isSymbolicLink()) throw new Error('Workspace copy cannot follow links: ' + from);
    if (stat.isDirectory()) {
      await copyDirectory(ctx, from, to);
      return;
    }
    if (!stat.isFile()) throw new Error('Unsupported workspace copy entry: ' + from);
    let dest = to;
    const toHintDirectory = typeof rule.to === 'string' && /[\\/]$/.test(rule.to.trim());
    const toAbs = await safePath(ctx.targetRoot, to);
    const toStat = await lstatOrNull(toAbs);
    if (toHintDirectory || toStat?.isDirectory()) dest = `${to}/${path.posix.basename(from)}`;
    else if (toStat && !toStat.isFile()) throw new Error('Unsupported copy destination: ' + to);
    await copyFile(ctx, from, dest);
    return;
  }
  const patternParts = from.split('/');
  const firstWildcard = patternParts.findIndex(part => /[*?{[]/.test(part));
  const base = patternParts.slice(0, firstWildcard).join('/');
  const matcher = globRegex(from);
  const toAbs = await safePath(ctx.targetRoot, to);
  const toStat = await lstatOrNull(toAbs);
  if (toStat && !toStat.isDirectory()) throw new Error('Copy destination is not a directory: ' + to);
  const baseAbs = base ? await safePath(ctx.upstreamRoot, base) : ctx.upstreamRoot;
  const baseStat = await lstatOrNull(baseAbs);
  if (!baseStat) {
    ctx.append(`Skipped ${from}: no such path in upstream\n`);
    return;
  }
  if (baseStat.isSymbolicLink()) throw new Error('Workspace copy cannot follow links: ' + base);
  if (!baseStat.isDirectory()) return;
  const visit = async (relative: string): Promise<void> => {
    if (relative && !matchesGlobPrefix(relative.split('/'), patternParts)) return;
    const absolute = relative ? await safePath(ctx.upstreamRoot, relative) : baseAbs;
    const stat = await lstatOrNull(absolute);
    if (!stat) return;
    if (stat.isSymbolicLink()) throw new Error('Workspace copy cannot follow links: ' + relative);
    if (relative && matcher.test(relative)) {
      const fromBase = base ? relative.slice(base.length + 1) : relative;
      const dest = fromBase ? `${to}/${fromBase}` : to;
      if (stat.isDirectory()) {
        const destAbs = await safePath(ctx.targetRoot, dest);
        const existing = await lstatOrNull(destAbs);
        if (existing && !existing.isDirectory()) throw new Error('Copy destination is not a directory: ' + dest);
        await copyDirectory(ctx, relative, dest);
      } else if (stat.isFile()) {
        await copyFile(ctx, relative, dest);
      } else {
        throw new Error('Unsupported workspace copy entry: ' + relative);
      }
      return;
    }
    if (stat.isDirectory()) {
      const children = await fs.readdir(absolute);
      for (const child of children) {
        if (child.toLowerCase() === '.git') continue;
        await visit(relative ? `${relative}/${child}` : child);
      }
    }
  };
  await visit(base);
}

async function trackedFileSet(root: string): Promise<Set<string>> {
  try {
    if (!await isRepository(root)) return new Set();
    const [files, changes] = await Promise.all([listFiles(root, false), changedFiles(root)]);
    const untracked = new Set(changes
      .filter(change => change.status === '?')
      .map(change => normalizeStoredPath(change.path)));
    return new Set(files.map(normalizeStoredPath).filter(file => !untracked.has(file)));
  } catch {
    return new Set();
  }
}

async function runHook(
  label: 'before_start' | 'after_complete' | 'before_finish',
  command: string,
  cwd: string,
  env: NodeJS.ProcessEnv,
  options: LinkHookOptions,
  append: (text: string) => void,
): Promise<string | null> {
  const trimmed = command.trim();
  if (!trimmed) return null;
  append(`$ ${trimmed}\n`);
  try {
    await runSetupCommand(trimmed, cwd, env, append, options.timeoutMs ?? DEFAULT_HOOK_TIMEOUT_MS, options.signal);
    return null;
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    const failure = `${label} hook failed: ${message}`;
    append(failure + '\n');
    return failure;
  }
}

function requireActiveWorkspace(childTaskId: string): Workspace {
  const workspace = activeWorkspace(childTaskId);
  if (!workspace || workspace.status === 'removed') throw new DomainError('Workspace is unavailable', 409);
  return workspace;
}

/**
 * Copies files of active upstream links into the target workspace and runs their `before_start` hooks.
 * Security and copy errors throw; hook failures are returned in the result with their log.
 */
export async function applyRepoLinksForTarget(childTaskId: string, options: LinkHookOptions = {}): Promise<LinkRunResult> {
  const record = getMultitaskRepoByChildTask(childTaskId);
  if (!record) return { ok: true, log: '', error: '' };
  const workspace = requireActiveWorkspace(childTaskId);
  const targetProject = getProject(record.project_id);
  if (!targetProject) throw new DomainError('Project not found', 404);
  const log = createLog(options);
  const sharedDir = await sharedDirForMultitask(record.parent_task_id);
  const links = activeLinksForTarget(record);
  const cleanupFiles = new Map<string, boolean>();
  for (const entry of record.cleanup_files) cleanupFiles.set(normalizeStoredPath(entry.path), entry.tracked);
  let cleanupDirty = false;
  const persistCleanup = () => {
    if (!cleanupDirty) return;
    const files: MultitaskCleanupFile[] = [...cleanupFiles].map(([filePath, tracked]) => ({ path: filePath, tracked }));
    updateMultitaskRepo(record.id, { cleanup_files: files });
    cleanupDirty = false;
  };
  const tracked = await trackedFileSet(workspace.path);
  const ctx: CopyContext = {
    upstreamRoot: '',
    targetRoot: workspace.path,
    cleanup: false,
    tracked,
    recordCleanup(relative, isTracked) {
      const key = normalizeStoredPath(relative);
      if (cleanupFiles.get(key) === isTracked) return;
      cleanupFiles.set(key, isTracked);
      cleanupDirty = true;
    },
    append: log.append,
  };
  for (const item of links) {
    const upstreamWorkspace = activeWorkspace(item.upstream.child_task_id);
    if (!upstreamWorkspace || upstreamWorkspace.status === 'removed') throw new DomainError('Upstream workspace is unavailable', 409);
    ctx.upstreamRoot = upstreamWorkspace.path;
    for (const rule of item.link.copy_files) await applyCopyRule(ctx, rule);
    persistCleanup();
    const env = { ...process.env, ...targetProject.config.extra_env, ...workspaceEnv(workspace), PLANGENT_SHARED_DIR: sharedDir };
    const error = await runHook('before_start', item.link.before_start, workspace.path, env, options, log.append);
    if (error) return { ok: false, log: log.text, error };
  }
  persistCleanup();
  return { ok: true, log: log.text, error: '' };
}

/**
 * Runs `after_complete` hooks of links where the task's repo is upstream for at least one
 * downstream repo of a strictly later stage.
 */
export async function runAfterCompleteHooks(childTaskId: string, options: LinkHookOptions = {}): Promise<LinkRunResult> {
  const record = getMultitaskRepoByChildTask(childTaskId);
  if (!record) return { ok: true, log: '', error: '' };
  const workspace = requireActiveWorkspace(childTaskId);
  const project = getProject(record.project_id);
  if (!project) throw new DomainError('Project not found', 404);
  const groupId = groupIdFor(record.project_id, record.parent_task_id);
  if (!groupId) return { ok: true, log: '', error: '' };
  const group = getProject(groupId);
  if (!group || group.kind !== 'group') return { ok: true, log: '', error: '' };
  const repos = listMultitaskRepoRecords(record.parent_task_id);
  const links = listGroupRepoLinks(groupId)
    .filter(link => link.upstream_project_id === record.project_id
      && repos.some(repo => repo.project_id === link.target_project_id && repo.stage_order > record.stage_order))
    .sort((a, b) => a.position - b.position
      || a.created_at.localeCompare(b.created_at)
      || a.id.localeCompare(b.id));
  if (!links.length) return { ok: true, log: '', error: '' };
  const log = createLog(options);
  const sharedDir = await sharedDirForMultitask(record.parent_task_id);
  const env = { ...process.env, ...project.config.extra_env, ...workspaceEnv(workspace), PLANGENT_SHARED_DIR: sharedDir };
  for (const link of links) {
    const error = await runHook('after_complete', link.after_complete, workspace.path, env, options, log.append);
    if (error) return { ok: false, log: log.text, error };
  }
  return { ok: true, log: log.text, error: '' };
}

/**
 * Reverts tracked copies to HEAD, deletes copied untracked files, clears the cleanup record
 * and runs `before_finish` hooks of active links into the target.
 */
export async function cleanupLinkFilesAndRunBeforeFinish(childTaskId: string, options: LinkHookOptions = {}): Promise<LinkRunResult> {
  const record = getMultitaskRepoByChildTask(childTaskId);
  if (!record) return { ok: true, log: '', error: '' };
  const workspace = requireActiveWorkspace(childTaskId);
  const targetProject = getProject(record.project_id);
  if (!targetProject) throw new DomainError('Project not found', 404);
  const log = createLog(options);
  const sharedDir = await sharedDirForMultitask(record.parent_task_id);
  const files = [...new Set(record.cleanup_files.map(entry => normalizeStoredPath(entry.path)))];
  for (const relative of files) await safePath(workspace.path, relative);
  if (files.length) {
    if (await isRepository(workspace.path)) {
      await discard(workspace.path, files, { signal: options.signal });
    } else {
      for (const relative of files) {
        const absolute = await safePath(workspace.path, relative);
        await fs.rm(absolute, { recursive: true, force: true });
      }
    }
    log.append(`Cleaned ${files.length} link file(s)\n`);
  }
  if (record.cleanup_files.length) updateMultitaskRepo(record.id, { cleanup_files: [] });
  const links = activeLinksForTarget(record);
  const env = { ...process.env, ...targetProject.config.extra_env, ...workspaceEnv(workspace), PLANGENT_SHARED_DIR: sharedDir };
  for (const item of links) {
    const error = await runHook('before_finish', item.link.before_finish, workspace.path, env, options, log.append);
    if (error) return { ok: false, log: log.text, error };
  }
  return { ok: true, log: log.text, error: '' };
}
