/**
 * Connection of the native chat addon to the Node server.
 *
 * `NativeChat` owns the `plangent-chat` facade over the shared runtime:
 * isolated domain contexts, session lifecycle, prompt queueing, permissions,
 * shell execution and the outbound event stream. This adapter is the only
 * caller of that class. It converts the JSON wire contract to the JavaScript
 * shapes existing callers handle, links `AbortSignal` to native operation
 * cancellation and restores native errors with their stable code and status.
 */
import type { AgentSession, PermissionPolicy, SessionEvent } from '@contracts';
import { ensureNativeRuntime } from '../native/runtime';
import { loadNativeAddon } from '../native/addon';
import type {
  NativeCallResult,
  NativeChat,
  NativeChatConfigure,
  NativeChatContext,
  NativeError,
} from '../native/addon';
import { restoreAgentsError } from '../agents/adapter';

// ---------------------------------------------------------------------------
// Wire contracts of `plangent-chat` (snake_case JSON of the Rust types)

export type ChatPolicyMode =
  | 'fixed_read_only'
  | { configurable: { default_policy: PermissionPolicy } };

export interface ChatProfileWire {
  policy_mode: ChatPolicyMode;
  discussion_mode: 'never' | 'when_read_only' | 'always';
  ignore_readonly_preferred_mode: boolean;
  auto_title: boolean;
  allow_agent_switch: boolean;
  allow_git_for_turn: boolean;
  allow_shell_commands: boolean;
  file_access: 'workspace' | 'none' | 'all_projects_read_only';
  write_scope: 'standard' | 'root_only' | 'root_only_no_delete_move';
  require_verified_fs_interception: boolean;
  idle_policy: { idle_timeout_ms: number; work_finished_idle_timeout_ms: number };
  turn_end: { status: string; reason: string; readonly_reason: string };
  recover_unexplained_routing: boolean;
  slash_commands: {
    name: string;
    description: string;
    prompt_template: string;
    allow_agent_namespace_bypass: boolean;
  }[];
  guidance: {
    include_command_guidance: boolean;
    include_git_guidance: boolean;
    include_mcp_guidance: boolean;
    include_file_link_guidance: boolean;
  };
  has_run_command_tool: boolean;
  has_git_action_tool: boolean;
}

export interface FolderScopeWire {
  root?: string | null;
  writable: string[];
  read_only?: string[];
  restrict_writes?: boolean;
  restrict_reads?: boolean;
}

export interface TurnContextRequestWire {
  session_id: string;
  for_boot: boolean;
  prompt_text: string;
  git_for_turn: boolean;
  needs_context: boolean;
  briefed: boolean;
  mcp_http: boolean;
}

export interface DynamicTurnContextWire {
  cwd: string;
  writable_roots: string[];
  extra_read_only_roots: string[];
  folder_scope_override?: FolderScopeWire | null;
  extra_env: Record<string, string>;
  mcp_servers: unknown[];
  system_blocks: unknown[];
  reference_query_text?: string | null;
  marks_briefed: boolean;
}

export interface CommandExecutionContextWire {
  root: string;
  writable_roots: string[];
  extra_read_only_roots: string[];
  extra_env: Record<string, string>;
}

export interface ChatContextBridge {
  resolveProfile(session: AgentSession): ChatProfileWire;
  prepareTurn(session: AgentSession, request: TurnContextRequestWire): Promise<DynamicTurnContextWire>;
  prepareCommand(session: AgentSession): Promise<CommandExecutionContextWire>;
}

export interface ChatConfigureOptions {
  onChatEvent?(event: NativeChatEvent): void;
  isApplicationTool?(toolName: string, toolCall: unknown): boolean;
  resolveContextKey?(session: AgentSession): string;
  clientVersion?: string;
  nativeToolHookUrl?: string;
}

export type NativeChatEvent =
  | { kind: 'session_event'; session_id: string; event: SessionEvent }
  | { kind: 'session_updated'; session: AgentSession }
  | { kind: 'session_deleted'; session_id: string; project_id: string | null; task_id: string | null }
  | { kind: 'stream_delta'; session_id: string; stream_kind: string; text: string }
  | { kind: 'queue_changed'; session_id: string }
  | { kind: 'thinking'; session_id: string }
  | { kind: 'turn_started'; session_id: string; text: string }
  | {
      kind: 'developer_message';
      session_id: string;
      seq: number;
      text: string;
      content_blocks: unknown[];
      previous_assistant_text: string;
    }
  | { kind: 'turn_ended'; session_id: string }
  | { kind: 'turn_idle'; session_id: string }
  | { kind: 'error_state'; session_id: string; reason: string };

export interface LiveSessionInfo {
  pid: number;
  acp_session_id?: string | null;
}

