/**
 * Connection of the native projects addon to the Node server.
 *
 * The `NativeProjects` handle delegates to the shared `NativeRuntime`; all
 * project lifecycle, group README, access-root and Git folder setup logic
 * lives in `plangent-projects`. The Node side keeps the synchronous
 * `docs-sources` hooks: the core facade builds them over the docs engine and
 * passes them per call, so this adapter never imports the `core` layer.
 *
 * Native failures are restored as the public error classes existing callers
 * handle: `validation` as `ProjectError`, `reuse_existing` as
 * `ExistingCloneError`, Git failures as `GitOperationError`, integrations
 * failures as `IntegrationError` and `cancelled` as `AbortError`.
 */
import type {
  GitSettings,
  GroupRepoLink,
  Project,
  ProjectConfig,
  ProjectKind,
} from '../../models';
import type { DocsSelection, SourceType } from '../../models/integrations';
import { IntegrationError } from '../../models/integration-error';
import { ExistingCloneError, ProjectConflictError, ProjectError } from '../../models/project-error';
import { GitOperationError } from '../git/errors';
import type { GitOperationOptions } from '../git/adapter';
import { loadNativeAddon } from '../native/addon';
import type {
  NativeCallResult,
  NativeDocsHooks,
  NativeError,
  NativeProjects,
  NativeWorkflows,
} from '../native/addon';
import { ensureNativeRuntime } from '../native/runtime';

// ---------------------------------------------------------------------------
// Public shapes kept by the remaining Node consumers

export interface ProjectInput {
  kind?: ProjectKind;
  name: string;
  key?: string | null;
  repo_path?: string;
  group_id?: string | null;
  icon?: string;
  description?: string;
  default_agent_id?: string | null;
  config?: ProjectConfig;
  hide_from_git?: boolean;
  clone_url?: string;
  host_project_path?: string;
  git_settings?: Partial<GitSettings>;
  source_type?: SourceType;
  connection_id?: string | null;
  docs_config?: Record<string, unknown>;
  docs_selection?: DocsSelection[];
}

export interface CreateProjectOptions extends GitOperationOptions {
  reuseExisting?: boolean;
}

export interface ProjectGitInspection {
  repository: boolean;
  clone_url: string;
  host_project_path: string;
  connection_id: string | null;
}

export interface ProjectWithActiveTasks extends Project {
  active_tasks: number;
}

// ---------------------------------------------------------------------------
// Native instance and database lifecycle

let instance: NativeProjects | undefined;
let workflowsInstance: NativeWorkflows | undefined;

function native(): NativeProjects {
  instance ??= new (loadNativeAddon().NativeProjects)();
  return instance;
}

function workflowsNative(): NativeWorkflows {
  ensureNativeRuntime();
  workflowsInstance ??= new (loadNativeAddon().NativeWorkflows)();
  return workflowsInstance;
}

/** Ensures the shared native runtime opened the migrated database. */
function ensureReady(): NativeProjects {
  ensureNativeRuntime();
  return native();
}

// ---------------------------------------------------------------------------
// Result decoding and error restoration

interface NativeProjectDetails {
  kind?: string;
  code?: string;
  status?: number;
}

function parseDetails(details: string | null | undefined): NativeProjectDetails | null {
  if (!details) return null;
  try {
    return JSON.parse(details) as NativeProjectDetails;
  } catch {
    return null;
  }
}

function abortError(message: string): Error {
  const error = new Error(message || 'The operation was aborted');
  error.name = 'AbortError';
  return error;
}

function restoreError(failure: NativeError | null | undefined): Error {
  const error: NativeError = failure ?? {
    code: 'internal',
    message: 'Project operation failed',
    status: 500,
  };
  if (error.code === 'reuse_existing') return new ExistingCloneError(error.message);
  if (error.code === 'conflict') return new ProjectConflictError(error.message);
  if (error.code === 'cancelled') return abortError(error.message);
  if (error.code === 'validation') return new ProjectError(error.message);
  const details = parseDetails(error.details);
  if (details?.kind === 'integration' || error.code.startsWith('integration_')) {
    const code = details?.code ?? error.code.replace(/^integration_/, '');
    return new IntegrationError(error.message, code, details?.status ?? error.status);
  }
  if (
    details?.kind === 'git'
    || error.code.startsWith('git_')
    || (error.output !== undefined && error.output !== null)
  ) {
    const gitError = new GitOperationError(error.message, error.output ?? '', error.code);
    gitError.status = error.status;
    return gitError;
  }
  return Object.assign(new Error(error.message), { code: error.code, status: error.status });
}

