/**
 * The application commit path and the guarded Git actions on top of the
 * adapter-backed operations. Message assembly and validation run in the Rust
 * module; the application only resolves the project policy and permissions.
 */
export * from '../../../infrastructure/git/operations';
import { gitAdapter, type CommitMessageInput as NativeCommitMessageInput, type CommitMessageSettings } from '../../../infrastructure/git/adapter';
import { GitOperationError } from '../../../infrastructure/git/errors';
import { check, repositoryPaths, assertNoGitOperation, type GitOperationOptions } from '../../../infrastructure/git/operations';
import { DomainError } from '../../../models/domain-error';
import type { CommitMessageInput } from '../commits/commit-message';
import type { GitSettings } from '../../settings';

export function messageSettings(settings: GitSettings): CommitMessageSettings {
  return {
    forbiddenPatterns: settings.forbidden_patterns,
    commitPattern: settings.commit_pattern,
    includeDescription: settings.include_description,
  };
}

export function messageInput(input: CommitMessageInput): NativeCommitMessageInput {
  return {
    title: input.title,
    body: input.body ?? null,
    includeDescription: input.includeDescription ?? null,
    includeCoauthors: input.includeCoauthors ?? null,
    coauthors: (input.coauthors ?? []).map(author => ({ name: author.name, email: author.email })),
  };
}

/** The application commit path. The native module serializes the checkout write. */
export async function commit(root: string, input: CommitMessageInput, getSettings: () => GitSettings, options: GitOperationOptions = {}, overrideForbidden = false, paths?: string[], skipHooks = false) {
  await check(root, options, true);
  await assertNoGitOperation(root);
  const settings = getSettings();
  const nativeInput = messageInput(input);
  const nativeSettings = messageSettings(settings);
  const prepared = gitAdapter().changes.prepareCommitMessage({ input: nativeInput, settings: nativeSettings });
  if (prepared.message.length > 1024 * 1024) throw new DomainError('Commit message too large');
  const forbidden = prepared.violations.some(item => item.kind === 'forbidden');
  if (forbidden && !overrideForbidden)
    throw new GitOperationError('Forbidden text in commit message. Explicit override is required.', '', 'forbidden_message');
  // An explicit list commits only those paths, leaving other staged changes untouched.
  const selected = paths === undefined ? [] : repositoryPaths(root, paths);
  // Hooks are skipped only when the developer explicitly asked for it after a failure.
  const outcome = await gitAdapter().changes.commit(root, {
    input: nativeInput, settings: nativeSettings, paths: selected,
    skipHooks, allowForbidden: overrideForbidden,
  }, { signal: options.signal, timeoutMs: options.timeoutMs, onOutput: options.onOutput });
  return outcome.output;
}

/** Rewrites the last commit with an optional new message and optional selected paths. */
export async function amend(root: string, input: CommitMessageInput | null, getSettings: () => GitSettings, options: GitOperationOptions = {}, overrideForbidden = false, paths?: string[]) {
  await check(root, options, true);
  await assertNoGitOperation(root);
  const settings = getSettings();
  const nativeSettings = messageSettings(settings);
  let nativeInput: ReturnType<typeof messageInput> | null = null;
  if (input) {
    nativeInput = messageInput(input);
    const prepared = gitAdapter().changes.prepareCommitMessage({ input: nativeInput, settings: nativeSettings });
    if (prepared.message.length > 1024 * 1024) throw new DomainError('Commit message too large');
    const forbidden = prepared.violations.some(item => item.kind === 'forbidden');
    if (forbidden && !overrideForbidden)
      throw new GitOperationError('Forbidden text in commit message. Explicit override is required.', '', 'forbidden_message');
  }
  const selected = paths === undefined ? [] : repositoryPaths(root, paths);
  const outcome = await gitAdapter().changes.amend(root, {
    input: nativeInput, settings: nativeSettings, paths: selected, allowForbidden: overrideForbidden,
  }, { signal: options.signal, timeoutMs: options.timeoutMs, onOutput: options.onOutput });
  return outcome.output;
}

/** Combines the last `count` commits into one and keeps uncommitted changes untouched. */
export async function squashCommits(root: string, count: number, input: CommitMessageInput, getSettings: () => GitSettings, options: GitOperationOptions = {}, overrideForbidden = false) {
  await check(root, options, true);
  await assertNoGitOperation(root);
  if (!Number.isInteger(count) || count < 2) throw new DomainError('Squash needs at least two commits');
  const settings = getSettings();
  const nativeInput = messageInput(input);
  const nativeSettings = messageSettings(settings);
  const prepared = gitAdapter().changes.prepareCommitMessage({ input: nativeInput, settings: nativeSettings });
  if (prepared.message.length > 1024 * 1024) throw new DomainError('Commit message too large');
  const forbidden = prepared.violations.some(item => item.kind === 'forbidden');
  if (forbidden && !overrideForbidden)
    throw new GitOperationError('Forbidden text in commit message. Explicit override is required.', '', 'forbidden_message');
  const outcome = await gitAdapter().changes.squash(root, {
    count, input: nativeInput, settings: nativeSettings, allowForbidden: overrideForbidden,
  }, { signal: options.signal, timeoutMs: options.timeoutMs, onOutput: options.onOutput });
  return outcome.output;
}