export interface PendingPermission {
  permissionId: string;
  sessionId: string;
  toolCall: {
    toolCallId?: string;
    title?: string | null;
    kind?: string | null;
    [key: string]: unknown;
  };
  options: Record<string, unknown>[];
  restrictionRule?: {
    id: string;
    title: string;
    kind: 'command' | 'read_file' | 'write_file';
    action: 'ask' | 'deny';
  };
}

interface NativePendingPermission {
  permission_id: string;
  session_id: string;
  tool_call: PendingPermission['toolCall'];
  options: Record<string, unknown>[];
  restriction_rule?: PendingPermission['restrictionRule'];
}

export interface ChatSnapshot {
  session: AgentSession;
  commands: { name: string; description: string; source: string }[];
  queue: { id: string; session_id: string; content: string }[];
  streaming: { text: string; type: string } | null;
  permissions: PendingPermission[];
}

export interface SessionAvailability {
  busy: boolean;
  resumable: boolean;
  available: boolean;
  booting: boolean;
}

export interface NativeToolDecision {
  allowed: boolean;
  reason?: string | null;
}

export interface SessionCommandInputWire {
  command: string;
  cwd?: string | null;
  heavy: boolean;
  timeout_seconds: number;
}

export interface NativeCommandResultWire {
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

export interface SessionCommandResult {
  status: 'ok' | 'failed' | 'cancelled' | 'timed_out' | 'queue_timeout';
  note?: string;
  commandId: string;
  exitCode: number | null;
  signal?: string;
  timeoutSeconds: number;
  waitedSeconds: number;
  ranSeconds: number;
  omittedLines?: number;
  output: string;
}

// ---------------------------------------------------------------------------
// Native instance and bridge configuration

type NativeChatSink = (payloadJson: string) => void;
type NativeChatRecognizer = (payloadJson: string) => boolean;
type NativeChatResolver = (sessionJson: string) => string;

let instance: NativeChat | undefined;

function native(): NativeChat {
  instance ??= new (loadNativeAddon().NativeChat)();
  return instance;
}

function chatRuntime(): NativeChat {
  ensureNativeRuntime();
  return native();
}

const bridge = {
  onChatEvent: (_payload: string) => {},
  isApplicationTool: (_payload: string) => false,
  resolveContextKey: (sessionJson: string) => {
    try {
      const session = JSON.parse(sessionJson) as AgentSession;
      return String(session.metadata?.context_key ?? session.role ?? '');
    } catch {
      return '';
    }
  },
  clientVersion: '0.0.0',
  nativeToolHookUrl: `${process.env.PLANGENT_URL ?? 'http://127.0.0.1:3001'}/mcp/native-tool`,
};

const wrappers: NativeChatConfigure = {
  onChatEvent: (payload) => {
    try {
      bridge.onChatEvent(payload);
    } catch (error) {
      console.error('[chat] onChatEvent failed:', error);
    }
  },
  isApplicationTool: (payload) => {
    try {
      return bridge.isApplicationTool(payload);
    } catch (error) {
      console.error('[chat] isApplicationTool failed:', error);
      return false;
    }
  },
  resolveContextKey: (payload) => {
    try {
      return bridge.resolveContextKey(payload);
    } catch (error) {
      console.error('[chat] resolveContextKey failed:', error);
      return '';
    }
  },
  clientVersion: bridge.clientVersion,
  nativeToolHookUrl: bridge.nativeToolHookUrl,
};

let configured = false;
let lastClientVersion = '';
let lastHookUrl = '';

function configuredWrappers(): NativeChatConfigure {
  return {
    ...wrappers,
    clientVersion: bridge.clientVersion,
    nativeToolHookUrl: bridge.nativeToolHookUrl,
  };
}

export function configure(options: ChatConfigureOptions): void {
  const onChatEvent: NativeChatSink | undefined = options.onChatEvent
    ? (payload) => {
        const event = JSON.parse(payload) as NativeChatEvent;
        options.onChatEvent!(event);
      }
    : undefined;
  if (onChatEvent) bridge.onChatEvent = onChatEvent;
  if (options.isApplicationTool) {
    const recognize = options.isApplicationTool;
    bridge.isApplicationTool = (payload) => {
      const input = JSON.parse(payload) as { toolName?: string; toolCall?: unknown };
      return recognize(input.toolName ?? '', input.toolCall ?? null);
    };
  }
  if (options.resolveContextKey) {
    const resolve = options.resolveContextKey;
    bridge.resolveContextKey = (payload) => {
      const session = JSON.parse(payload) as AgentSession;
      return resolve(session);
    };
  }
  if (options.clientVersion !== undefined) bridge.clientVersion = options.clientVersion;
  if (options.nativeToolHookUrl !== undefined) bridge.nativeToolHookUrl = options.nativeToolHookUrl;
  decode<null>(native().configure(configuredWrappers()));
  configured = true;
  lastClientVersion = bridge.clientVersion;
  lastHookUrl = bridge.nativeToolHookUrl;
}

/** Keeps the runtime launch configuration in sync with the current process settings. */
export function syncRuntimeConfig(clientVersion: string, nativeToolHookUrl: string): void {
  if (clientVersion === lastClientVersion && nativeToolHookUrl === lastHookUrl && configured) return;
  bridge.clientVersion = clientVersion;
  bridge.nativeToolHookUrl = nativeToolHookUrl;
  lastClientVersion = clientVersion;
  lastHookUrl = nativeToolHookUrl;
  if (configured) decode<null>(native().setConfig(clientVersion, nativeToolHookUrl));
}

let registeredContexts = 0;

export function registerContext(key: string, context: ChatContextBridge): void {
  const prepared: NativeChatContext = {
    resolveProfile: (sessionJson) =>
      JSON.stringify(context.resolveProfile(JSON.parse(sessionJson) as AgentSession)),
    prepareTurn: async (payloadJson) => {
      const { session, request } = JSON.parse(payloadJson) as {
        session: AgentSession;
        request: TurnContextRequestWire;
      };
      return JSON.stringify(await context.prepareTurn(session, request));
    },
    prepareCommand: async (payloadJson) => {
      const { session } = JSON.parse(payloadJson) as { session: AgentSession };
      return JSON.stringify(await context.prepareCommand(session));
    },
  };
  decode<null>(native().registerContext(key, prepared));
  registeredContexts += 1;
}

export function registeredContextCount(): number {
  return registeredContexts;
}

// ---------------------------------------------------------------------------
// Error / result conversion

function parseError(error: NativeError | null | undefined): Error {
  return restoreAgentsError(error ?? {
    code: 'internal',
    message: 'Chat operation failed',
    status: 500,
  });
}

function decode<T>(result: NativeCallResult): T {
  if (!result.ok) throw parseError(result.error);
  return (result.json ? JSON.parse(result.json) : null) as T;
}

async function withOperation<T>(
  signal: AbortSignal | undefined,
  work: (operationId: string) => Promise<NativeCallResult>,
): Promise<T> {
  const target = native();
  const operationId = target.beginOperation();
  const onAbort = () => {
    target.cancelOperation(operationId);
  };
  signal?.addEventListener('abort', onAbort, { once: true });
  if (signal?.aborted) onAbort();
  try {
    return decode<T>(await work(operationId));
  } finally {
    signal?.removeEventListener('abort', onAbort);
    target.finishOperation(operationId);
  }
}

// ---------------------------------------------------------------------------
// Session storage and lifecycle

function payload(value: unknown): string {
  return JSON.stringify(value === undefined ? null : value);
}

export function createSession(input: Record<string, unknown>): AgentSession {
  return decode<AgentSession>(chatRuntime().createSession(payload(input)));
}

export function updateSession(id: string, patch: Record<string, unknown>, notify = true): AgentSession {
  return decode<AgentSession>(chatRuntime().updateSession(id, payload(patch), notify));
}

export function updateAgentTitle(id: string, title: string): void {
  decode<null>(chatRuntime().updateAgentTitle(id, title));
}

export async function deleteSession(id: string): Promise<void> {
  decode<null>(await chatRuntime().deleteSession(id));
}

export async function startSession(id: string): Promise<LiveSessionInfo> {
  return decode<LiveSessionInfo>(await chatRuntime().startSession(id));
}

export async function sendPrompt(
  id: string,
  content: unknown[],
  options: { gitForTurn: boolean; fromDeveloper: boolean },
): Promise<void> {
  decode<null>(await chatRuntime().sendPrompt(
    id,
    payload(content),
    payload({ git_for_turn: options.gitForTurn, from_developer: options.fromDeveloper }),
  ));
}

export async function cancelSession(id: string): Promise<void> {
  decode<null>(await chatRuntime().cancelSession(id));
}

export async function closeSession(id: string): Promise<void> {
  decode<null>(await chatRuntime().closeSession(id));
}

export async function switchAgent(id: string, agentId: string): Promise<AgentSession> {
  return decode<AgentSession>(await chatRuntime().switchAgent(id, agentId));
}

export async function enableExecution(id: string, policy: PermissionPolicy): Promise<void> {
  decode<null>(await chatRuntime().enableExecution(id, policy));
}

export async function setModel(id: string, model: string): Promise<void> {
  decode<null>(await chatRuntime().setModel(id, model));
}

export async function setMode(id: string, mode: string): Promise<void> {
  decode<null>(await chatRuntime().setMode(id, mode));
}

export async function setConfig(id: string, configId: string, value: string): Promise<void> {
  decode<null>(await chatRuntime().setConfigOption(id, configId, value));
}

export function answerPermission(id: string, permissionId: string, optionId: string): void {
  decode<null>(chatRuntime().answerPermission(id, permissionId, optionId));
}

export function rejectedRestrictionRule(id: string, ruleId: string): string | null {
  return decode<string | null>(chatRuntime().rejectedRestrictionRule(id, ruleId));
}

export async function authorizeGitAction(
  id: string,
  title: string,
  signal?: AbortSignal,
): Promise<boolean> {
  return withOperation<boolean>(signal, (operationId) =>
    chatRuntime().authorizeGitAction(id, title, operationId));
}

export async function checkNativeTool(
  id: string,
  bearerToken: string,
  input: unknown,
  signal?: AbortSignal,
): Promise<NativeToolDecision | null> {
  return withOperation<NativeToolDecision | null>(signal, (operationId) =>
    chatRuntime().checkNativeTool(id, bearerToken, payload(input), operationId));
}

export async function checkNativeToolByRequest(
  bearerToken: string,
  input: unknown,
  signal?: AbortSignal,
): Promise<NativeToolDecision | null> {
  return withOperation<NativeToolDecision | null>(signal, (operationId) =>
    chatRuntime().checkNativeToolByRequest(bearerToken, payload(input), operationId));
}

export async function runSessionCommand(
  id: string,
  input: SessionCommandInputWire,
  signal?: AbortSignal,
): Promise<SessionCommandResult> {
  const wire = await withOperation<NativeCommandResultWire>(signal, (operationId) =>
    chatRuntime().runSessionCommand(id, payload(input), operationId));
  const status: SessionCommandResult['status'] = wire.queue_timed_out
    ? 'queue_timeout'
    : wire.cancelled
      ? 'cancelled'
      : wire.timed_out
        ? 'timed_out'
        : wire.exit_code === 0
          ? 'ok'
          : 'failed';
  return {
    status,
    ...(wire.queue_timed_out
      ? { note: 'All command slots stayed busy; try again later. Only short commands should use heavy=false.' }
      : {}),
    commandId: wire.id,
    exitCode: wire.exit_code,
    ...(wire.signal ? { signal: wire.signal } : {}),
    timeoutSeconds: input.timeout_seconds,
    waitedSeconds: Math.round(wire.waited_ms / 1000),
    ranSeconds: Math.round(wire.ran_ms / 1000),
    ...(wire.omitted_lines ? { omittedLines: wire.omitted_lines } : {}),
    output: wire.output,
  };
}

export function readSessionCommandOutput(
  id: string,
  query: { commandId: string; grep?: string; from?: number; count?: number },
): { text: string; totalLines: number } {
  const wire = decode<{ text: string; total_lines: number }>(
    chatRuntime().readSessionCommandOutput(id, payload({
      owner: '',
      command_id: query.commandId,
      grep: query.grep ?? null,
      from: query.from ?? null,
      count: query.count ?? null,
      max_chars: null,
    })),
  );
  return { text: wire.text, totalLines: wire.total_lines };
}

function mapPermission(permission: NativePendingPermission): PendingPermission {
  return {
    permissionId: permission.permission_id,
    sessionId: permission.session_id,
    toolCall: permission.tool_call,
    options: permission.options,
    ...(permission.restriction_rule ? { restrictionRule: permission.restriction_rule } : {}),
  };
}

export function snapshot(id: string): ChatSnapshot {
  const raw = decode<{
    session: AgentSession;
    commands: { name: string; description: string; source: string }[];
    queue: { id: string; session_id: string; content: string }[];
    streaming: { text: string; type: string } | null;
    permissions: NativePendingPermission[];
  }>(chatRuntime().snapshot(id));
  return {
    session: raw.session,
    commands: raw.commands,
    queue: raw.queue,
    streaming: raw.streaming,
    permissions: raw.permissions.map(mapPermission),
  };
}

export function availability(id: string): SessionAvailability {
  return decode<SessionAvailability>(chatRuntime().availability(id));
}

export function turnActive(id: string): boolean {
  return native().turnActive(id);
}

export function isLive(id: string): boolean {
  return native().isLive(id);
}

export async function waitForTurnEnd(id: string): Promise<void> {
  decode<null>(await chatRuntime().waitForTurnEnd(id));
}

export async function stopIdleSessions(nowMs?: number): Promise<void> {
  decode<null>(await chatRuntime().stopIdleSessions(nowMs ?? null));
}

export async function shutdown(): Promise<void> {
  decode<null>(await native().shutdown());
}
