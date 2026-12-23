import { moduleDependencies } from '../dependencies';
import { commandPrompt, sessionCommands } from './commands';
import { idleDeadline } from './idle-policy';
import { isTerminalOutputDelta } from './tool-call-updates';
import { buildCodeFixerBriefing, librarianSectionBriefing } from '../../library';
import type { buildLibrarianPrompt } from '../../preparation';
import type * as ACP from '../../../infrastructure/acp/types';
import { startAdapter, stopAdapter, configureAdapterTermination } from '../../../infrastructure/acp/process';
import { connectAdapter, type AdapterConnection } from '../../../infrastructure/acp/client';
import { adapterPool, supportsSharedProcess, type AdapterLease } from '../../../infrastructure/acp/pool';
import { randomUUID } from 'crypto';
import fs from 'node:fs';
import os from 'os';
import path from 'path';
import { EventEmitter } from 'events';
import { DomainError } from '../../../models/domain-error';
import { getAgent, launchCommandFor, isCommandAvailable, agentInstallPlan, AgentCliMissingError, forgetAgentCliState } from '../catalog';
import { deleteAgent as persistAgentDeletion } from '../../../infrastructure/db/repositories/agents/catalog';
import { getProject } from '../../projects';
import type { getTask } from '../../tasks';
import type { listAnalysisSections } from '../../preparation';
import { mentionedReferences } from '../../projects';
import type { rootForSession, writableRootsForSession, assertTaskWorkspaceReady } from '../../workspaces';
import { broadcast } from '../../shared';
import { addEvent, getSession, listSessions, history, toolCallPayload, updateSession, updateAgentTitle } from './sessions';
import { isGlobalRestrictionChat, isRestrictionChat } from './restriction-proposals';
import { getAcpOptions, saveAcpOptions, type AcpOptions } from '../catalog/acp-options';
import { enqueue, queuedPrompts, editQueued } from './prompt-queue';
import { evaluateSessionPermission, evaluateSessionFsOperation, restrictionRulesForSession, restrictionRulesForToolCall, readOnlyRootsForSession, commandToolAvailable, commandBriefing, gitToolGuidance, isKnownApplicationToolName, isPlangentApplicationCall, COMMAND_REDIRECT_REASON, restrictionRejectedReason, type FolderScope } from './permissions';
import { resolvedAgentEnv } from './env';
import { agentSessionSettings } from './session-settings';
import {
  configureCodexHook, configureClaudeHook, configureQwenHook, configureOpenCodePermissions, configureAntigravityHook, ensureCodexHook,
  usesCodexAdapter, usesClaudeAdapter, usesQwenAdapter, usesOpenCodeAdapter, usesAntigravityAdapter, type NativeToolHook,
} from './native-tool-hook';
import { describeNativeTool } from './native-tool-policy';
import { isBypassMode, selectSessionMode } from './session-modes';
import { APP_VERSION } from '../../shared';
import { resolveAdapter } from '../catalog/adapter-install';
import type { AgentSession, PermissionPolicy } from './types';
import type { Agent } from '../../../models';

export interface RestrictionRuleSummary {
  id: string;
  title: string;
  kind: 'command' | 'read_file' | 'write_file';
  action: 'ask' | 'deny';
}

function ruleSummary(rule: { id: string; title: string; kind: RestrictionRuleSummary['kind']; action: RestrictionRuleSummary['action'] } | null | undefined): RestrictionRuleSummary | undefined {
  // Pick only the public rule fields: the internal pattern must never reach chat cards or the agent.
  return rule ? { id: rule.id, title: rule.title, kind: rule.kind, action: rule.action } : undefined;
}

interface LiveSession {
  lease: AdapterLease;
  connection: AdapterConnection;
  /** The adapter's latest stderr: a failed turn's real cause is often only there. */
  stderr: string;
  process: ReturnType<typeof startAdapter>;
  busy: boolean;
  nativeToolToken?: string;
  /** Native hook calls already approved in the current turn, keyed by harness tool-use id. */
  nativeApproved: Map<string, { turnId: string; at: number }>;
  /** Ask restrictions the developer rejected in the current turn. */
  rejectedRules: Map<string, { turnId: string; title: string }>;
  nativeHookCleanup?: () => void;
  /** ACP session id reported by the adapter (the id native hooks send as session_id). */
  acpSessionId?: string;
  stopping: boolean;
  loading: boolean;
  cancelled: boolean;
  gitForTurn: boolean;
  turnId: string;
  turnAbort: AbortController | null;
  idleSince: number;
  text: string;
  textType: string;
  toolFailure: ToolFailureState | null;
  /** Routing refusal sent via ACP reject_once (adapters like OpenCode hide _meta.reason from the model). */
  unexplainedRoutingRefusal: ToolFailureState | null;
  /** Monotonic counter of completed tool calls and non-empty assistant chunks in the active turn. */
  turnProgress: number;
  permissions: Map<string, {
    request: ACP.RequestPermissionRequest & { restrictionRule?: RestrictionRuleSummary };
    resolve: (response: ACP.RequestPermissionResponse) => void;
  }>;
}
const live = new Map<string, LiveSession>();
const acpSessionIds = new Map<string, string>();
const starting = new Map<string, Promise<LiveSession>>();
const stoppingProcesses = new Map<string, Promise<void>>();
const changingProxy = new Set<string>();
let globalRestrictionRoot: Promise<string> | undefined;
export const sessionSignals = new EventEmitter();
let mcpConfig: (session: AgentSession, http: boolean) => ACP.McpServer[] = () => [];
const terminate = stopAdapter;
export function configureSessionHost(config: { mcp: typeof mcpConfig; terminate: typeof terminate }): void {
  mcpConfig = config.mcp;
  configureAdapterTermination(config.terminate);
}
const launchCommand = (agent: Agent) => {
  const launch = launchCommandFor(agent);
  if (!launch.command) throw new Error(`У агента «${agent.name}» не задана ACP-команда. Укажите её в настройках агента.`);
  return launch;
};
const launchKey = (agent: Agent) => { try { return JSON.stringify(launchCommand(agent)); } catch { return ''; } };
async function adapterCommand(agent: Agent, env: Record<string, string | undefined>, extraArgs: string[] = []): Promise<{ command: string; args: string[] }> {
  const { command, args } = launchCommand(agent);
  const resolved = await resolveAdapter(command, [...args, ...extraArgs], env);
  // npx fallbacks and native CLIs both fail late with ENOENT; report the installable reason before spawning.
  if (!isCommandAvailable(resolved.command, env)) throw new AgentCliMissingError(resolved.command, agentInstallPlan(agent));
  return resolved;
}
/** Cached options, unless they were reported by another adapter (e.g. a preset moved to a new version). */
export function cachedAgentOptions(agentId: string): AcpOptions | null {
  const cached = getAcpOptions(agentId), agent = getAgent(agentId);
  return cached && agent && cached.launch === launchKey(agent) ? cached : null;
}
/** Values the agent reported for a config option; empty when it reported none (then anything is tried). */
function offered(options: ACP.SessionConfigOption[] | null | undefined, match: (o: ACP.SessionConfigOption) => boolean): string[] {
  const option = options?.find(match) as { options?: { value: string; options?: { value: string }[] }[] } | undefined;
  return (option?.options ?? []).flatMap(c => c.options ?? [c]).map(c => c.value);
}
const probes = new Map<string, Promise<AcpOptions>>();
/**
 * Models, modes and reasoning levels the agent offers. Cached from real sessions; when nothing is cached
 * yet, a throwaway session is opened just to read them (no prompt is sent, so nothing is spent).
 */
export function agentOptions(agentId: string, refresh = false): Promise<AcpOptions> {
  const cached = cachedAgentOptions(agentId);
  const stale = !cached || Date.now() - cached.at > 24 * 60 * 60_000;
  if (cached && !cached.commands) return probeAgent(agentId);
  if (cached && !refresh) { if (stale && !probes.has(agentId)) void probeAgent(agentId).catch(() => {}); return Promise.resolve(cached); }
  return probeAgent(agentId);
}
function probeAgent(agentId: string): Promise<AcpOptions> {
  if (changingProxy.has(agentId)) return Promise.reject(new Error('Настройки прокси агента изменяются. Повторите запрос.'));
  if (probes.has(agentId)) return probes.get(agentId)!;
  const job = (async () => {
    const agent = getAgent(agentId);
    if (!agent) throw new Error('Агент не найден');
    const env = await resolvedAgentEnv(agent);
    const { command, args } = await adapterCommand(agent, env);
    const child = startAdapter(command, args, env);
    let commands: { name: string; description: string }[] = [];
    let commandsReady: (() => void) | undefined;
    const receivedCommands = new Promise<void>(resolve => { commandsReady = resolve; });
    const connection = await connectAdapter(child, { update: event => {
      if (event.update.sessionUpdate === 'available_commands_update') {
        commands = event.update.availableCommands;
        commandsReady?.();
      }
    }, permission: async () => ({ outcome: { outcome: 'cancelled' } }) });
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      return await Promise.race([
        (async () => {
          const init = await connection.initialize(APP_VERSION);
          const response = await connection.newSession({ cwd: os.tmpdir(), mcpServers: [], ...agentSessionSettings(agent, env) });
          let commandsTimer: ReturnType<typeof setTimeout> | undefined;
          await Promise.race([receivedCommands, new Promise<void>(resolve => { commandsTimer = setTimeout(resolve, 1500); })]);
          clearTimeout(commandsTimer);
          return saveAcpOptions(agentId, { ...response, commands }, launchKey(agent), init);
        })(),
        new Promise<never>((_, reject) => { child.on('error', reject); timer = setTimeout(() => reject(new Error('Агент не ответил за 90 секунд')), 90_000); }),
      ]);
    } finally {
      clearTimeout(timer);
      connection.close();
      await terminate(child.pid);
    }
  })().finally(() => probes.delete(agentId));
  probes.set(agentId, job);
  return job;
}
/** Chat transcript for an agent that lost its own memory of the conversation. */
function transcript(id: string): string {
  return history(id).filter(e => e.type === 'user' || e.type === 'assistant').map(e => `${e.type}: ${e.payload.text ?? ''}`).join('\n').slice(-60_000);
}
function flush(id: string, state: LiveSession): void {
  if (state.text) addEvent(id, state.textType, { text: state.text });
  state.text = '';
}
type ToolFailureKind =
  | 'shell-routing'
  | 'git-routing'
  | 'read-only-shell'
  | 'shell-file-write'
  | 'outside-scope'
  | 'restriction-deny'
  | 'tool-interrupted'
  | 'shell-permission'
  | 'mcp-permission'
  | 'mcp-unknown';