function decode<T>(result: NativeCallResult): T {
  if (!result.ok) throw restoreError(result.error);
  return (result.json ? JSON.parse(result.json) : null) as T;
}

function payload(value: unknown): string {
  return JSON.stringify(value === undefined ? null : value);
}

// ---------------------------------------------------------------------------
// Project lifecycle

export function listProjects(kind?: ProjectKind): Project[] {
  return decode(ensureReady().listProjects(kind ?? null));
}

export function getProject(id: string): Project | null {
  return decode(ensureReady().getProject(id)) ?? null;
}

export function getProjectByKey(key: string): Project | null {
  return decode(ensureReady().getProjectByKey(key)) ?? null;
}

export function groupMembers(groupId: string): Project[] {
  return decode(ensureReady().groupMembers(groupId));
}

export function listProjectsWithActiveTasks(): ProjectWithActiveTasks[] {
  return decode(ensureReady().listProjectsWithActiveTasks());
}

export function createProject(input: ProjectInput, docsHooks: NativeDocsHooks): Project {
  return decode(workflowsNative().createProject(payload(input), docsHooks));
}

export async function updateProject(
  id: string,
  input: Partial<ProjectInput>,
  docsHooks: NativeDocsHooks,
): Promise<Project | null> {
  return decode(await workflowsNative().updateProject(id, payload(input), docsHooks)) ?? null;
}

export function deleteProject(id: string, docsHooks: NativeDocsHooks): boolean {
  return decode(ensureReady().deleteProject(id, docsHooks));
}

// ---------------------------------------------------------------------------
// Groups and agent access roots

export function groupFolder(id: string): string {
  return decode(ensureReady().groupFolder(id));
}

export async function syncGroupReadme(groupId: string): Promise<void> {
  decode(await ensureReady().syncGroupReadme(groupId));
}

export function writableRoots(project: Project): string[] {
  return decode(ensureReady().writableRoots(payload(project)));
}

export function readOnlyRoots(): string[] {
  return decode(ensureReady().readOnlyRoots());
}

export function mentionedReferences(project: Project, text: string): string {
  return decode(ensureReady().mentionedReferences(payload(project), text));
}

// ---------------------------------------------------------------------------
// Group repository links

export function listGroupRepoLinks(groupId: string): GroupRepoLink[] {
  return decode(ensureReady().listGroupRepoLinks(groupId));
}

export function getGroupRepoLink(linkId: string): GroupRepoLink | null {
  return decode(ensureReady().getGroupRepoLink(linkId)) ?? null;
}

export function createGroupRepoLink(groupId: string, input: unknown): GroupRepoLink {
  return decode(ensureReady().createGroupRepoLink(groupId, payload(input)));
}

export function updateGroupRepoLink(
  groupId: string,
  linkId: string,
  input: unknown,
): GroupRepoLink {
  return decode(ensureReady().updateGroupRepoLink(groupId, linkId, payload(input)));
}

export function deleteGroupRepoLink(groupId: string, linkId: string): void {
  decode(ensureReady().deleteGroupRepoLink(groupId, linkId));
}

// ---------------------------------------------------------------------------
// Git inspection and folder setup

export async function inspectProjectGit(root: string): Promise<ProjectGitInspection> {
  return decode(await ensureReady().inspectProjectGit(root));
}

export async function createProjectFromFolder(
  input: ProjectInput,
  clone = false,
  options: CreateProjectOptions = {},
  docsHooks: NativeDocsHooks,
): Promise<Project> {
  options.signal?.throwIfAborted();
  const target = workflowsNative();
  const operation = target.beginOperation(options.onOutput ?? null);
  const onAbort = () => target.cancelOperation(operation);
  options.signal?.addEventListener('abort', onAbort, { once: true });
  try {
    const result = await target.createProjectFromFolder(
      operation,
      payload(input),
      JSON.stringify({
        clone,
        reuseExisting: options.reuseExisting === true,
        timeoutMs: options.timeoutMs,
      }),
      docsHooks,
    );
    return decode(result);
  } catch (error) {
    options.signal?.throwIfAborted();
    throw error;
  } finally {
    options.signal?.removeEventListener('abort', onAbort);
    target.finishOperation(operation);
  }
}
