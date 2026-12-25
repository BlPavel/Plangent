/**
 * Connection of the native agent-instructions addon to the Node server.
 *
 * `NativeAgentInstructions` owns the `plangent-agent-instructions` facade.
 * This adapter is the only caller of that class: it converts the JSON shapes of
 * the Rust contract and restores native failures with their stable `code` and
 * `status`. Synchronous calls keep the library file transaction synchronous;
 * `syncAll` and `syncExcludes` await the Git exclude updates.
 */
import { loadNativeAddon } from '../native/addon';
import type { NativeAgentInstructions, NativeCallResult, NativeError } from '../native/addon';

/** Layout slot shape of `plangent-agent-instructions::LayoutSlot`. */
export interface NativeLayoutSlot {
  dir: string;
  global: string;
  file: string;
  asSkill?: boolean;
  asMerged?: boolean;
}

export interface NativeLayoutProfile {
  skills?: NativeLayoutSlot;
  commands?: NativeLayoutSlot;
  main?: { file: string; global: string };
}

export interface AgentLayoutDescriptor {
  agent_id: string;
  agent_name: string;
  active: boolean;
  layout_profile: NativeLayoutProfile | null;
}

export type InstructionKind = 'skill' | 'command' | 'main';
export type InstructionScope = 'global' | 'project';

export interface InstructionExportItem {
  slug: string;
  name: string;
  description: string;
  kind: InstructionKind;
  scope: InstructionScope;
  enabled: boolean;
  agent_filter: string[];
  default_body: string;
  overrides: Record<string, string>;
  frontmatter?: Record<string, unknown>;
  target_roots: string[];
}

export interface ProjectExcludeTarget {
  repo_path: string;
  hide_from_git: boolean;
  has_project_main: boolean;
}

export interface FileBackupEntry {
  path: string;
  previous_bytes_base64: string | null;
}

let instance: NativeAgentInstructions | undefined;

function native(): NativeAgentInstructions {
  instance ??= new (loadNativeAddon().NativeAgentInstructions)();
  return instance;
}

function restoreError(failure: NativeError | null | undefined): Error {
  const error: NativeError = failure ?? {
    code: 'io',
    message: 'Agent instructions operation failed',
    status: 500,
  };
  return Object.assign(new Error(error.message), {
    code: error.code,
    status: error.status,
  });
}

function decode<T>(result: NativeCallResult): T {
  if (!result.ok) throw restoreError(result.error);
  return (result.json ? JSON.parse(result.json) : null) as T;
}

function payload(value: unknown): string {
  return JSON.stringify(value === undefined ? null : value);
}

export function syncItemsFiles(
  items: InstructionExportItem[],
  activeAgents: AgentLayoutDescriptor[],
): FileBackupEntry[] {
  return decode<FileBackupEntry[]>(
    native().syncItemsFiles(payload(items), payload(activeAgents)),
  );
}

export function unsyncItemFiles(
  item: InstructionExportItem,
  activeAgents: AgentLayoutDescriptor[],
  onlyRoots: string[] | null = null,
): FileBackupEntry[] {
  return decode<FileBackupEntry[]>(
    native().unsyncItemFiles(payload(item), payload(activeAgents), payload(onlyRoots)),
  );
}

export function rollbackFiles(entries: FileBackupEntry[]): void {
  decode<null>(native().rollbackFiles(payload(entries)));
}

export async function syncAll(
  items: InstructionExportItem[],
  allAgents: AgentLayoutDescriptor[],
  projects: ProjectExcludeTarget[],
): Promise<void> {
  decode<null>(await native().syncAll(payload(items), payload(allAgents), payload(projects)));
}

export async function syncExcludes(
  projects: ProjectExcludeTarget[],
  activeAgents: AgentLayoutDescriptor[],
): Promise<void> {
  decode<null>(await native().syncExcludes(payload(projects), payload(activeAgents)));
}

export function syncWorkspace(
  root: string,
  items: InstructionExportItem[],
  activeAgents: AgentLayoutDescriptor[],
): FileBackupEntry[] {
  return decode<FileBackupEntry[]>(
    native().syncWorkspace(root, payload(items), payload(activeAgents)),
  );
}

export function removeAgentFiles(
  agent: AgentLayoutDescriptor,
  projectRoots: string[],
): void {
  decode<null>(native().removeAgentFiles(payload(agent), payload(projectRoots)));
}

export function prepareWorkspaceOverlay(
  projectRepoPath: string,
  worktreeRoot: string,
  items: InstructionExportItem[],
  activeAgents: AgentLayoutDescriptor[],
): boolean {
  return decode<boolean>(
    native().prepareWorkspaceOverlay(
      projectRepoPath,
      worktreeRoot,
      payload(items),
      payload(activeAgents),
    ),
  );
}

export function restoreWorkspaceOverlay(worktreeRoot: string): void {
  decode<null>(native().restoreWorkspaceOverlay(worktreeRoot));
}
