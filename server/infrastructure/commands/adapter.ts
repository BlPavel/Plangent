/**
 * Connection of the native commands addon to the Node server.
 *
 * `NativeCommands` owns the process-wide `plangent-commands` facade: the
 * heavy-slot queue, the temporary command logs and the process-tree
 * terminator are shared by every session. This adapter is the only caller of
 * that class: it converts the TypeScript request/result shapes to the JSON of
 * the Rust contract, links an `AbortSignal` to `cancelCommand(operationId)` and
 * restores native failures with their stable `code` and `status`. Project
 * launch-command discovery also runs in the crate and is exposed here through
 * `listLaunchCommands`.
 */
import { randomUUID } from 'node:crypto';
import type { LaunchCommand } from '@contracts';
import { loadNativeAddon } from '../native/addon';
import type { NativeCallResult, NativeCommands, NativeError } from '../native/addon';

export type PermissionPolicy = 'read-only' | 'ask' | 'allow-edits' | 'allow-all';
export type RestrictionKind = 'command' | 'read_file' | 'write_file';
export type RestrictionMatchMode = 'glob' | 'substring' | 'regex';
export type RestrictionAction = 'ask' | 'deny';

/** One effective restriction rule passed with every evaluation request. */
export interface RestrictionRule {
  id: string;
  kind: RestrictionKind;
  pattern: string;
  matchMode: RestrictionMatchMode;
  action: RestrictionAction;
  title: string;
}

export type DecisionOutcome = 'allow' | 'ask' | 'deny';
export type DecisionReasonKind =
  | 'policy'
  | 'restriction_rule'
  | 'git_write_refused'
  | 'shell_routing_redirect'
  | 'shell_file_write_refused'
  | 'outside_scope';

export interface MatchedRuleInfo {
  id: string;
  kind: RestrictionKind;
  action: RestrictionAction;
  title: string;
  pattern: string;
}

export interface EvaluationDecision {
  outcome: DecisionOutcome;
  reasonKind: DecisionReasonKind;
  matchedRule: MatchedRuleInfo | null;
}

export interface FolderScope {
  /** Session working folder, separate from writable roots (e.g. private MR review). */
  root?: string | null;
  writable: string[];
  readOnly?: string[];
  files?: string[] | null;
  restrictWrites?: boolean;
}

export interface ToolCallContext {
  kind?: string | null;
  title?: string | null;
  rawInput?: unknown;
  locations?: string[];
  diffPaths?: string[];
}

export interface EvaluatePermissionRequest {
  policy: PermissionPolicy;
  toolCall: ToolCallContext;
  scope?: FolderScope | null;
  role?: string | null;
  redirectCommands?: boolean;
  isApplicationTool?: boolean;
  rules?: RestrictionRule[];
  cwd?: string | null;
}

export type FsOperationKind = 'read' | 'write';

export interface EvaluateFsRequest {
  policy: PermissionPolicy;
  operation: FsOperationKind;
  path: string;
  scope?: FolderScope | null;
  role?: string | null;
  rules?: RestrictionRule[];
}

export interface CommandRequest {
  owner: string;
  command: string;
  cwd: string;
  env?: NodeJS.ProcessEnv;
  /** Heavy commands wait for a free slot; light ones start at once. */
  heavy: boolean;
  timeoutMs: number;
  queueTimeoutMs?: number;
  signal?: AbortSignal;
  maxChars?: number;
  /** Configured slot limit for this launch; `0` selects the automatic value. */
  slotLimit?: number;
}

export interface CommandResult {
  id: string;
  exitCode: number | null;
  signal: NodeJS.Signals | null;
  timedOut: boolean;
  cancelled: boolean;
  queueTimedOut: boolean;
  waitedMs: number;
  ranMs: number;
  output: string;
  omittedLines: number;
}

export interface CommandLogOptions {
  grep?: string;
  from?: number;
  count?: number;
  maxChars?: number;
}

export interface CommandLogSlice {
  text: string;
  totalLines: number;
}

export interface SlotEntry {
  owner: string;
  command: string;
  sinceMs: number;
}

export interface SlotStatus {
  limit: number;
  running: SlotEntry[];
  waiting: SlotEntry[];
}

// ---------------------------------------------------------------------------
// Native protocol types (snake_case JSON of the Rust contract)

