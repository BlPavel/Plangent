/**
 * Connection of the native workflows addon to the Node server.
 *
 * `NativeWorkflows` delegates instruction mutations, proposal application and
 * filesystem synchronization to `plangent-workflows` over the shared
 * `NativeRuntime`. SQLite transactions, file projection rollback and
 * best-effort `.git/info/exclude` updates stay in Rust; this adapter only
 * converts JSON shapes and restores typed failures.
 */
import type { LibraryItem, SettingsProposal } from '@contracts';
import { loadNativeAddon } from '../native/addon';
import type { NativeCallResult, NativeDocsHooks, NativeError, NativeWorkflows } from '../native/addon';
import { ensureNativeRuntime } from '../native/runtime';

export interface LibraryItemWithContent extends LibraryItem {
  content: string;
  overrides: Record<string, string>;
}

export interface ExcludeSyncWarning {
  repo_root: string;
  message: string;
}

export interface LibraryMutationResult<T> {
  item: T;
  exclude_warnings: ExcludeSyncWarning[];
}

export type ApplyLibraryProposalOutcome =
  | {
      outcome: 'applied';
      item: LibraryItemWithContent;
      exclude_warnings: ExcludeSyncWarning[];
    }
  | {
      outcome: 'stale';
      proposal_id: string;
      reason: string;
    };

export type SettingsChangedArea =
  | 'app_settings'
  | 'git_settings'
  | 'roles'
  | 'queue'
  | 'feedback'
  | 'projects'
  | 'sources'
  | 'repo_links'
  | 'agents'
  | 'restrictions';

export type ApplySettingsProposalOutcome =
  | {
      outcome: 'applied';
      proposal: SettingsProposal;
      changed_areas: SettingsChangedArea[];
      exclude_warnings: ExcludeSyncWarning[];
    }
  | {
      outcome: 'stale';
      proposal: SettingsProposal;
      reason: string;
    };

let instance: NativeWorkflows | undefined;

function workflowsNative(): NativeWorkflows {
  ensureNativeRuntime();
  instance ??= new (loadNativeAddon().NativeWorkflows)();
  return instance;
}

function payload(value: unknown): string {
  return JSON.stringify(value === undefined ? null : value);
}

function restoreError(failure: NativeError | null | undefined): Error {
  const error: NativeError = failure ?? {
    code: 'internal',
    message: 'Workflow operation failed',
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

export async function saveLibraryItem(
  input: unknown,
): Promise<LibraryMutationResult<LibraryItemWithContent>> {
  return decode<LibraryMutationResult<LibraryItemWithContent>>(
    await workflowsNative().saveLibraryItem(payload(input)),
  );
}

export async function applyLibraryProposal(
  proposalId: string,
  override?: unknown,
): Promise<ApplyLibraryProposalOutcome> {
  return decode<ApplyLibraryProposalOutcome>(
    await workflowsNative().applyLibraryProposal(
      proposalId,
      override === undefined || override === null ? null : payload(override),
    ),
  );
}

export async function removeLibraryItem(
  id: string,
  projectId?: string | null,
): Promise<LibraryMutationResult<LibraryItemWithContent>> {
  return decode<LibraryMutationResult<LibraryItemWithContent>>(
    await workflowsNative().removeLibraryItem(id, projectId ?? null),
  );
}

export async function setLibraryOverride(
  itemId: string,
  agentType: string,
  content: string | null,
): Promise<LibraryMutationResult<LibraryItemWithContent>> {
  return decode<LibraryMutationResult<LibraryItemWithContent>>(
    await workflowsNative().setLibraryOverride(itemId, agentType, content),
  );
}

export async function syncAllInstructions(): Promise<ExcludeSyncWarning[]> {
  return decode<ExcludeSyncWarning[]>(await workflowsNative().syncAllInstructions());
}

export async function syncExcludes(
  projectIds?: string[] | null,
): Promise<ExcludeSyncWarning[]> {
  return decode<ExcludeSyncWarning[]>(
    await workflowsNative().syncExcludes(projectIds ? payload(projectIds) : null),
  );
}

export function syncWorkspaceInstructions(projectId: string, root: string): void {
  decode<null>(workflowsNative().syncWorkspaceInstructions(projectId, root));
}

export function cleanupAgentLayout(layout: unknown): void {
  decode<null>(workflowsNative().cleanupAgentLayout(payload(layout)));
}

export async function resyncAfterRegroup(before: unknown, after: unknown): Promise<void> {
  decode<null>(await workflowsNative().resyncAfterRegroup(payload(before), payload(after)));
}

export async function applySettingsProposal(
  proposalId: string,
  docsHooks: NativeDocsHooks,
): Promise<ApplySettingsProposalOutcome> {
  return decode<ApplySettingsProposalOutcome>(
    await workflowsNative().applySettingsProposal(proposalId, docsHooks),
  );
}