interface ToolFailureState {
  kind: ToolFailureKind;
  command?: string;
  reason?: string;
}

const MAX_TOOL_RECOVERIES = 4;

const SPECIFIC_TOOL_FAILURES = new Set<ToolFailureKind>([
  'shell-routing',
  'git-routing',
  'read-only-shell',
  'shell-file-write',
  'outside-scope',
  'restriction-deny',
]);

function commandPreview(toolCall: Pick<ACP.ToolCallUpdate, 'title' | 'rawInput'>): string | undefined {
  const input = toolCall.rawInput;
  if (input && typeof input === 'object' && !Array.isArray(input)) {
    const record = input as Record<string, unknown>;
    for (const key of ['command', 'CommandLine', 'commandLine', 'cmd']) {
      const value = record[key];
      if (typeof value === 'string' && value.trim()) return value.trim().slice(0, 200);
      if (Array.isArray(value) && value.length && value.every(part => typeof part === 'string')) {
        return value.join(' ').trim().slice(0, 200);
      }
    }
  }
  return typeof toolCall.title === 'string' && toolCall.title.trim() ? toolCall.title.trim().slice(0, 200) : undefined;
}

function toolFailureFrom(details: string, previous: ToolFailureState | null): ToolFailureState | null {
  if (/Native shell command refused by Plangent routing/i.test(details)) {
    return previous?.kind === 'shell-routing' ? previous : { kind: 'shell-routing' };
  }
  if (/Shell Git command refused/i.test(details)) {
    return previous?.kind === 'git-routing' ? previous : { kind: 'git-routing' };
  }
  if (/Shell command refused by read-only session policy/i.test(details)) {
    return previous?.kind === 'read-only-shell' ? previous : { kind: 'read-only-shell' };
  }
  if (details.includes('permission check failed for unsandboxed')
    && details.includes('user denied permission to run command')) {
    return previous && SPECIFIC_TOOL_FAILURES.has(previous.kind) ? previous : { kind: 'shell-permission' };
  }
  if (/permission check failed for mcp/i.test(details)
    && /user denied permission/i.test(details)) return { kind: 'mcp-permission' };
  const unknown = /unknown tool:\s*(?:\\?["'])?([a-z0-9_.-]+)/i.exec(details);
  if (unknown && (/^mcp_+plangent_+\w+$/i.test(unknown[1]) || isKnownApplicationToolName(unknown[1]))) {
    return previous?.kind === 'mcp-permission' ? previous : { kind: 'mcp-unknown' };
  }
  if (/(?:the user declined this tool call|user refused permission to run tool|tool call denied by pre-tool hook|pretooluse hook.*(?:blocked|denied))/i.test(details)) {
    return previous ?? { kind: 'shell-permission' };
  }
  if (/(?:tool execution interrupted|tool use aborted)/i.test(details)) {
    return previous ?? { kind: 'tool-interrupted' };
  }
  return null;
}

function toolFailureForDecision(
  decision: ReturnType<typeof evaluateSessionPermission>,
  session: AgentSession,
  toolCall: Pick<ACP.ToolCallUpdate, 'kind' | 'title' | 'rawInput'>,
  reason: string | undefined,
  rejectedTitle: string | undefined,
  operationLabel?: 'shell' | 'read' | 'write' | 'search' | 'stdin',
): ToolFailureState | null {
  if (decision.outcome !== 'deny') return null;
  if (rejectedTitle || decision.reasonKind === 'restriction_rule') {
    return { kind: 'restriction-deny', reason };
  }
  const command = commandPreview(toolCall);
  if (decision.reasonKind === 'shell_routing_redirect') return { kind: 'shell-routing', command, reason };
  if (decision.reasonKind === 'git_write_refused') return { kind: 'git-routing', command, reason };
  if (decision.reasonKind === 'shell_file_write_refused') return { kind: 'shell-file-write', command, reason };
  if (decision.reasonKind === 'outside_scope') return { kind: 'outside-scope', command, reason };
  const isShell = operationLabel === 'shell' || operationLabel === 'stdin'
    || toolCall.kind === 'execute' || toolCall.kind === 'other';
  if (decision.reasonKind === 'policy' && session.policy === 'read-only' && isShell) {
    return { kind: 'read-only-shell', command, reason };
  }
  return { kind: 'shell-permission', command, reason };
}

function recoveryInstruction(failure: ToolFailureState, session: AgentSession): string {
  const quoted = failure.command ? ` (${JSON.stringify(failure.command)})` : '';
  switch (failure.kind) {
    case 'shell-routing':
      return `Plangent's automatic tool routing refused your native shell command${quoted}. Use the permitted tool. ${COMMAND_REDIRECT_REASON} Retry any interrupted parallel read, glob or search calls.`;
    case 'git-routing':
      return `Plangent's automatic tool routing refused the shell Git command${quoted}. ${gitToolGuidance(session)}`;
    case 'read-only-shell':
      return `Plangent refused the shell command${quoted} because this session is read-only. Use native file tools (read/glob/grep), a single plain file read/listing/search command, or a single read-only Git command instead, and retry any parallel read/search calls that were interrupted.`;
    case 'shell-file-write':
      return `Plangent refused the shell file write${quoted}. Use your native file edit/write tool (or a single literal PowerShell Set-Content/Add-Content/New-Item with an absolute path inside a writable folder) instead.`;
    case 'outside-scope':
      return `Plangent refused the operation${quoted} because its target path is protected or outside the writable session folders. Skip accessing that protected/external path and continue within the project workspace.`;
    case 'restriction-deny':
      return `${failure.reason ?? 'The operation was denied by a Plangent restriction rule.'} Skip that operation. Do not retry it or access the refused resource through another tool.`;
    case 'tool-interrupted':
      return 'One or more tool calls were interrupted before completing. Retry the needed read and search operations using native file tools or a single plain read command.';
    case 'shell-permission':
      return 'Permission to run a shell command was denied. Skip that operation. Do not retry it or access the refused resource through another tool.';
    case 'mcp-permission':
      return 'Permission to call an MCP tool was denied. Skip that operation. Do not retry it or access the refused resource through another tool.';
    case 'mcp-unknown':
      return 'The Plangent tool name was not recognized. Use only the exact name from your available tools, checking both direct tools and lazy MCP tools under server "plangent" (for example via call_mcp_tool with ServerName "plangent"). If the required tool is truly absent, report it as unavailable.';
  }
}

function update(id: string, notification: ACP.SessionNotification): void {
  const state = live.get(id);
  if (!state) return;
  const event = notification.update;
  // Metadata can change while session/load replays the conversation; it is not a chat event.
  if (event.sessionUpdate === 'session_info_update') {
    updateAgentTitle(id, event.title);
    return;
  }
  if (state.loading) return; // session/load replays history already stored locally
  // Terminal output is streamed as one tool_call_update per chunk. The chat renders a tool call from
  // its tool_call and final status updates and never reads these chunks, while storing and
  // broadcasting each one turns a single command into thousands of session events.
  if (isTerminalOutputDelta(event)) return;
  if (state.busy) {
    if (event.sessionUpdate === 'agent_message_chunk'
      && (event.content.type !== 'text' || event.content.text.trim())) {
      state.toolFailure = null;
      state.turnProgress += 1;
    }
    if ((event.sessionUpdate === 'tool_call' || event.sessionUpdate === 'tool_call_update') && event.status === 'completed') {
      state.turnProgress += 1;
    }
    if ((event.sessionUpdate === 'tool_call' || event.sessionUpdate === 'tool_call_update') && event.status === 'failed') {
      state.toolFailure = toolFailureFrom(JSON.stringify([event.rawOutput, event.content]), state.toolFailure) ?? state.toolFailure;
    }
  }
  if (event.sessionUpdate === 'agent_message_chunk' || event.sessionUpdate === 'agent_thought_chunk') {
    const type = event.sessionUpdate === 'agent_message_chunk' ? 'assistant' : 'thought';
    if (state.textType !== type) flush(id, state);
    state.textType = type;
    if (event.content.type === 'text') {
      state.text += event.content.text;
      broadcast({ type: 'agent_delta', sessionId: id, kind: type, text: event.content.text });
    } else addEvent(id, 'content', { content: event.content });
  } else if (event.sessionUpdate === 'usage_update') {
    // Status-bar data, not conversation: keep it in metadata and don't split the streamed message.
    const session = getSession(id);
    updateSession(id, { metadata: { ...session.metadata, usage: { used: event.used, size: event.size, cost: event.cost ?? (session.metadata.usage as { cost?: unknown } | undefined)?.cost } } });
  } else if (event.sessionUpdate === 'current_mode_update') {
    rememberMode(id, event.currentModeId);
  } else {
    flush(id, state);
    addEvent(id, event.sessionUpdate, event as unknown as Record<string, unknown>);
    if (event.sessionUpdate === 'config_option_update') {
      const session = getSession(id);
      updateSession(id, { metadata: { ...session.metadata, configOptions: event.configOptions } });
    }
  }
}
function rememberMode(id: string, modeId: string): void {
  const session = getSession(id);
  const modes = session.metadata.modes as ACP.SessionModeState | undefined;
  const configOptions = (session.metadata.configOptions as ACP.SessionConfigOption[] | undefined)
    ?.map(o => o.category === 'mode' || o.id === 'mode' ? { ...o, currentValue: modeId } as ACP.SessionConfigOption : o);
  updateSession(id, { metadata: { ...session.metadata, ...(modes ? { modes: { ...modes, currentModeId: modeId } } : {}), ...(configOptions ? { configOptions } : {}) } });
}
export { isBypassMode } from './session-modes';
function availableModeIds(source: { modes?: ACP.SessionModeState | null; configOptions?: ACP.SessionConfigOption[] | null }): string[] {
  const configured = offered(source.configOptions, option => option.category === 'mode' || option.id === 'mode');
  return configured.length ? configured : (source.modes?.availableModes ?? []).map(mode => mode.id);
}
async function applyMode(id: string, state: LiveSession, modeId: string): Promise<void> {
  const session = getSession(id);
  const option = (session.metadata.configOptions as ACP.SessionConfigOption[] | undefined)?.find(o => o.category === 'mode' || o.id === 'mode');
  if (option) {
    const result = await state.connection.setConfig({ sessionId: session.acp_session_id!, configId: option.id, value: modeId });
    if (result?.configOptions) updateSession(id, { metadata: { ...getSession(id).metadata, configOptions: result.configOptions } });
  } else await state.connection.setMode({ sessionId: session.acp_session_id!, modeId });
  rememberMode(id, modeId);
}
async function sessionScope(session: AgentSession): Promise<FolderScope | undefined> {
  const project = getProject(session.project_id);
  if (!project) return undefined;
  const sessionRoot = await moduleDependencies.workspaces.rootForSession(session);
  const conflictFiles = session.role === 'conflict-resolver'
    ? ((session.metadata.conflict_paths as string[] | undefined) ?? []).map(file => path.resolve(sessionRoot, file)) : undefined;
  return {
    root: sessionRoot,
    writable: await moduleDependencies.workspaces.writableRootsForSession(session),
    readOnly: readOnlyRootsForSession(session),
    restrictWrites: sessionRoot !== project.repo_path,
    ...(conflictFiles ? { files: conflictFiles } : {}),
  };
}

/** Resolves existing ancestors through links so evaluation and I/O share one physical target. */
async function resolvePhysicalTarget(target: string): Promise<string> {
  const resolved = path.resolve(target);
  let ancestor = resolved;
  const suffix: string[] = [];
  for (;;) {
    try {
      const real = await fs.promises.realpath(ancestor);
      return suffix.length ? path.join(real, ...suffix.reverse()) : real;
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code !== 'ENOENT' && code !== 'ENOTDIR') throw error;
      const parent = path.dirname(ancestor);
      if (parent === ancestor) return resolved;
      suffix.push(path.basename(ancestor));
      ancestor = parent;
    }
  }
}

async function authorizeFileOperation(
  id: string,
  session: AgentSession,
  operation: 'read' | 'write',
  requestPath: string,
  title: string,
): Promise<string> {
  const state = live.get(id);
  if (!state || state.cancelled || state.stopping || isGlobalRestrictionChat(session)) throw new Error('ACP filesystem access denied');
  const scope = await sessionScope(session);
  const base = scope?.root ?? scope?.writable[0] ?? await moduleDependencies.workspaces.rootForSession(session);
  // Resolve the link chain once, evaluate that physical target and then use the
  // same path for I/O: swapping a symlink while waiting for approval cannot
  // redirect the approved operation to another file.
  const target = await resolvePhysicalTarget(path.resolve(base, requestPath));
  const rules = restrictionRulesForSession(session, target);
  const physicalScope = scope ? {
    ...scope,
    root: await resolvePhysicalTarget(base),
    writable: await Promise.all(scope.writable.map(resolvePhysicalTarget)),
    readOnly: await Promise.all((scope.readOnly ?? []).map(resolvePhysicalTarget)),
  } : scope;
  const decision = evaluateSessionFsOperation(session.policy, operation, target, physicalScope, session.role, rules);
  if (decision.outcome === 'deny') {
    throw new Error(decision.matchedRule ? `ACP filesystem access denied: ${decision.matchedRule.title}` : 'ACP filesystem access denied');
  }
  if (decision.outcome === 'ask') {
    const rejectedBefore = decision.matchedRule ? rejectedRestrictionRule(id, decision.matchedRule.id) : undefined;
    if (rejectedBefore) throw new Error(restrictionRejectedReason(rejectedBefore));
    const allowed = await askAllowReject(id, state, session, title, ruleSummary(decision.matchedRule));
    if (!allowed || state.cancelled || state.stopping) {
      const rejectedTitle = decision.matchedRule ? rejectedRestrictionRule(id, decision.matchedRule.id) : undefined;
      throw new Error(rejectedTitle ? `ACP filesystem access denied: ${restrictionRejectedReason(rejectedTitle)}`
        : decision.matchedRule ? `ACP filesystem access denied: ${decision.matchedRule.title}` : 'ACP filesystem access denied');
    }
  }
  return target;
}

async function readTextFileForSession(id: string, request: ACP.ReadTextFileRequest): Promise<ACP.ReadTextFileResponse> {
  const session = getSession(id);
  const target = await authorizeFileOperation(id, session, 'read', request.path, 'Чтение файла: ' + request.path);
  const content = await fs.promises.readFile(target, 'utf8');
  if (request.line == null && request.limit == null) return { content };
  const lines = content.split('\n');
  const start = Math.max(0, (request.line ?? 1) - 1);
  const end = request.limit == null ? undefined : start + request.limit;
  return { content: lines.slice(start, end).join('\n') };
}

async function writeTextFileForSession(id: string, request: ACP.WriteTextFileRequest): Promise<ACP.WriteTextFileResponse> {
  const session = getSession(id);
  const target = await authorizeFileOperation(id, session, 'write', request.path, 'Запись файла: ' + request.path);
  await fs.promises.mkdir(path.dirname(target), { recursive: true });
  await fs.promises.writeFile(target, request.content, 'utf8');
  return {};
}

function rawInputWorkingDir(rawInput: unknown, root: string | undefined): string | undefined {
  if (!rawInput || typeof rawInput !== 'object' || Array.isArray(rawInput)) return undefined;
  const record = rawInput as Record<string, unknown>;
  for (const key of ['workdir', 'WorkingDir', 'working_directory', 'working_dir', 'workingDirectory', 'WorkingDirectory', 'cwd', 'Cwd', 'directory', 'Directory']) {
    const value = record[key];
    if (typeof value === 'string' && value.trim()) {
      const trimmed = value.trim();
      return path.isAbsolute(trimmed) || !root ? trimmed : path.resolve(root, trimmed);
    }
  }
  return undefined;
}

export async function requestDeveloperPermission(id: string, request: ACP.RequestPermissionRequest): Promise<ACP.RequestPermissionResponse> {
  const session = getSession(id);
  const state = live.get(id)!;
  if (state.cancelled || state.stopping) return { outcome: { outcome: 'cancelled' } };
  // Codex asks with little more than the toolCallId; what the call is was sent in the earlier tool_call update.
  const announced = toolCallPayload(id, request.toolCall.toolCallId);
  const toolCall = { ...(announced as Partial<ACP.ToolCallUpdate> | undefined), ...Object.fromEntries(Object.entries(request.toolCall).filter(([, v]) => v != null)) } as ACP.ToolCallUpdate;
  const redirect = session.policy !== 'read-only' && commandToolAvailable(session);
  const scope = isGlobalRestrictionChat(session) ? undefined : await sessionScope(session);
  const toolCwd = rawInputWorkingDir(toolCall.rawInput, scope?.root ?? undefined);
  const rules = restrictionRulesForToolCall(session, toolCall, toolCwd ?? scope?.root ?? null);
  const evaluated: ReturnType<typeof evaluateSessionPermission> = isGlobalRestrictionChat(session)
    ? { outcome: isPlangentApplicationCall(toolCall) ? 'allow' : 'deny', reasonKind: 'policy', matchedRule: null }
    : evaluateSessionPermission(session.policy, { ...request, toolCall },
      rules, scope, session.role, redirect, toolCwd);
  const approval = toolCall.toolCallId ? state.nativeApproved.get(toolCall.toolCallId) : undefined;
  const hookApproved = approval?.turnId === state.turnId && state.turnId !== '';
  if (hookApproved && toolCall.toolCallId) state.nativeApproved.delete(toolCall.toolCallId);
  // The PreToolUse hook already asked the developer and enforced current rules
  // for this exact tool call; do not show a duplicate approval card.
  const decision: ReturnType<typeof evaluateSessionPermission> = evaluated.outcome === 'ask' && hookApproved
    ? { outcome: 'allow', reasonKind: 'policy', matchedRule: null }
    : evaluated;
  const rejectedTitle = decision.outcome === 'ask' && decision.matchedRule
    ? rejectedRestrictionRule(id, decision.matchedRule.id) : undefined;
  const finalDecision: ReturnType<typeof evaluateSessionPermission> = rejectedTitle
    ? { ...decision, outcome: 'deny' }
    : decision;
  const option = request.options.find(o => o.kind === (finalDecision.outcome === 'allow' ? 'allow_once' : 'reject_once'));
  const denialReason = finalDecision.outcome !== 'deny' ? undefined
    : rejectedTitle ? restrictionRejectedReason(rejectedTitle)
    : isGlobalRestrictionChat(session) ? 'Global restriction chats use conversation context only. Call propose_restriction_rule to draft a rule.'
    : finalDecision.reasonKind === 'git_write_refused' ? 'Shell Git command refused. ' + gitToolGuidance(session)
    : finalDecision.reasonKind === 'shell_file_write_refused' ? 'Shell file write refused by the session file policy. Check the absolute path and writable folders.'
    : finalDecision.reasonKind === 'shell_routing_redirect' ? COMMAND_REDIRECT_REASON
    : finalDecision.reasonKind === 'restriction_rule' && finalDecision.matchedRule ? `Operation denied by restriction rule «${finalDecision.matchedRule.title}»`
    : finalDecision.reasonKind === 'outside_scope' ? 'Operation refused: target path is protected or outside the writable session folders.'
    : finalDecision.reasonKind === 'policy' && session.policy === 'read-only' && (toolCall.kind === 'execute' || toolCall.kind === 'other')
      ? 'Shell command refused by read-only session policy. Use native file tools, a single plain file read/listing/search command, or a single read-only Git command.'
    : finalDecision.reasonKind === 'policy' && session.policy === 'read-only' && ['edit', 'delete', 'move'].includes(toolCall.kind ?? '')
      ? 'File write refused by read-only session policy.'
    : undefined;
  if (finalDecision.outcome === 'deny' && state.busy) {
    const failure = toolFailureForDecision(finalDecision, session, toolCall, denialReason, rejectedTitle);
    if (failure) {
      state.toolFailure = failure;
      if (failure.kind === 'shell-routing' || failure.kind === 'git-routing') {
        state.unexplainedRoutingRefusal = failure;
      }
    }
  }
  if (finalDecision.outcome !== 'ask' && option) {
    addEvent(id, 'permission_result', { title: toolCall.title, toolCallId: toolCall.toolCallId, decision: finalDecision.outcome, ...(denialReason ? { gitReason: denialReason } : {}) });
    return { outcome: { outcome: 'selected', optionId: option.optionId }, ...(denialReason ? { _meta: { reason: denialReason } } : {}) };
  }
  if (finalDecision.outcome === 'deny') {
    if (denialReason) addEvent(id, 'permission_result', { title: toolCall.title, toolCallId: toolCall.toolCallId, decision: 'deny', gitReason: denialReason });
    return { outcome: { outcome: 'cancelled' }, ...(denialReason ? { _meta: { reason: denialReason } } : {}) };
  }
  const permissionId = randomUUID();
  const restrictionRule = ruleSummary(finalDecision.matchedRule);
  const pendingRequest = { ...request, toolCall, ...(restrictionRule ? { restrictionRule } : {}) };
  addEvent(id, 'permission', { permissionId, ...pendingRequest });
  updateSession(id, { status: 'waiting', reason: toolCall.title ?? 'Запрос разрешения' });
  return new Promise(resolve => state.permissions.set(permissionId, { request: pendingRequest, resolve }));
}
export function answerPermission(id: string, permissionId: string, optionId: string): void {
  const state = live.get(id);
  const pending = state?.permissions.get(permissionId);
  const selected = pending?.request.options.find(o => o.optionId === optionId);
  if (!pending || !selected) throw new Error('Запрос разрешения устарел');
  const rule = pending.request.restrictionRule;
  if (state?.turnId && rule?.action === 'ask' && selected.kind.startsWith('reject')) {
    if (state.rejectedRules.size > 100) state.rejectedRules.clear();
    state.rejectedRules.set(rule.id, { turnId: state.turnId, title: rule.title });
  }
  if (state?.busy && selected.kind.startsWith('reject')) {
    state.toolFailure = rule
      ? { kind: 'restriction-deny', reason: restrictionRejectedReason(rule.title) }
      : { kind: 'shell-permission' };
  }
  state!.permissions.delete(permissionId);
  pending.resolve({ outcome: { outcome: 'selected', optionId } });
  addEvent(id, 'permission_result', { permissionId, optionId });
  resumeAfterPermission(id, state!);
}

/** The title of an ask restriction the developer rejected in the running turn, if any. */
export function rejectedRestrictionRule(id: string, ruleId: string | undefined): string | undefined {
  const state = live.get(id);
  if (!state || !ruleId || !state.turnId) return undefined;
  const rejected = state.rejectedRules.get(ruleId);
  return rejected?.turnId === state.turnId ? rejected.title : undefined;
}
function resumeAfterPermission(id: string, state: LiveSession): void {
  if (state.permissions.size) return;
  updateSession(id, { status: state.busy ? 'thinking' : 'ready', reason: '' });
  if (state.busy) sessionSignals.emit('thinking', id);
}
/** Capture the current turn before preparing a Git action. */
export function captureGitTurn(id: string): AbortSignal {
  const state = live.get(id);
  if (!state?.busy || !state.turnId || !state.turnAbort || state.cancelled || state.stopping) throw new Error('Git turn ended');
  markRoutingToolUse(state, 'git-routing');
  return state.turnAbort.signal;
}
export async function authorizeGitAction(id: string, title: string, expectedSignal: AbortSignal): Promise<AbortSignal | null> {
  const state = live.get(id);
  const session = getSession(id);
  if (!state || !state.busy || state.cancelled || state.stopping ||
      !['chat', 'task-chat', 'errand'].includes(session.role) || session.metadata.branch_review || session.metadata.mr_private || getProject(session.project_id)?.kind !== 'project') return null;
  const turnId = state.turnId;
  const signal = state.turnAbort?.signal;
  if (!turnId || signal !== expectedSignal) return null;
  if (state.gitForTurn) {
    addEvent(id, 'notice', { text: title });
    return signal;
  }
  const allowed = await askAllowReject(id, state, session, title);
  return allowed && !state.cancelled && !state.stopping && state.busy && state.turnId === turnId ? signal : null;
}
async function askAllowReject(id: string, state: LiveSession, session: AgentSession, title: string, restrictionRule?: RestrictionRuleSummary, signal?: AbortSignal): Promise<boolean> {
  if (signal?.aborted) return false;
  const permissionId = randomUUID();
  const request = {
    sessionId: session.acp_session_id ?? id,
    toolCall: { toolCallId: permissionId, title, kind: 'other' },
    options: [
      { optionId: 'allow', kind: 'allow_once', name: 'Разрешить' },
      { optionId: 'reject', kind: 'reject_once', name: 'Отклонить' },
    ],
    ...(restrictionRule ? { restrictionRule } : {}),
  } satisfies ACP.RequestPermissionRequest & { restrictionRule?: RestrictionRuleSummary };
  const cancel = () => {
    const pending = state.permissions.get(permissionId);
    if (!pending) return;
    state.permissions.delete(permissionId);
    pending.resolve({ outcome: { outcome: 'cancelled' } });
    addEvent(id, 'permission_result', { permissionId, cancelled: true });
    if (state.busy && !state.cancelled && !state.stopping) resumeAfterPermission(id, state);
  };
  try {
    const response = await new Promise<ACP.RequestPermissionResponse>(resolve => {
      state.permissions.set(permissionId, { request, resolve });
      signal?.addEventListener('abort', cancel, { once: true });
      addEvent(id, 'permission', { permissionId, ...request });
      updateSession(id, { status: 'waiting', reason: title });
    });
    return response.outcome.outcome === 'selected' && response.outcome.optionId === 'allow';
  } finally {
    signal?.removeEventListener('abort', cancel);
    state.permissions.delete(permissionId);
  }
}
/** The abort signal of the running turn: it fires when the developer cancels or the session stops. */
export function captureTurn(id: string): AbortSignal {
  const state = live.get(id);
  if (!state?.busy || !state.turnAbort || state.cancelled || state.stopping) throw new Error('The turn has ended');
  return state.turnAbort.signal;
}
/** Marks that the agent called a Plangent command tool in the active turn. */
export function noteCommandToolUse(id: string): void {
  const state = live.get(id);
  if (state?.busy) markRoutingToolUse(state, 'shell-routing');
}

function markRoutingToolUse(state: LiveSession, kind: 'shell-routing' | 'git-routing'): void {
  if (state.toolFailure?.kind === kind) state.toolFailure = null;
  if (state.unexplainedRoutingRefusal?.kind === kind) state.unexplainedRoutingRefusal = null;
  state.turnProgress += 1;
}
/** Ask the developer about a shell command, through the same pending-permission channel as ACP. */
export async function authorizeCommand(
  id: string, title: string, lifetime: { turnSignal: AbortSignal; signal: AbortSignal }, restrictionRule?: RestrictionRuleSummary,
): Promise<boolean> {
  const state = live.get(id);
  const { turnSignal, signal } = lifetime;
  if (!state || state.cancelled || state.stopping || state.turnAbort?.signal !== turnSignal || signal.aborted) return false;
  const allowed = await askAllowReject(id, state, getSession(id), title, restrictionRule, signal);
  return allowed && !state.cancelled && !state.stopping && state.turnAbort?.signal === turnSignal && !signal.aborted;
}

/** Native harnesses call this before a shell command, file operation or patch, including auto-approved ones. */
export async function checkNativeTool(id: string, token: string | undefined, input: unknown, requestSignal: AbortSignal) {
  const state = live.get(id);
  if (!token || !state?.nativeToolToken || token !== state.nativeToolToken) return null;
  const turnSignal = captureTurn(id);
  const signal = AbortSignal.any([turnSignal, requestSignal]);
  const session = getSession(id);
  const descriptor = describeNativeTool(input);
  const isApplicationTool = /^mcp[_.]+plangent[_.]/i.test(descriptor.toolName)
    || (!!descriptor.toolName && isPlangentApplicationCall({
      toolCallId: descriptor.toolCallId ?? 'native-tool', kind: 'other', title: descriptor.toolName, rawInput: descriptor.rawInput,
    }));
  // Plangent's own MCP tools enforce the session policy in callTool().
  if (isApplicationTool) return { allowed: true };
  if (isGlobalRestrictionChat(session)) return { allowed: false, reason: 'Global restriction chats use conversation context only.' };
  if (descriptor.error) return { allowed: false, reason: descriptor.error };
  if (!descriptor.cwd || !path.isAbsolute(descriptor.cwd)) {
    return { allowed: false, reason: 'Plangent could not identify the native operation or its working folder.' };
  }
  if (!descriptor.operations.length) return { allowed: true };
  const toolCallId = descriptor.toolCallId ?? randomUUID();
  const scope = await sessionScope(session);
  const redirect = session.policy !== 'read-only' && commandToolAvailable(session);
  const decisions = descriptor.operations.map(operation => {
    const toolCall = { ...operation.toolCall, toolCallId };
    const rules = restrictionRulesForToolCall(session, operation.toolCall, descriptor.cwd ?? scope?.root ?? null);
    return {
      operation,
      decision: evaluateSessionPermission(session.policy, { toolCall }, rules, scope, session.role,
        operation.redirectCommands && redirect, descriptor.cwd),
    };
  });
  if (signal.aborted) return { allowed: false, reason: 'The native tool request was cancelled.' };
  const denied = decisions.find(entry => entry.decision.outcome === 'deny');
  if (denied) {
    const { decision, operation } = denied;
    const reason = decision.matchedRule ? `Operation denied by restriction rule «${decision.matchedRule.title}»`
      : decision.reasonKind === 'git_write_refused' ? 'Shell Git command refused. ' + gitToolGuidance(session)
      : decision.reasonKind === 'shell_file_write_refused' ? 'Shell file write refused by the session file policy. Check the absolute path and writable folders.'
      : decision.reasonKind === 'shell_routing_redirect' ? COMMAND_REDIRECT_REASON
      : decision.reasonKind === 'outside_scope' ? 'Operation refused: target path is protected or outside the writable session folders.'
      : decision.reasonKind === 'policy' && session.policy === 'read-only' && (operation.label === 'shell' || operation.label === 'stdin')
        ? 'Shell command refused by read-only session policy. Use native file tools, a single plain file read/listing/search command, or a single read-only Git command.'
      : decision.reasonKind === 'policy' && session.policy === 'read-only' && operation.label === 'write'
        ? 'File write refused by read-only session policy.'
      : 'Operation denied by the Plangent session policy.';
    if (state.busy) {
      const failure = toolFailureForDecision(decision, session, operation.toolCall, reason, undefined, operation.label);
      if (failure) state.toolFailure = failure;
    }
    return { allowed: false, reason };
  }
  const rememberApproval = () => {
    if (!state.turnId || !descriptor.approvalIds.length) return;
    if (state.nativeApproved.size > 400) state.nativeApproved.clear();
    for (const approvalId of descriptor.approvalIds) state.nativeApproved.set(approvalId, { turnId: state.turnId, at: Date.now() });
  };
  const asked = decisions.find(entry => entry.decision.outcome === 'ask');
  if (!asked) {
    rememberApproval();
    return { allowed: true };
  }
  const rejectedBefore = asked.decision.matchedRule
    ? rejectedRestrictionRule(id, asked.decision.matchedRule.id) : undefined;
  if (rejectedBefore) {
    const reason = restrictionRejectedReason(rejectedBefore);
    if (state.busy) state.toolFailure = { kind: 'restriction-deny', reason };
    return { allowed: false, reason };
  }
  const allowed = await authorizeCommand(id, asked.operation.title, { turnSignal, signal }, ruleSummary(asked.decision.matchedRule));
  if (allowed) rememberApproval();
  if (!allowed) {
    const rejectedTitle = asked.decision.matchedRule
      ? rejectedRestrictionRule(id, asked.decision.matchedRule.id) : undefined;
    const reason = signal.aborted ? 'The native tool request was cancelled.'
      : rejectedTitle ? restrictionRejectedReason(rejectedTitle)
      : 'The developer did not allow this operation. Do not retry it or try to access the same resource through another tool.';
    if (!signal.aborted && state.busy) {
      state.toolFailure = rejectedTitle
        ? { kind: 'restriction-deny', reason }
        : { kind: 'shell-permission', reason };
    }
    return { allowed: false, reason };
  }
  return { allowed: true };
}

/** Resolves a shared-process native hook call by the harness session id in its payload. */
export async function checkNativeToolByRequest(token: string | undefined, input: unknown, requestSignal: AbortSignal) {
  const envelope = input && typeof input === 'object' && !Array.isArray(input)
    ? input as Record<string, unknown> : undefined;
  const harnessSessionId = envelope
    ? [envelope.session_id, envelope.sessionId, envelope.conversationId, envelope.conversation_id, envelope.threadId, envelope.thread_id]
      .find((value): value is string => typeof value === 'string' && value.length > 0)
    : undefined;
  const id = harnessSessionId ? acpSessionIds.get(harnessSessionId) : undefined;
  return id ? checkNativeTool(id, token, input, requestSignal) : null;
}

/** Backward-compatible name for the native tool gate used by Codex ACP. */
export const checkCodexNativeTool = checkNativeTool;
export async function startSession(id: string): Promise<LiveSession> {
  if (!getAgent(getSession(id).agent_id)) throw new Error('Агент удалён или не найден. Выберите другого агента.');
  if (changingProxy.has(getSession(id).agent_id)) throw new Error('Настройки прокси агента изменяются. Повторите запрос.');
  await stoppingProcesses.get(id);
  if (changingProxy.has(getSession(id).agent_id)) throw new Error('Настройки прокси агента изменяются. Повторите запрос.');
  if (starting.has(id)) return starting.get(id)!;
  if (live.has(id)) return live.get(id)!;
  const promise = boot(id);
  starting.set(id, promise);
  try { return await promise; } finally { starting.delete(id); }
}
async function boot(id: string): Promise<LiveSession> {
  const session = getSession(id);
  const agent = getAgent(session.agent_id);
  const project = getProject(session.project_id);
  if (!agent || !project) throw new Error('Агент или проект не найден');
  if (session.task_id && !session.metadata.mr_private) moduleDependencies.workspaces.assertTaskWorkspaceReady(session.task_id);
  const globalRestrictions = isGlobalRestrictionChat(session);
  const sessionRoot = globalRestrictions
    ? await (globalRestrictionRoot ??= fs.promises.mkdtemp(path.join(os.tmpdir(), 'plangent-restrictions-')).catch(error => {
      globalRestrictionRoot = undefined;
      throw error;
    }))
    : await moduleDependencies.workspaces.rootForSession(session);
  updateSession(id, { status: 'starting', reason: '' });
  let command: string, args: string[], env: NodeJS.ProcessEnv;
  let codexHook: NativeToolHook | undefined;
  let nativeHook: NativeToolHook | undefined;
  let extraArgs: string[] = [];
  try {
    env = globalRestrictions ? await resolvedAgentEnv(agent)
      : await resolvedAgentEnv(agent, project.config.extra_env, moduleDependencies.workspaces.envForSession(session));
    if (usesCodexAdapter(agent)) codexHook = nativeHook = configureCodexHook(env, id);
    else if (usesClaudeAdapter(agent)) nativeHook = configureClaudeHook(env, id);
    else if (usesQwenAdapter(agent)) nativeHook = configureQwenHook(env, id);
    else if (usesOpenCodeAdapter(agent)) configureOpenCodePermissions(env);
    else if (usesAntigravityAdapter(agent)) nativeHook = configureAntigravityHook(env, id);
    extraArgs = nativeHook?.args ?? [];
    ({ command, args } = await adapterCommand(agent, env, extraArgs));
  }
  catch (error) {
    nativeHook?.cleanup?.();
    updateSession(id, { status: 'error', reason: String(error) });
    throw error;
  }
  // The project folder reaches the agent through session/new. Starting the process there would make npx
  // honor the project's .npmrc (e.g. a corporate registry) when it resolves the adapter itself.
  let state: LiveSession | undefined;
  const failed = (reason: string) => {
    if (!state || state.stopping) return;
    state.stopping = true;
    state.turnAbort?.abort();
    flush(id, state);
    for (const pending of state.permissions.values()) pending.resolve({ outcome: { outcome: 'cancelled' } });
    state.permissions.clear();
    state.nativeApproved.clear();
    state.rejectedRules.clear();
    state.nativeHookCleanup?.();
    state.nativeHookCleanup = undefined;
    if (state.acpSessionId && acpSessionIds.get(state.acpSessionId) === id) acpSessionIds.delete(state.acpSessionId);
    live.delete(id);
    const stopped = state.lease.release().finally(() => {
      if (stoppingProcesses.get(id) === stopped) stoppingProcesses.delete(id);
    });
    stoppingProcesses.set(id, stopped);
    void stopped.catch(error => console.error('[agents] failed process cleanup:', error));
    updateSession(id, { status: 'error', reason });
    sessionSignals.emit('error-state', id, reason);
  };
  const launch = launchCommand(agent);
  let lease: AdapterLease;
  try {
    lease = await adapterPool.acquire({ command, args, env, version: APP_VERSION,
      shared: supportsSharedProcess(launch.command, launch.args) }, {
      update: event => update(id, event), permission: request => requestDeveloperPermission(id, request), failed,
      readTextFile: request => readTextFileForSession(id, request),
      writeTextFile: request => writeTextFileForSession(id, request),
    });
  } catch (error) {
    nativeHook?.cleanup?.();
    throw error;
  }
  const connection = lease.connection;
  state = { lease, connection, get stderr() { return lease.stderr; }, process: lease.process, busy: false, stopping: false, loading: !!session.acp_session_id,
    nativeToolToken: nativeHook?.token, nativeApproved: new Map(), rejectedRules: new Map(), nativeHookCleanup: nativeHook?.cleanup,
    acpSessionId: session.acp_session_id ?? undefined,
    cancelled: false, gitForTurn: false, turnId: '', turnAbort: null, idleSince: Date.now(), text: '', textType: '', toolFailure: null, unexplainedRoutingRefusal: null, turnProgress: 0, permissions: new Map() };
  live.set(id, state);
  try {
    const initialized = await connection.initialize(APP_VERSION);
    if (codexHook) await ensureCodexHook(connection, sessionRoot, codexHook.command);
    updateSession(id, { metadata: { ...session.metadata, ...initialized } });
    const mcpServers = mcpConfig(session, !!initialized.agentCapabilities?.mcpCapabilities?.http);
    let response: ACP.NewSessionResponse | ACP.LoadSessionResponse;
    // A group works in its service folder; its projects live elsewhere and join the session's scope.
    const extra = globalRestrictions ? [] : (await moduleDependencies.workspaces.writableRootsForSession(session)).slice(1);
    const where = { cwd: sessionRoot, mcpServers, ...agentSessionSettings(agent, env, globalRestrictions ? [] : restrictionRulesForSession(session), nativeHook),
      ...(extra.length && initialized.agentCapabilities?.sessionCapabilities?.additionalDirectories ? { additionalDirectories: extra } : {}) };
    if (session.acp_session_id && initialized.agentCapabilities?.loadSession) {
      try {
        response = await connection.loadSession({ sessionId: session.acp_session_id, ...where });
      } catch (error) {
        if (!conversationLost(error)) throw error;
        // The agent never persisted this conversation (no finished turn before a restart). Start fresh
        // and hand it the chat transcript with the next prompt instead of failing forever.
        response = await connection.newSession(where);
        const hasHistory = history(id).some(e => e.type === 'user' || e.type === 'assistant');
        updateSession(id, { metadata: { ...getSession(id).metadata, needsContext: hasHistory } });
        addEvent(id, 'notice', { text: hasHistory
          ? 'Агент не нашёл прежнюю сессию, поэтому начата новая. История чата будет передана ему вместе со следующим сообщением.'
          : 'Агент не нашёл прежнюю сессию, поэтому начата новая.' });
      }
    } else {
      response = await connection.newSession(where);
      if (session.acp_session_id) {
        updateSession(id, { metadata: { ...getSession(id).metadata, needsContext: false, briefed: false } });
        addEvent(id, 'notice', { text: 'Агент перезапущен без прежнего разговора' });
      }
      saveAcpOptions(agent.id, response, launchKey(agent), initialized);
    }
    state.loading = false;
    const acpSessionId = 'sessionId' in response ? String(response.sessionId) : session.acp_session_id ?? undefined;
    state.acpSessionId = acpSessionId;
    if (acpSessionId) acpSessionIds.set(acpSessionId, id);
    updateSession(id, { acp_session_id: acpSessionId ?? null,
      metadata: { ...getSession(id).metadata, ...response }, status: 'ready' });
    const modes = availableModeIds(getSession(id).metadata);
    // 'discuss' is chosen before the agent's own mode list is known; map it onto its plan/read-only mode.
    const preferred = getSession(id).metadata.preferredMode as string | undefined;
    // Planner and librarian write through MCP; the agent's plan mode can interrupt that workflow.
    const discuss = (session.policy === 'read-only' && session.role !== 'planner' && session.role !== 'librarian' && session.role !== 'committer') || preferred === 'discuss';
    const safeMode = selectSessionMode(modes, session.policy, preferred, discuss, session.role);
    if (safeMode) {
      await applyMode(id, state, safeMode);
    }
    else if (modes.some(mode => /bypass|full.access|auto/i.test(mode)) && modes.length) {
      throw new Error('Адаптер не предлагает режим с запросами разрешений');
    }
    // A default saved before the agent changed its lineup must not break the start: skip unknown values.
    const models = offered(response.configOptions, o => o.category === 'model');
    if (session.model && (!models.length || models.includes(session.model))) await setModel(id, session.model);
    else if (session.model) addEvent(id, 'notice', { text: `Агент больше не предлагает модель «${session.model}», используется его модель по умолчанию.` });
    // Re-apply options chosen in the UI (reasoning depth, Codex "plan first", …); the agent's
    // configured reasoning effort is only the fallback default.
    const preferredConfig = { ...(getSession(id).metadata.preferredConfig as Record<string, string> | undefined) };
    const effortOption = response.configOptions?.find(o => o.category === 'thought_level');
    const effort = String(session.metadata.reasoningEffort || agent.reasoning_effort || '');
    const efforts = offered(response.configOptions, o => o.category === 'thought_level');
    if (effortOption && effort && efforts.includes(effort) && !(effortOption.id in preferredConfig)) preferredConfig[effortOption.id] = effort;
    for (const [configId, value] of Object.entries(preferredConfig)) {
      if (response.configOptions?.some(o => o.id === configId && o.category !== 'model' && o.category !== 'mode')) await setConfig(id, configId, value);
    }
    state.idleSince = Date.now();
    return state;
  } catch (error) {
    const reason = agentFailure(error, lease.stderr);
    console.error(`[agent ${id}] start failed:`, reason);
    failed(reason);
    await lease.release();
    // The caller (and the developer's request) sees the cause too, not only «Internal error».
    throw Object.assign(new Error(reason), { code: (error as { code?: unknown })?.code, cause: error });
  }
}
export async function setModel(id: string, model: string): Promise<void> {
  const state = live.get(id);
  if (!state) { updateSession(id, { model }); return; } // applied when the session next starts
  if (state.busy) throw new Error('Дождитесь окончания хода');
  const session = getSession(id);
  const options = session.metadata.configOptions as ACP.SessionConfigOption[] | undefined;
  const option = options?.find(o => o.category === 'model');
  if (option) {
    const result = await state.connection.setConfig({ sessionId: session.acp_session_id!, configId: option.id, value: model });
    if (result?.configOptions) updateSession(id, { metadata: { ...getSession(id).metadata, configOptions: result.configOptions } });
  } else await state.connection.setModel({ sessionId: session.acp_session_id!, modelId: model });
  updateSession(id, { model });
}
// What the previous agent reported about itself; the new one fills these in when it starts.
const AGENT_OWN_METADATA = ['configOptions', 'modes', 'models', 'preferredMode', 'preferredConfig', 'reasoningEffort', 'agentCapabilities', 'authMethods', 'agentInfo', 'protocolVersion', 'deletedAgentName'];
/** Hands the chat to another agent: the old process stops, the new one starts and gets the conversation with the next message. */
export async function switchAgent(id: string, agentId: string): Promise<void> {
  const session = getSession(id);
  if (session.agent_id === agentId) return;
  const agent = getAgent(agentId);
  if (!agent) throw new Error('Агент не найден');
  if (live.get(id)?.busy || starting.has(id) || ['thinking', 'starting', 'waiting'].includes(session.status)) throw new Error('Дождитесь окончания хода');
  await closeSession(id);
  if (!getAgent(agentId) || changingProxy.has(agentId)) throw new DomainError('Агент удалён или его настройки изменяются. Выберите другого агента.', 409);
  const kept = Object.fromEntries(Object.entries(getSession(id).metadata).filter(([key]) => !AGENT_OWN_METADATA.includes(key)));
  const hasHistory = history(id).some(e => e.type === 'user' || e.type === 'assistant');
  updateSession(id, { agent_id: agentId, model: agent.model, acp_session_id: null, status: 'ready', reason: '', metadata: { ...kept, briefed: false, needsContext: hasHistory } });
  // Nothing to say before the first message: the choice is visible in the bar.
  if (hasHistory) addEvent(id, 'notice', { text: `Агент сменён на «${agent.name}». История чата уйдёт ему со следующим сообщением.` });
  // Starting now fills the new agent's models and modes into the settings bar.
  void startSession(id).catch(() => {});
}
/** Any other agent option (reasoning depth, Codex collaboration mode, …); remembered so a restarted session keeps it. */
export async function setConfig(id: string, configId: string, value: string): Promise<void> {
  const session = getSession(id);
  const option = (session.metadata.configOptions as ACP.SessionConfigOption[] | undefined)?.find(o => o.id === configId);
  if (!option) throw new Error('Агент не поддерживает эту настройку');
  if (option.category === 'mode') return setMode(id, value);
  if (option.category === 'model') return setModel(id, value);
  updateSession(id, { metadata: { ...session.metadata, preferredConfig: { ...(session.metadata.preferredConfig as Record<string, string> | undefined), [configId]: value } } });
  const state = live.get(id);
  if (!state || !session.acp_session_id) return; // applied when the session next starts
  const result = await state.connection.setConfig({ sessionId: session.acp_session_id, configId, value });
  if (result?.configOptions) updateSession(id, { metadata: { ...getSession(id).metadata, configOptions: result.configOptions } });
}
export async function setMode(id: string, modeId: string): Promise<void> {
  if (isBypassMode(modeId)) throw new Error('Этот режим недоступен: он отключает запросы разрешений');
  const session = getSession(id);
  updateSession(id, { metadata: { ...session.metadata, preferredMode: modeId } });
  const state = live.get(id);
  if (state && !state.loading && !starting.has(id) && session.acp_session_id) {
    await applyMode(id, state, modeId);
  }
  rememberMode(id, modeId); // otherwise applied when the session next starts
}
export async function enableExecution(id: string, policy: PermissionPolicy = 'allow-all'): Promise<void> {
  const state = await startSession(id);
  if (state.busy) throw new Error('Дождитесь окончания обсуждения');
  const session = getSession(id);
  const modes = availableModeIds(session.metadata);
  const mode = selectSessionMode(modes, policy);
  if (mode) await applyMode(id, state, mode);
  updateSession(id, { policy, status: 'ready', reason: '', metadata: { ...getSession(id).metadata, preferredMode: mode } });
}
export async function sendPrompt(id: string, content: ACP.ContentBlock[], gitForTurn = false): Promise<void> {
  const state = await startSession(id);
  if (state.stopping || changingProxy.has(getSession(id).agent_id)) throw new Error('Настройки агента изменяются. Повторите запрос.');
  if (state.busy) { enqueue(id, JSON.stringify(gitForTurn ? { content, gitForTurn: true } : content)); broadcast({ type: 'agent_queue', sessionId: id }); return; }
  state.busy = true;
  state.cancelled = false;
  state.gitForTurn = gitForTurn;
  state.turnId = randomUUID();
  state.turnAbort = new AbortController();
  state.toolFailure = null;
  state.unexplainedRoutingRefusal = null;
  state.turnProgress = 0;
  state.nativeApproved.clear();
  state.rejectedRules.clear();
  const session = getSession(id);
  const text = content.filter(c => c.type === 'text').map(c => (c as ACP.TextContent).text).join('\n');
  updateSession(id, { status: 'thinking', reason: '', ...(session.title === 'Новый чат' && !['manual', 'custom', 'agent'].includes(String(session.metadata.titleSource)) ? { title: text.slice(0, 60) || 'Вложение' } : {}) });
  sessionSignals.emit('thinking', id);
  // `briefing` is Plangent's instructions for the session: sent with the first message (and again if the
  // agent lost the conversation) but never shown as something the developer wrote.
  // Reference sources enter any session only through an explicit developer @mention.
  const project = getProject(session.project_id);
  const task = session.task_id ? moduleDependencies.tasks.getTask(session.task_id) : null;
  const authoredSections = task ? moduleDependencies.preparation.listAnalysisSections(task.id).filter(section => section.author === 'developer') : [];
  const referenceRequest = [text, task?.title, task?.description,
    ...authoredSections.flatMap(section => [section.title, section.description])].filter(Boolean).join('\n');
  const globalRestrictions = isGlobalRestrictionChat(session);
  const restrictions = isRestrictionChat(session);
  const references = project && !globalRestrictions ? mentionedReferences(project, referenceRequest) : '';
  const roleBriefing = restrictions ? 'Help the developer draft agent restrictions. Call propose_restriction_rule once per distinct rule. Explain what the pattern matches and clarify ambiguous scope. Use substring or regex for command text, glob for file paths, ask for confirmation and deny for a block. Drafts require the developer to apply them in the UI.'
    : session.role === 'code-fixer' ? buildCodeFixerBriefing(session.project_id)
    : session.role === 'librarian' ? moduleDependencies.preparation.buildLibrarianPrompt(project?.name ?? session.project_id) + (session.metadata.library_scope === 'global' ? '\nThis chat was opened from global settings. Read and propose GLOBAL library items only. The project is provided for code context; do not edit project or group instructions.' : '') : '';
  const briefing = roleBriefing || (typeof session.metadata.briefing === 'string' ? session.metadata.briefing : '');
  const withBriefing = briefing && (!session.metadata.briefed || session.metadata.needsContext);
  const sectionBriefing = restrictions
    ? globalRestrictions ? 'Draft global rules using the conversation only. This chat has no project files or shell access.'
      : 'Use read-only project context when it helps identify real paths and commands. Never run the operations the developer wants to restrict.'
    : session.role === 'librarian' ? librarianSectionBriefing(session.metadata) : '';
  const completedWorkBriefing = (session.role === 'errand' && (session.metadata.work_done || session.metadata.auto_review_turn)
    || session.role === 'executor' && session.metadata.step_completed)
    ? 'The assigned work has already been completed. You may read and edit files, answer questions and address follow-up requests or review remarks. Do not call complete_step again; finish with an ordinary reply.' : '';
  const prompt: ACP.ContentBlock[] = [
    ...(globalRestrictions ? [] : [{ type: 'text' as const, text: commandBriefing(session) }]),
    ...(withBriefing ? [{ type: 'text' as const, text: briefing }] : []),
    ...(completedWorkBriefing ? [{ type: 'text' as const, text: completedWorkBriefing }] : []),
    ...(sectionBriefing ? [{ type: 'text' as const, text: sectionBriefing }] : []),
    ...(references ? [{ type: 'text' as const, text: references }] : []),
    ...(session.metadata.needsContext ? [{ type: 'text' as const, text: `Previous conversation context (may be truncated):\n${transcript(id)}\n\nNew message:` }] : []),
    ...commandPrompt(session, content),
  ];
  if (session.metadata.needsContext || withBriefing) updateSession(id, { metadata: { ...getSession(id).metadata, needsContext: false,
    ...(briefing ? { briefed: true } : {}) } });
  addEvent(id, 'user', { content, text, ...(withBriefing ? { briefing: true } : {}) });
  sessionSignals.emit('turn_start', id, text);
  const promptAgent = async () => {
    const sessionId = session.acp_session_id!;
    const handleToolFailure = (error: unknown) => {
      const detail = agentFailure(error, '');
      const parsed = toolFailureFrom(detail, state.toolFailure);
      const failure = parsed ?? (!state.cancelled && !state.stopping && state.toolFailure
        && /(?:declined|refused|denied|interrupted|aborted|cancelled|canceled|hook)/i.test(detail)
        ? state.toolFailure
        : null);
      if (!failure) throw error;
      state.toolFailure = failure;
      return { stopReason: 'end_turn' as const };
    };
    const emitSilentFailureNotice = (kind: ToolFailureKind) => {
      const text = kind.startsWith('mcp-')
        ? 'Не удалось вызвать инструмент MCP. Агент завершил ход без ответа после ошибки.'
        : kind === 'tool-interrupted' ? 'Вызов инструмента прервался. Агент завершил ход без ответа после попытки продолжить.'
        : 'Запуск команды был отклонён. Агент завершил ход без ответа после отказа.';
      addEvent(id, 'notice', { text });
    };
    const currentToolFailure = (): ToolFailureState | null => state.toolFailure ?? (
      ['executor', 'errand', 'code-fixer'].includes(session.role) ? state.unexplainedRoutingRefusal : null
    );
    const canRecover = (stopReason: string) => (
      (stopReason === 'end_turn' || stopReason === 'cancelled' || stopReason === 'refusal')
      && !state.cancelled && !state.stopping && !state.permissions.size && getSession(id).status !== 'complete'
    );
    let result = await state.connection.prompt({ sessionId, prompt }).catch(handleToolFailure);
    for (let attempt = 0; attempt < MAX_TOOL_RECOVERIES; attempt++) {
      if (!canRecover(result.stopReason)) return result;
      const failure = currentToolFailure();
      if (!failure) return result;

      // Keep the same Plangent turn open while the adapter processes an internal follow-up.
      const prevProgress = state.turnProgress;
      state.toolFailure = null;
      if (state.unexplainedRoutingRefusal?.kind === failure.kind) state.unexplainedRoutingRefusal = null;
      const instruction = recoveryInstruction(failure, session);
      result = await state.connection.prompt({ sessionId, prompt: [{ type: 'text', text:
        `Continue the last developer request. ${instruction} Complete independent work and reply. If you cannot proceed, explain the specific blocker in your reply.`,
      }] }).catch(handleToolFailure);
      if (!canRecover(result.stopReason)) return result;
      if (state.turnProgress === prevProgress) {
        emitSilentFailureNotice(currentToolFailure()?.kind ?? failure.kind);
        return result;
      }
    }
    const remainingFailure = currentToolFailure();
    if (remainingFailure && canRecover(result.stopReason)) {
      emitSilentFailureNotice(remainingFailure.kind);
    }
    return result;
  };
  void promptAgent().then(result => {
    if (state.stopping) return;
    flush(id, state);
    addEvent(id, 'turn_end', { stopReason: result.stopReason });
    const latest = getSession(id);
    // A session being shut down is not "waiting": whoever closes it sets the final status.
    if (latest.status === 'thinking' && !state.stopping) updateSession(id, { status: latest.role === 'executor' ? 'waiting' : 'ready',
      reason: latest.role === 'executor' ? (latest.policy === 'read-only' ? 'Обсуждение завершено' : 'Агент остановился без отчёта') : '' });
    sessionSignals.emit('turn_end', id);
  }).catch(error => {
    if (state.stopping) return;
    const reason = agentFailure(error, state.stderr);
    console.error(`[agent ${id}] turn failed:`, reason);
    flush(id, state); updateSession(id, { status: 'error', reason }); sessionSignals.emit('error-state', id, reason);
  }).finally(() => {
    state.busy = false;
    state.gitForTurn = false;
    state.turnId = '';
    state.turnAbort?.abort();
    state.turnAbort = null;
    state.nativeApproved.clear();
    state.rejectedRules.clear();
    for (const [permissionId, pending] of state.permissions) {
      pending.resolve({ outcome: { outcome: 'cancelled' } });
      addEvent(id, 'permission_result', { permissionId, cancelled: true });
    }
    state.permissions.clear();
    state.idleSince = Date.now();
    const next = queuedPrompts(id)[0];
    if (next && !state.cancelled && !state.stopping && getSession(id).status === 'ready') {
      editQueued(id, next.id);
      broadcast({ type: 'agent_queue', sessionId: id });
      const queued = JSON.parse(next.content) as ACP.ContentBlock[] | { content: ACP.ContentBlock[]; gitForTurn: boolean };
      void sendPrompt(id, Array.isArray(queued) ? queued : queued.content, !Array.isArray(queued) && queued.gitForTurn === true)
        .catch(error => { updateSession(id, { status: 'error', reason: String(error) }); sessionSignals.emit('turn_idle', id); });
    } else sessionSignals.emit('turn_idle', id);
  });
}
/**
 * The agent cannot load a conversation it never saved: ACP's «resource not found», or Codex's «no rollout found» (a thread is
 * written only after its first turn, so a server restart before it leaves an id with nothing behind) inside an «Internal error».
 */
export function conversationLost(error: unknown): boolean {
  if ((error as { code?: number })?.code === -32002) return true;
  const data = error && typeof error === 'object' ? (error as { data?: unknown }).data : undefined;
  return /resource not found|no rollout found/i.test(String(error) + ' ' + (typeof data === 'string' ? data : JSON.stringify(data ?? '')));
}
/** A failed start or turn the developer can act on: a JSON-RPC «Internal error» carries its cause in `data`, the adapter may say more on stderr. */
function agentFailure(error: unknown, stderr: string): string {
  const data = error && typeof error === 'object' ? (error as { data?: unknown }).data : undefined;
  const detail = data === undefined || data === null ? '' : typeof data === 'string' ? data : JSON.stringify(data);
  const tail = stderr.trim().split('\n').slice(-20).join('\n');
  return [String(error), detail, tail].filter(Boolean).join('\n');
}
export async function cancelSession(id: string): Promise<void> {
  const state = live.get(id);
  if (!state) {
    // Nothing runs behind a "busy" status (the process died or the app restarted): stopping just clears it.
    const session = getSession(id);
    const stale = ['starting', 'thinking', ...(session.role === 'code-fixer' ? ['waiting'] : [])];
    if (!starting.has(id) && stale.includes(session.status)) updateSession(id, { status: 'ready', reason: '' });
    return;
  }
  state.cancelled = true;
  state.nativeApproved.clear();
  state.rejectedRules.clear();
  state.turnAbort?.abort();
  for (const [permissionId, pending] of state.permissions) {
    pending.resolve({ outcome: { outcome: 'cancelled' } });
    addEvent(id, 'permission_result', { permissionId, cancelled: true });
  }
  state.permissions.clear();
  await state.connection.cancel({ sessionId: getSession(id).acp_session_id! });
}
export async function closeSession(id: string): Promise<void> {
  await starting.get(id)?.catch(() => {});
  const state = live.get(id);
  if (!state) { await stoppingProcesses.get(id); return; }
  if (state.stopping) { await stoppingProcesses.get(id); return; }
  state.stopping = true;
  const cancelled = cancelSession(id).catch(() => {});
  flush(id, state);
  state.nativeHookCleanup?.();
  state.nativeHookCleanup = undefined;
  if (state.acpSessionId && acpSessionIds.get(state.acpSessionId) === id) acpSessionIds.delete(state.acpSessionId);
  live.delete(id);
  const stopped = cancelled.then(() => state.lease.release()).finally(() => {
    if (stoppingProcesses.get(id) === stopped) stoppingProcesses.delete(id);
  });
  stoppingProcesses.set(id, stopped);
  await stopped;
}
export async function shutdownSessions(): Promise<void> {
  await Promise.allSettled(starting.values());
  await Promise.all([...live.keys()].map(closeSession));
  await Promise.all(stoppingProcesses.values());
  const root = await globalRestrictionRoot?.catch(() => undefined);
  globalRestrictionRoot = undefined;
  if (root) await fs.promises.rmdir(root).catch(() => {});
}
/** Route switches apply to existing chats before their next turn. Never interrupt an active turn. */
export async function prepareAgentProxyChange(agentId: string): Promise<() => void> {
  return prepareAgentChange(agentId);
}
/** Lock launches and probes before closing idle sessions; active work must finish first. */
async function prepareAgentChange(agentId: string): Promise<() => void> {
  if (changingProxy.has(agentId) || probes.has(agentId)) throw new DomainError('Дождитесь окончания проверки или изменения настроек агента', 409);
  const ids = [...new Set([...live.keys(), ...starting.keys()])].filter(id => getSession(id).agent_id === agentId);
  if (ids.some(id => starting.has(id) || live.get(id)?.busy || live.get(id)?.loading || live.get(id)?.permissions.size || queuedPrompts(id).length)) throw new DomainError('Дождитесь окончания работы агента перед изменением настроек или удалением', 409);
  changingProxy.add(agentId);
  try { await Promise.all(ids.map(closeSession)); }
  catch (error) { changingProxy.delete(agentId); throw error; }
  return () => changingProxy.delete(agentId);
}
/** Existing chats retain their history and can be handed to another agent. */
export async function deleteAgent(agentId: string): Promise<boolean> {
  if (!getAgent(agentId)) return false;
  const release = await prepareAgentChange(agentId);
  try {
    const deleted = persistAgentDeletion(agentId);
    if (deleted) {
      forgetAgentCliState(agentId);
      for (const session of listSessions().filter(session => session.agent_id === agentId)) broadcast({ type: 'agent_session', session });
    }
    return deleted;
  }
  finally { release(); }
}
/** Reclaim idle processes for every adapter. Owners explicitly mark finished short-lived work. */
export function stopIdleSessions(now = Date.now()): void {
  const stop = (id: string, state: LiveSession) => {
    state.stopping = true;
    state.nativeHookCleanup?.();
    state.nativeHookCleanup = undefined;
    if (state.acpSessionId && acpSessionIds.get(state.acpSessionId) === id) acpSessionIds.delete(state.acpSessionId);
    live.delete(id);
    const stopped = state.lease.release()
      .catch(error => console.error('[agents] idle stop failed:', error))
      .finally(() => { if (stoppingProcesses.get(id) === stopped) stoppingProcesses.delete(id); });
    stoppingProcesses.set(id, stopped);
  };
  for (const [id, state] of live) {
    if (state.stopping) continue;
    let session: AgentSession;
    try { session = getSession(id); }
    catch { stop(id, state); continue; } // A deleted chat must not leave an orphan process or break the timer.
    if (state.busy || state.loading || state.stopping || state.permissions.size || starting.has(id) || queuedPrompts(id).length) {
      state.idleSince = now;
      continue;
    }
    if (now >= idleDeadline(session, state.idleSince)) {
      // Leaves `live` right away, so a message arriving meanwhile starts a fresh process instead of this dying one.
      stop(id, state);
    }
  }
}
setInterval(stopIdleSessions, 1_000).unref();
export function sessionAvailability(id: string) {
  const session = getSession(id), state = live.get(id);
  const booting = starting.has(id);
  const busy = booting || ['starting', 'thinking', 'waiting'].includes(session.status) || !!(state?.busy || state?.loading || state?.stopping);
  const capabilities = session.metadata.agentCapabilities as { loadSession?: boolean } | undefined;
  const resumable = !!state || !session.acp_session_id || !!capabilities?.loadSession;
  return { busy, resumable, available: !busy, booting };
}
/** Whether a prompt turn is actually running in the live ACP process (not merely a waiting chat status). */
export function sessionTurnActive(id: string): boolean {
  const state = live.get(id);
  return !!(starting.has(id) || state?.busy || state?.loading);
}
/** Resolves when the chat has no running turn; a queued next prompt keeps it waiting until it finishes too. */
export async function waitForSessionTurnEnd(id: string): Promise<void> {
  while (sessionTurnActive(id)) {
    await new Promise<void>(resolve => {
      function finish() {
        sessionSignals.off('turn_idle', done);
        sessionSignals.off('error-state', done);
        resolve();
      }
      function done(sessionId: string) { if (sessionId === id) finish(); }
      sessionSignals.on('turn_idle', done);
      sessionSignals.on('error-state', done);
      if (!sessionTurnActive(id)) finish();
    });
    // Let the prompt's `finally` finish clearing the busy state and dispatching the next turn.
    await new Promise<void>(resolve => setImmediate(resolve));
  }
}

export function snapshot(id: string) {
  const state = live.get(id);
  return { session: getSession(id), commands: sessionCommands(getSession(id)), queue: queuedPrompts(id), streaming: state ? { text: state.text, type: state.textType } : null,
    permissions: state ? [...state.permissions].map(([permissionId, p]) => ({ permissionId, ...p.request })) : [] };
}