interface NativeRestrictionRule {
  id: string;
  kind: RestrictionKind;
  pattern: string;
  match_mode: RestrictionMatchMode;
  action: RestrictionAction;
  title: string;
}

interface NativeFolderScope {
  root: string | null;
  writable: string[];
  read_only: string[];
  files: string[] | null;
  restrict_writes: boolean;
}

interface NativeToolCallContext {
  kind: string | null;
  title: string | null;
  raw_input: unknown;
  locations: string[];
  diff_paths: string[];
}

interface NativeEvaluatePermissionRequest {
  policy: PermissionPolicy;
  tool_call: NativeToolCallContext;
  scope: NativeFolderScope | null;
  role: string | null;
  redirect_commands: boolean;
  is_application_tool: boolean;
  rules: NativeRestrictionRule[];
  cwd: string | null;
}

interface NativeEvaluateFsRequest {
  policy: PermissionPolicy;
  operation: FsOperationKind;
  path: string;
  scope: NativeFolderScope | null;
  role: string | null;
  rules: NativeRestrictionRule[];
}

interface NativeMatchedRuleInfo {
  id: string;
  kind: RestrictionKind;
  action: RestrictionAction;
  title: string;
  pattern: string;
}

interface NativeEvaluationDecision {
  outcome: DecisionOutcome;
  reason_kind: DecisionReasonKind;
  matched_rule: NativeMatchedRuleInfo | null;
}

interface NativeCommandRequest {
  owner: string;
  command: string;
  cwd: string;
  env: Record<string, string>;
  heavy: boolean;
  timeout_ms: number;
  queue_timeout_ms: number | null;
  max_chars: number | null;
  slot_limit: number;
}

interface NativeCommandResult {
  id: string;
  exit_code: number | null;
  signal: string | null;
  timed_out: boolean;
  cancelled: boolean;
  queue_timed_out: boolean;
  waited_ms: number;
  ran_ms: number;
  output: string;
  omitted_lines: number;
}

interface NativeCommandLogQuery {
  owner: string;
  command_id: string;
  grep: string | null;
  from: number | null;
  count: number | null;
  max_chars: number | null;
}

interface NativeCommandLogSlice {
  text: string;
  total_lines: number;
}

interface NativeSlotEntry {
  owner: string;
  command: string;
  since_ms: number;
}

interface NativeSlotStatus {
  limit: number;
  running: NativeSlotEntry[];
  waiting: NativeSlotEntry[];
}

// ---------------------------------------------------------------------------
// Native instance and result decoding

let instance: NativeCommands | undefined;

function native(): NativeCommands {
  instance ??= new (loadNativeAddon().NativeCommands)();
  return instance;
}

function restoreError(failure: NativeError | null | undefined): Error {
  const error: NativeError = failure ?? {
    code: 'io',
    message: 'Command operation failed',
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

// ---------------------------------------------------------------------------
// Request/result conversion

function toNativeRule(rule: RestrictionRule): NativeRestrictionRule {
  return {
    id: rule.id,
    kind: rule.kind,
    pattern: rule.pattern,
    match_mode: rule.matchMode,
    action: rule.action,
    title: rule.title,
  };
}

function toNativeScope(scope: FolderScope | null | undefined): NativeFolderScope | null {
  if (!scope) return null;
  return {
    root: scope.root ?? null,
    writable: scope.writable,
    read_only: scope.readOnly ?? [],
    files: scope.files ?? null,
    restrict_writes: scope.restrictWrites === true,
  };
}

function toDecision(value: NativeEvaluationDecision): EvaluationDecision {
  return {
    outcome: value.outcome,
    reasonKind: value.reason_kind,
    matchedRule: value.matched_rule
      ? {
          id: value.matched_rule.id,
          kind: value.matched_rule.kind,
          action: value.matched_rule.action,
          title: value.matched_rule.title,
          pattern: value.matched_rule.pattern,
        }
      : null,
  };
}

function toCommandResult(value: NativeCommandResult): CommandResult {
  return {
    id: value.id,
    exitCode: value.exit_code,
    signal: value.signal as NodeJS.Signals | null,
    timedOut: value.timed_out,
    cancelled: value.cancelled,
    queueTimedOut: value.queue_timed_out,
    waitedMs: value.waited_ms,
    ranMs: value.ran_ms,
    output: value.output,
    omittedLines: value.omitted_lines,
  };
}

function toSlotEntry(entry: NativeSlotEntry): SlotEntry {
  return {
    owner: entry.owner,
    command: entry.command,
    sinceMs: entry.since_ms,
  };
}

function stringEnv(env: NodeJS.ProcessEnv | undefined): Record<string, string> {
  const result: Record<string, string> = {};
  for (const [key, value] of Object.entries(env ?? {})) {
    if (value !== undefined) result[key] = value;
  }
  return result;
}

// ---------------------------------------------------------------------------
// Public API

export function autoSlotLimit(): number {
  return native().autoSlotLimit();
}

export function evaluatePermission(request: EvaluatePermissionRequest): EvaluationDecision {
  const nativeRequest: NativeEvaluatePermissionRequest = {
    policy: request.policy,
    tool_call: {
      kind: request.toolCall.kind ?? null,
      title: request.toolCall.title ?? null,
      raw_input: request.toolCall.rawInput ?? null,
      locations: request.toolCall.locations ?? [],
      diff_paths: request.toolCall.diffPaths ?? [],
    },
    scope: toNativeScope(request.scope),
    role: request.role ?? null,
    redirect_commands: request.redirectCommands === true,
    is_application_tool: request.isApplicationTool === true,
    rules: (request.rules ?? []).map(toNativeRule),
    cwd: request.cwd ?? null,
  };
  const result = decode<NativeEvaluationDecision>(
    native().evaluatePermission(JSON.stringify(nativeRequest)),
  );
  return toDecision(result);
}

export function evaluateFsOperation(request: EvaluateFsRequest): EvaluationDecision {
  const nativeRequest: NativeEvaluateFsRequest = {
    policy: request.policy,
    operation: request.operation,
    path: request.path,
    scope: toNativeScope(request.scope),
    role: request.role ?? null,
    rules: (request.rules ?? []).map(toNativeRule),
  };
  const result = decode<NativeEvaluationDecision>(
    native().evaluateFsOperation(JSON.stringify(nativeRequest)),
  );
  return toDecision(result);
}

export async function runCommand(request: CommandRequest): Promise<CommandResult> {
  const target = native();
  const operationId = randomUUID();
  const nativeRequest: NativeCommandRequest = {
    owner: request.owner,
    command: request.command,
    cwd: request.cwd,
    env: stringEnv(request.env),
    heavy: request.heavy,
    timeout_ms: request.timeoutMs,
    queue_timeout_ms: request.queueTimeoutMs ?? null,
    max_chars: request.maxChars ?? null,
    slot_limit: request.slotLimit ?? 0,
  };
  const pending = target.runCommand(JSON.stringify(nativeRequest), operationId);
  const onAbort = () => {
    target.cancelCommand(operationId);
  };
  const { signal } = request;
  signal?.addEventListener('abort', onAbort, { once: true });
  if (signal?.aborted) onAbort();
  try {
    const result = await pending;
    return toCommandResult(decode<NativeCommandResult>(result));
  } finally {
    signal?.removeEventListener('abort', onAbort);
  }
}

export function readCommandLog(
  owner: string,
  commandId: string,
  options: CommandLogOptions = {},
): CommandLogSlice {
  const query: NativeCommandLogQuery = {
    owner,
    command_id: commandId,
    grep: options.grep ?? null,
    from: options.from ?? null,
    count: options.count ?? null,
    max_chars: options.maxChars ?? null,
  };
  const slice = decode<NativeCommandLogSlice>(
    native().readCommandLog(JSON.stringify(query)),
  );
  return { text: slice.text, totalLines: slice.total_lines };
}

export function slotStatus(slotLimit = 0): SlotStatus {
  const status = decode<NativeSlotStatus>(native().slotStatus(slotLimit));
  return {
    limit: status.limit,
    running: status.running.map(toSlotEntry),
    waiting: status.waiting.map(toSlotEntry),
  };
}

export async function listLaunchCommands(root: string): Promise<LaunchCommand[]> {
  const locale = new Intl.Collator().resolvedOptions().locale;
  return decode<LaunchCommand[]>(await native().listLaunchCommands(root, locale));
}
