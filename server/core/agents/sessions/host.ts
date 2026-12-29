import { randomUUID, randomBytes } from 'crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { EventEmitter } from 'node:events';
import type * as ACP from '../../../models/acp';
import { DomainError } from '../../../models/domain-error';
import { APP_VERSION, broadcast } from '../../shared';
import { moduleDependencies } from '../dependencies';
import { commandPrompt, sessionCommands } from './commands';
import { buildCodeFixerBriefing } from './code-fixer';
import { getProject, mentionedReferences } from '../../projects';
import { getAgent, isGlobalRestrictionChat, isRestrictionChat } from '../../settings';
import {
  commandBriefing, commandToolAvailable, evaluateSessionPermission, evaluateSessionFsOperation,
  gitToolGuidance, isKnownApplicationToolName, isPlangentApplicationCall,
  restrictionRulesForSession, restrictionRulesForToolCall, readOnlyRootsForSession,
  restrictionRejectedReason, COMMAND_REDIRECT_REASON, type FolderScope,
} from './permissions';
import { isBypassMode, selectSessionMode } from './session-modes';
import { sessionIdlePolicy } from './idle-policy';
import { canUpdateAgentTitle, getSession, history, addEvent, updateSession } from './sessions';
import * as agents from '../../../infrastructure/agents/adapter';

export const sessionSignals = new EventEmitter();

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

interface HostPermission {
  request: ACP.RequestPermissionRequest & { restrictionRule?: RestrictionRuleSummary };
  resolve: (response: ACP.RequestPermissionResponse) => void;
}

interface RecoveryPending {
  prevProgress: number;
  failure: ToolFailureState;
}

interface HostSessionState {
  turnActive: boolean;
  cancelled: boolean;
  turnCancelled: boolean;
  turnId: string;
  turnAbort: AbortController | null;
  gitForTurn: boolean;
  nativeApproved: Map<string, { turnId: string; at: number }>;
  rejectedRules: Map<string, { turnId: string; title: string }>;
  permissions: Map<string, HostPermission>;
  toolFailure: ToolFailureState | null;
  unexplainedRoutingRefusal: ToolFailureState | null;
  turnProgress: number;
  recoveryAttempts: number;
  recoveryPending: RecoveryPending | null;
  followUpActive: boolean;
  previousStatus?: string;
  feedbackTurnRecorded?: boolean;
}

const states = new Map<string, HostSessionState>();
const pendingQueuedDeveloperCaptures = new Set<string>();
const nativeToolToken = randomBytes(32).toString('hex');
let callbacksInstalled = false;
let mcpConfig: (session: Awaited<ReturnType<typeof getSession>>, http: boolean) => ACP.McpServer[] = () => [];
let globalRestrictionRoot: Promise<string> | undefined;
const hookFile = 'codex-restriction-hook.cjs';

function stateOf(id: string): HostSessionState {
  let state = states.get(id);
  if (!state) {
    state = {
      turnActive: false,
      cancelled: false,
      turnCancelled: false,
      turnId: '',
      turnAbort: null,
      gitForTurn: false,
      nativeApproved: new Map(),
      rejectedRules: new Map(),
      permissions: new Map(),
      toolFailure: null,
      unexplainedRoutingRefusal: null,
      turnProgress: 0,
      recoveryAttempts: 0,
      recoveryPending: null,
      followUpActive: false,
    };
    states.set(id, state);
  }
  return state;
}

function beginHostTurn(id: string, gitForTurn: boolean): HostSessionState {
  const state = stateOf(id);
  state.turnActive = true;
  state.cancelled = false;
  state.turnCancelled = false;
  state.turnId = randomUUID();
  state.turnAbort = new AbortController();
  state.gitForTurn = gitForTurn;
  state.nativeApproved.clear();
  state.rejectedRules.clear();
  state.toolFailure = null;
  state.unexplainedRoutingRefusal = null;
  state.turnProgress = 0;
  state.recoveryAttempts = 0;
  state.recoveryPending = null;
  state.followUpActive = false;
  state.feedbackTurnRecorded = false;
  return state;
}

function finishHostTurn(id: string): void {
  pendingQueuedDeveloperCaptures.delete(id);
  const state = states.get(id);
  if (!state) return;
  if (state.cancelled) state.turnCancelled = true;
  state.turnActive = false;
  state.cancelled = false;
  state.turnAbort?.abort();
  state.turnAbort = null;
  state.gitForTurn = false;
  state.nativeApproved.clear();
  state.rejectedRules.clear();
  state.toolFailure = null;
  state.unexplainedRoutingRefusal = null;
  state.turnProgress = 0;
  state.recoveryAttempts = 0;
  state.recoveryPending = null;
  state.followUpActive = false;
  state.feedbackTurnRecorded = false;
  const hadPermissions = state.permissions.size > 0;
  for (const [permissionId, pending] of state.permissions) {
    pending.resolve({ outcome: { outcome: 'cancelled' } });
    try { addEvent(id, 'permission_result', { permissionId, cancelled: true }); } catch { /* session may be gone */ }
  }
  state.permissions.clear();
  if (hadPermissions) clearSessionAwaitingPermission(id);
}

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
  session: Awaited<ReturnType<typeof getSession>>,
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

function recoveryInstruction(failure: ToolFailureState, session: Awaited<ReturnType<typeof getSession>>): string {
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

function silentFailureNotice(failure: ToolFailureState): string {
  return failure.kind.startsWith('mcp-')
    ? 'Не удалось вызвать инструмент MCP. Агент завершил ход без ответа после ошибки.'
    : failure.kind === 'tool-interrupted'
      ? 'Вызов инструмента прервался. Агент завершил ход без ответа после попытки продолжить.'
      : 'Запуск команды был отклонён. Агент завершил ход без ответа после отказа.';
}

function queuedTurnPending(id: string): boolean {
  if (states.get(id)?.turnCancelled) return false;
  try {
    return getSession(id).status === 'ready' && agents.sessionLive(id) && agents.queuedPrompts(id).length > 0;
  } catch {
    return false;
  }
}

function turnPending(id: string): boolean {
  return sessionTurnActive(id) || queuedTurnPending(id);
}

function scheduleIdleSignal(id: string): void {
  const timer = setTimeout(() => {
    if (turnPending(id)) return;
    sessionSignals.emit('turn_idle', id);
  }, 0);
  timer.unref?.();
}

function onStreamDelta(payload: { sessionId: string; kind: string; text: string }): void {
  const { sessionId, kind, text } = payload;
  if (!sessionId || !kind || typeof text !== 'string' || !text) return;
  broadcast({ type: 'agent_delta', sessionId, kind, text });
}

function onQueueChanged(payload: { sessionId: string }): void {
  if (!payload?.sessionId) return;
  broadcast({ type: 'agent_queue', sessionId: payload.sessionId });
}

async function prepareQueuedPrompt(payload: { sessionId: string; content: string }): Promise<Record<string, unknown>> {
  const parsed = JSON.parse(payload.content) as ACP.ContentBlock[] | { content: ACP.ContentBlock[]; gitForTurn?: boolean; fromDeveloper?: boolean };
  const blocks = Array.isArray(parsed) ? parsed : parsed.content;
  const gitForTurn = !Array.isArray(parsed) && parsed.gitForTurn === true;
  const fromDeveloper = !Array.isArray(parsed) && parsed.fromDeveloper === true;
  pendingQueuedDeveloperCaptures.delete(payload.sessionId);
  const context = await buildPromptContext(payload.sessionId, blocks, gitForTurn);
  if (fromDeveloper && !isInterviewMessage(blocks)) pendingQueuedDeveloperCaptures.add(payload.sessionId);
  return context;
}

function onSessionEvent(payload: { sessionId: string; event: { session_id: string; seq: number; type: string; payload: Record<string, unknown>; created_at: string } }): void {
  const { sessionId, event } = payload;
  if (!sessionId || !event) return;
  const state = stateOf(sessionId);
  if (state.turnActive) {
    if ((event.type === 'assistant' && typeof event.payload.text === 'string' && event.payload.text.trim()) || event.type === 'content') {
      state.toolFailure = null;
      state.turnProgress += 1;
    }
    if (event.type === 'tool_call' || event.type === 'tool_call_update') {
      if (event.payload.status === 'completed') state.turnProgress += 1;
      if (event.payload.status === 'failed') {
        state.toolFailure = toolFailureFrom(JSON.stringify([event.payload.rawOutput, event.payload.content]), state.toolFailure) ?? state.toolFailure;
      }
    }
  }
  broadcast({ type: 'agent_event', event });
  if (event.type === 'turn_end') {
    finishHostTurn(sessionId);
  }
}

function notifyFeedbackTurnStarted(session: Awaited<ReturnType<typeof getSession>>): void {
  const state = states.get(session.id);
  if (state?.feedbackTurnRecorded) return;
  if (state) state.feedbackTurnRecorded = true;
  try {
    moduleDependencies.feedback?.onSessionTurnStarted({
      sessionId: session.id,
      projectId: session.project_id,
      taskId: session.task_id,
      role: session.role,
      metadata: session.metadata,
      agentId: session.agent_id,
      model: session.model,
    });
  } catch (error) {
    console.error('[feedback] onSessionTurnStarted failed:', error);
  }
}

function onSessionUpdated(payload: { session: Awaited<ReturnType<typeof getSession>> }): void {
  const session = payload.session;
  if (!session) return;
  const state = stateOf(session.id);
  const previous = state.previousStatus;
  state.previousStatus = session.status;
  if (session.status === 'thinking' && previous !== 'thinking') {
    sessionSignals.emit('thinking', session.id);
    notifyFeedbackTurnStarted(session);
  }
  broadcast({ type: 'agent_session', session });
}

function onTurnSignal(payload: { sessionId: string; signal: unknown }): void {
  const { sessionId, signal } = payload;
  if (!sessionId) return;
  if (signal && typeof signal === 'object' && 'turn_start' in signal) {
    const { text, git_for_turn } = signal.turn_start as { text: string; git_for_turn: boolean };
    const captureQueuedDeveloper = pendingQueuedDeveloperCaptures.delete(sessionId);
    beginHostTurn(sessionId, git_for_turn === true);
    sessionSignals.emit('turn_start', sessionId, text);
    if (captureQueuedDeveloper) {
      try {
        const events = agents.history(sessionId);
        const userEvent = [...events].reverse().find(event => event.type === 'user');
        if (userEvent) {
          captureDeveloperMessage(sessionId, userEvent, lastAssistantText(events),
            [{ type: 'text', text: typeof text === 'string' ? text : '' }]);
        }
      } catch (error) {
        console.error('[feedback] queued onDeveloperMessage failed:', error);
      }
    }
    return;
  }
  const state = stateOf(sessionId);
  if (signal === 'turn_end') {
    if (state.turnActive) finishHostTurn(sessionId);
    sessionSignals.emit('turn_end', sessionId);
    scheduleIdleSignal(sessionId);
    return;
  }
  if (signal && typeof signal === 'object' && 'error-state' in signal) {
    const reason = String((signal as { 'error-state'?: { reason?: unknown } })['error-state']?.reason ?? '');
    finishHostTurn(sessionId);
    sessionSignals.emit('error-state', sessionId, reason);
    scheduleIdleSignal(sessionId);
  }
}

async function handleFollowUp(payload: { sessionId: string; request?: { stopReason?: string | null; error?: string | null } }): Promise<Record<string, unknown>> {
  const sessionId = payload.sessionId;
  const request = payload.request ?? {};
  const state = stateOf(sessionId);
  if (state.cancelled) return { action: 'none' };
  const notice = (failure: ToolFailureState) => ({ action: 'notice', text: silentFailureNotice(failure) });
  const canRecover = (stopReason: string) => (
    (stopReason === 'end_turn' || stopReason === 'cancelled' || stopReason === 'refusal')
    && !state.cancelled && !state.turnCancelled && !state.permissions.size
    && getSession(sessionId).status !== 'complete'
  );
  const currentToolFailure = (): ToolFailureState | null => state.toolFailure ?? (
    ['executor', 'errand', 'code-fixer'].includes(getSession(sessionId).role) ? state.unexplainedRoutingRefusal : null
  );
  const startRecovery = (failure: ToolFailureState, stopReason: string): Record<string, unknown> => {
    if (!canRecover(stopReason)) return { action: 'none' };
    if (state.recoveryAttempts >= MAX_TOOL_RECOVERIES) return notice(failure);
    const session = getSession(sessionId);
    state.recoveryAttempts += 1;
    state.recoveryPending = { prevProgress: state.turnProgress, failure };
    state.toolFailure = null;
    if (state.unexplainedRoutingRefusal?.kind === failure.kind) state.unexplainedRoutingRefusal = null;
    return {
      action: 'prompt',
      content_blocks: [{
        type: 'text',
        text: `Continue the last developer request. ${recoveryInstruction(failure, session)} Complete independent work and reply. If you cannot proceed, explain the specific blocker in your reply.`,
      }],
    };
  };
  if (request.error !== null && request.error !== undefined) {
    const detail = String(request.error);
    const parsed = toolFailureFrom(detail, state.toolFailure);
    const failure = parsed ?? (!state.cancelled && state.toolFailure
      && /(?:declined|refused|denied|interrupted|aborted|cancelled|canceled|hook)/i.test(detail)
      ? state.toolFailure
      : null);
    if (!failure) return { action: 'none' };
    state.toolFailure = failure;
    if (state.recoveryPending) {
      const pending = state.recoveryPending;
      state.recoveryPending = null;
      if (state.turnProgress === pending.prevProgress) return notice(currentToolFailure() ?? failure);
    }
    return startRecovery(failure, 'end_turn');
  }
  const stopReason = String(request.stopReason ?? '');
  if (state.recoveryPending) {
    const pending = state.recoveryPending;
    state.recoveryPending = null;
    if (state.turnProgress === pending.prevProgress) return notice(currentToolFailure() ?? pending.failure);
  }
  if (!canRecover(stopReason)) return { action: 'none' };
  const failure = currentToolFailure();
  if (!failure) return { action: 'none' };
  return startRecovery(failure, stopReason);
}

async function authorizePermissionCallback(payload: { sessionId: string; request: { tool_call: Record<string, unknown>; options: Record<string, unknown>[] } }): Promise<ACP.RequestPermissionResponse> {
  const request: ACP.RequestPermissionRequest = {
    sessionId: getSession(payload.sessionId).acp_session_id ?? payload.sessionId,
    toolCall: payload.request.tool_call as unknown as ACP.ToolCallUpdate,
    options: payload.request.options as unknown as ACP.PermissionOption[],
  };
  return requestDeveloperPermission(payload.sessionId, request);
}

async function authorizeFsCallback(payload: { sessionId: string; request: { operation: 'read' | 'write'; path: string } }): Promise<string | { Deny: { reason: string } }> {
  try {
    await authorizeFileOperation(payload.sessionId, payload.request.path, payload.request.operation);
    return 'Allow';
  } catch (error) {
    return { Deny: { reason: error instanceof Error ? error.message : String(error) } };
  }
}

function installHostCallbacks(): void {
  if (callbacksInstalled) return;
  agents.configureHostCallbacks({
    onSessionEvent,
    onSessionUpdated,
    onTurnSignal,
    onStreamDelta,
    onQueueChanged,
    authorizePermission: authorizePermissionCallback,
    authorizeFs: authorizeFsCallback,
    followUp: handleFollowUp,
    prepareQueuedPrompt,
  });
  callbacksInstalled = true;
}

function ensureCallbacks(): void {
  if (!callbacksInstalled) installHostCallbacks();
}

function hookScriptPath(): string {
  const resources = (process as NodeJS.Process & { resourcesPath?: string }).resourcesPath;
  return resources && __dirname.includes('app.asar')
    ? path.join(resources, hookFile)
    : path.join(__dirname, '../../../api/mcp', hookFile);
}

function nativeToolHookCommand(): string {
  return `node "${hookScriptPath().replaceAll('\\', '/')}"`;
}

export function configureSessionHost(config: { mcp?: typeof mcpConfig }): void {
  if (config.mcp) mcpConfig = config.mcp;
  process.env.PLANGENT_NATIVE_TOOL_HOOK_COMMAND = nativeToolHookCommand();
  callbacksInstalled = false;
  installHostCallbacks();
}

// ---------------------------------------------------------------------------
// Context preparation

async function globalRestrictionDirectory(): Promise<string> {
  globalRestrictionRoot ??= fs.promises.mkdtemp(path.join(os.tmpdir(), 'plangent-restrictions-')).catch(error => {
    globalRestrictionRoot = undefined;
    throw error;
  });
  return globalRestrictionRoot;
}

function launchBaseContext(session: Awaited<ReturnType<typeof getSession>>, agent: { id: string }): Record<string, unknown> {
  const globalRestrictions = isGlobalRestrictionChat(session);
  const capabilities = ((session.metadata.agentCapabilities as { mcpCapabilities?: { http?: boolean } } | undefined)?.mcpCapabilities?.http)
    ?? (agents.cachedAgentOptions(agent.id)?.capabilities as { mcpHttp?: boolean } | null | undefined)?.mcpHttp
    ?? true;
  const rules = globalRestrictions ? [] : restrictionRulesForSession(session);
  const denyGlobs = [...new Set(rules
    .filter(rule => rule.action === 'deny' && (rule.kind === 'read_file' || rule.kind === 'write_file'))
    .map(rule => rule.pattern))];
  const preferredMode = session.metadata.preferredMode as string | undefined;
  const discuss = (session.policy === 'read-only'
    && !['planner', 'librarian', 'committer', 'feedback-extractor', 'feedback-analyzer'].includes(session.role))
    || preferredMode === 'discuss';
  const ignoreReadonlyPreferredMode = session.role === 'code-fixer' && (session.policy === 'allow-edits' || session.policy === 'allow-all');
  const executorTurnEnd = session.role === 'executor';
  return {
    mcp_servers: mcpConfig(session, capabilities),
    native_tool_hook_url: `${process.env.PLANGENT_URL ?? 'http://127.0.0.1:3001'}/mcp/native-tool`,
    native_tool_bearer_token: nativeToolToken,
    deny_file_globs: denyGlobs,
    discuss,
    ignore_readonly_preferred_mode: ignoreReadonlyPreferredMode,
    idle_policy: sessionIdlePolicy(session),
    turn_end_status: executorTurnEnd ? 'waiting' : 'ready',
    turn_end_reason: executorTurnEnd
      ? (session.policy === 'read-only' ? 'Обсуждение завершено' : 'Агент остановился без отчёта')
      : '',
    auto_title: canUpdateAgentTitle(session),
    git_for_turn: false,
    briefing: false,
    content_blocks: [],
    prompt_blocks: null,
    client_version: APP_VERSION,
  };
}

async function buildBootContext(id: string): Promise<Record<string, unknown>> {
  const session = getSession(id);
  const agent = getAgent(session.agent_id);
  const project = getProject(session.project_id);
  if (!agent || !project) throw new Error('Агент или проект не найден');
  if (session.task_id && !session.metadata.mr_private && !agents.sessionLive(id)) {
    moduleDependencies.workspaces.assertTaskWorkspaceReady(session.task_id);
  }
  const globalRestrictions = isGlobalRestrictionChat(session);
  const cwd = globalRestrictions ? await globalRestrictionDirectory() : await moduleDependencies.workspaces.rootForSession(session);
  const extraEnv = globalRestrictions ? {} : {
    ...(project.config?.extra_env ?? {}),
    ...moduleDependencies.workspaces.envForSession(session),
  };
  return {
    ...launchBaseContext(session, agent),
    cwd,
    extra_env: extraEnv,
    content_blocks: [],
    prompt_blocks: null,
    git_for_turn: false,
  };
}

function transcript(id: string): string {
  return history(id).filter(e => e.type === 'user' || e.type === 'assistant')
    .map(e => `${e.type}: ${e.payload.text ?? ''}`).join('\n').slice(-60_000);
}

async function buildPromptContext(id: string, content: ACP.ContentBlock[], gitForTurn: boolean): Promise<Record<string, unknown>> {
  const boot = await buildBootContext(id);
  const session = getSession(id);
  const text = content.filter(c => c.type === 'text').map(c => String((c as ACP.TextContent).text ?? '')).join('\n');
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
  const withBriefing = Boolean(briefing && (!session.metadata.briefed || session.metadata.needsContext));
  const sectionBriefing = restrictions
    ? globalRestrictions ? 'Draft global rules using the conversation only. This chat has no project files or shell access.'
      : 'Use read-only project context when it helps identify real paths and commands. Never run the operations the developer wants to restrict.'
    : session.role === 'librarian' ? moduleDependencies.librarianSectionBriefing(session.metadata) : '';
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
  if (session.metadata.needsContext || withBriefing) {
    updateSession(id, {
      metadata: {
        ...getSession(id).metadata,
        needsContext: false,
        ...(briefing ? { briefed: true } : {}),
      },
    });
  }
  return {
    ...boot,
    content_blocks: content,
    prompt_blocks: prompt,
    git_for_turn: gitForTurn,
    briefing: withBriefing,
  };
}

// ---------------------------------------------------------------------------
// Lifecycle

export async function startSession(id: string): Promise<{ process: { pid: number } }> {
  ensureCallbacks();
  const session = getSession(id);
  if (!getAgent(session.agent_id)) throw new Error('Агент удалён или не найден. Выберите другого агента.');
  const context = await buildBootContext(id);
  if (!agents.sessionLive(id)) {
    updateSession(id, { status: 'starting', reason: '' });
  }
  const info = await agents.startSession(id, context);
  return { process: { pid: info.pid } };
}

export async function startSessionContext(id: string): Promise<Record<string, unknown>> {
  return buildBootContext(id);
}

export async function enableExecution(id: string, policy: import('./types').PermissionPolicy = 'allow-all'): Promise<void> {
  const state = stateOf(id);
  await startSession(id);
  if (state.turnActive || agents.sessionTurnActive(id)) throw new Error('Дождитесь окончания обсуждения');
  const session = getSession(id);
  const metadata = session.metadata;
  type Choice = { value: string } | { options: { value: string }[] };
  const configured = [((metadata.configOptions as ACP.SessionConfigOption[] | undefined) ?? [])
    .find(option => option.category === 'mode' || option.id === 'mode')]
    .flatMap(option => (option?.options ?? []) as Choice[])
    .flatMap(choice => 'options' in choice ? choice.options.map((item: { value: string }) => item.value) : [choice.value]);
  const modes = configured.length ? configured : ((metadata.modes as ACP.SessionModeState | undefined)?.availableModes ?? []).map(mode => mode.id);
  const mode = selectSessionMode(modes, policy);
  if (mode) await setMode(id, mode);
  updateSession(id, {
    policy,
    status: 'ready',
    reason: '',
    metadata: { ...getSession(id).metadata, preferredMode: mode },
  });
}

export type SendPromptOptions = { fromDeveloper?: boolean } | boolean;

function wantsDeveloperCapture(options: SendPromptOptions | undefined): boolean {
  return typeof options === 'boolean' ? options : options?.fromDeveloper === true;
}

function isInterviewMessage(content: ACP.ContentBlock[]): boolean {
  return content.some(block => {
    const meta = (block as { _meta?: unknown })._meta;
    return !!meta && typeof meta === 'object' && 'plangent_interview' in (meta as Record<string, unknown>);
  });
}

function lastAssistantText(events: ReturnType<typeof history>): string {
  for (let index = events.length - 1; index >= 0; index--) {
    const event = events[index];
    if (event.type !== 'assistant') continue;
    const text = event.payload?.text;
    if (typeof text === 'string' && text.trim()) return text;
  }
  return '';
}

function captureDeveloperMessage(
  id: string,
  userEvent: ReturnType<typeof history>[number],
  previousAgentText: string,
  fallbackContent: ACP.ContentBlock[],
): void {
  try {
    const session = getSession(id);
    const fallbackText = fallbackContent
      .filter(block => block.type === 'text')
      .map(block => String((block as ACP.TextContent).text ?? ''))
      .join('\n');
    const developerText = userEvent && typeof userEvent.payload.text === 'string' && userEvent.payload.text.length > 0
      ? userEvent.payload.text
      : fallbackText;
    moduleDependencies.feedback?.onDeveloperMessage({
      sessionId: id,
      projectId: session.project_id,
      taskId: session.task_id,
      role: session.role,
      metadata: session.metadata,
      agentId: session.agent_id,
      model: session.model,
      seq: userEvent.seq,
      developerText,
      previousAgentText,
    });
  } catch (error) {
    console.error('[feedback] onDeveloperMessage failed:', error);
  }
}

export async function sendPrompt(id: string, content: ACP.ContentBlock[], gitForTurn = false, options: SendPromptOptions = {}): Promise<void> {
  ensureCallbacks();
  await startSession(id);
  const preserveDeveloper = wantsDeveloperCapture(options) && !isInterviewMessage(content);
  if (agents.sessionTurnActive(id)) {
    const queued = gitForTurn || preserveDeveloper
      ? { content, ...(gitForTurn ? { gitForTurn: true } : {}), ...(preserveDeveloper ? { fromDeveloper: true } : {}) }
      : content;
    const serialized = JSON.stringify(queued);
    agents.enqueuePrompt(id, serialized);
    broadcast({ type: 'agent_queue', sessionId: id });
    return;
  }
  const context = await buildPromptContext(id, content, gitForTurn);
  const historyBefore = agents.history(id);
  const userEventsBefore = historyBefore.filter(event => event.type === 'user').length;
  const maxUserSeqBefore = historyBefore
    .filter(event => event.type === 'user')
    .reduce((max, event) => Math.max(max, event.seq), 0);
  const captureForDeveloper = wantsDeveloperCapture(options) && !isInterviewMessage(content);
  let settled = false;
  const turn = agents.runTurn(id, context).then(() => {
    settled = true;
  }, error => {
    settled = true;
    console.error(`[agent ${id}] turn failed:`, error);
  }).finally(() => {
    scheduleIdleSignal(id);
  });
  // Wait until the runtime marks the turn active, persisted the user message
  // and switched the status to `thinking` (or finishes immediately) so a
  // second prompt issued right after this call is queued instead of racing,
  // and callers see the running state and the recorded user event.
  for (let attempt = 0; attempt < 500 && !settled; attempt++) {
    if (sessionTurnActive(id) && getSession(id).status === 'thinking'
      && agents.history(id).filter(event => event.type === 'user').length > userEventsBefore) break;
    await new Promise(resolve => setTimeout(resolve, 2));
  }
  notifyFeedbackTurnStarted(getSession(id));
  if (captureForDeveloper) {
    try {
      const events = agents.history(id);
      const userEvent = [...events].reverse().find(event => event.type === 'user' && event.seq > maxUserSeqBefore);
      if (userEvent) captureDeveloperMessage(id, userEvent, lastAssistantText(historyBefore), content);
    } catch (error) {
      console.error('[feedback] onDeveloperMessage failed:', error);
    }
  }
  void turn;
}

export async function shutdownSessions(): Promise<void> {
  await Promise.allSettled([...states.keys()].map(async id => {
    const state = states.get(id);
    if (!state) return;
    finishHostTurn(id);
  }));
  await agents.shutdown().catch(() => {});
  states.clear();
  const root = await globalRestrictionRoot?.catch(() => undefined);
  globalRestrictionRoot = undefined;
  if (root) await fs.promises.rmdir(root).catch(() => {});
}

export function stopIdleSessions(now = Date.now()): void {
  void agents.stopIdleSessions(now).catch(() => {});
}

// ---------------------------------------------------------------------------
// Permissions and filesystem authorization

async function sessionScope(session: Awaited<ReturnType<typeof getSession>>): Promise<FolderScope | undefined> {
  const declared = session.metadata?.folder_scope;
  if (declared && typeof declared === 'object' && !Array.isArray(declared)) {
    const scope = declared as Partial<FolderScope>;
    if (typeof scope.root === 'string' && scope.root.trim()
      && Array.isArray(scope.writable) && scope.writable.every(entry => typeof entry === 'string')) {
      return {
        root: scope.root,
        writable: scope.writable,
        readOnly: Array.isArray(scope.readOnly)
          ? scope.readOnly.filter((entry): entry is string => typeof entry === 'string')
          : [],
        restrictWrites: scope.restrictWrites === true,
      };
    }
  }
  const project = getProject(session.project_id);
  if (!project) return undefined;
  const sessionRoot = await moduleDependencies.workspaces.rootForSession(session);
  return {
    root: sessionRoot,
    writable: await moduleDependencies.workspaces.writableRootsForSession(session),
    readOnly: readOnlyRootsForSession(session),
    restrictWrites: sessionRoot !== project.repo_path,
  };
}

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

async function authorizeFileOperation(id: string, target: string, operation: 'read' | 'write'): Promise<void> {
  const session = getSession(id);
  const state = states.get(id);
  if (!state || state.cancelled || isGlobalRestrictionChat(session)) throw new Error('ACP filesystem access denied');
  const scope = await sessionScope(session);
  const rules = restrictionRulesForSession(session, target);
  const physicalScope = scope ? {
    ...scope,
    root: scope.root ? await resolvePhysicalTarget(scope.root) : scope.root,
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
    const title = (operation === 'read' ? 'Чтение файла: ' : 'Запись файла: ') + target;
    const allowed = await askAllowReject(id, state, session, title, ruleSummary(decision.matchedRule));
    if (!allowed || state.cancelled) {
      const rejectedTitle = decision.matchedRule ? rejectedRestrictionRule(id, decision.matchedRule.id) : undefined;
      throw new Error(rejectedTitle ? `ACP filesystem access denied: ${restrictionRejectedReason(rejectedTitle)}`
        : decision.matchedRule ? `ACP filesystem access denied: ${decision.matchedRule.title}` : 'ACP filesystem access denied');
    }
  }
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
  const state = stateOf(id);
  if (state.cancelled) return { outcome: { outcome: 'cancelled' } };
  const toolCall = request.toolCall;
  const redirect = session.policy !== 'read-only' && commandToolAvailable(session);
  const scope = isGlobalRestrictionChat(session) ? undefined : await sessionScope(session);
  const toolCwd = rawInputWorkingDir(toolCall.rawInput, scope?.root ?? undefined);
  const evaluated = isGlobalRestrictionChat(session)
    ? { outcome: isPlangentApplicationCall(toolCall) ? 'allow' : 'deny', reasonKind: 'policy', matchedRule: null } as ReturnType<typeof evaluateSessionPermission>
    : evaluateSessionPermission(session.policy, { ...request, toolCall },
      restrictionRulesForToolCall(session, toolCall, toolCwd ?? scope?.root ?? null), scope, session.role, redirect, toolCwd);
  const approval = toolCall.toolCallId ? state.nativeApproved.get(toolCall.toolCallId) : undefined;
  const hookApproved = approval?.turnId === state.turnId && state.turnId !== '';
  if (hookApproved && toolCall.toolCallId) state.nativeApproved.delete(toolCall.toolCallId);
  const decision: ReturnType<typeof evaluateSessionPermission> = evaluated.outcome === 'ask' && hookApproved
    ? { outcome: 'allow', reasonKind: 'policy', matchedRule: null } as ReturnType<typeof evaluateSessionPermission>
    : evaluated;
  const rejectedTitle = decision.outcome === 'ask' && decision.matchedRule
    ? rejectedRestrictionRule(id, decision.matchedRule.id) : undefined;
  const finalDecision: ReturnType<typeof evaluateSessionPermission> = rejectedTitle
    ? { ...decision, outcome: 'deny' }
    : decision;
  const option = request.options.find((o: ACP.PermissionOption) => o.kind === (finalDecision.outcome === 'allow' ? 'allow_once' : 'reject_once'));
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
  if (finalDecision.outcome === 'deny' && state.turnActive) {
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
  const pendingRequest = {
    sessionId: session.acp_session_id ?? id,
    toolCall,
    options: request.options,
    ...(restrictionRule ? { restrictionRule } : {}),
  };
  addEvent(id, 'permission', { permissionId, ...pendingRequest });
  const current = getSession(id);
  updateSession(id, { status: 'waiting', reason: toolCall.title ?? 'Запрос разрешения', metadata: { ...current.metadata, awaiting_permission: true } });
  return new Promise(resolve => state.permissions.set(permissionId, { request: pendingRequest, resolve }));
}

export function answerPermission(id: string, permissionId: string, optionId: string): void {
  const state = stateOf(id);
  const pending = state.permissions.get(permissionId);
  const selected = pending?.request.options.find((o: ACP.PermissionOption) => o.optionId === optionId);
  if (!pending || !selected) throw new Error('Запрос разрешения устарел');
  const rule = pending.request.restrictionRule;
  if (state.turnActive && selected.kind.startsWith('reject')) {
    state.toolFailure = rule
      ? { kind: 'restriction-deny', reason: restrictionRejectedReason(rule.title) }
      : { kind: 'shell-permission' };
    if (state.turnId && rule?.action === 'ask') {
      if (state.rejectedRules.size > 100) state.rejectedRules.clear();
      state.rejectedRules.set(rule.id, { turnId: state.turnId, title: rule.title });
    }
  }
  if (state.turnActive && selected.kind.startsWith('reject')) {
    state.toolFailure = rule
      ? { kind: 'restriction-deny', reason: restrictionRejectedReason(rule.title) }
      : { kind: 'shell-permission' };
  }
  state.permissions.delete(permissionId);
  pending.resolve({ outcome: { outcome: 'selected', optionId } });
  addEvent(id, 'permission_result', { permissionId, optionId });
  resumeAfterPermission(id, state);
}

/** The title of an ask restriction the developer rejected in the running turn, if any. */
export function rejectedRestrictionRule(id: string, ruleId: string | undefined): string | undefined {
  const state = states.get(id);
  if (!state || !ruleId || !state.turnId || !state.turnActive) return undefined;
  const rejected = state.rejectedRules.get(ruleId);
  return rejected?.turnId === state.turnId ? rejected.title : undefined;
}

function resumeAfterPermission(id: string, state: HostSessionState): void {
  if (state.permissions.size) return;
  try {
    const current = getSession(id);
    const metadata = clearAwaitingPermission(current.metadata);
    updateSession(id, { status: state.turnActive ? 'thinking' : 'ready', reason: '', ...(metadata !== current.metadata ? { metadata } : {}) });
  } catch { /* the session may have been deleted */ }
}

function clearAwaitingPermission(metadata: Record<string, unknown>): Record<string, unknown> {
  if (!Object.prototype.hasOwnProperty.call(metadata, 'awaiting_permission')) return metadata;
  const next = { ...metadata };
  delete next.awaiting_permission;
  return next;
}

function clearSessionAwaitingPermission(id: string): void {
  try {
    const current = getSession(id);
    const metadata = clearAwaitingPermission(current.metadata);
    if (metadata !== current.metadata) updateSession(id, { metadata });
  } catch { /* session may be gone */ }
}

export function captureGitTurn(id: string): AbortSignal {
  const state = states.get(id);
  if (!state?.turnActive || !state.turnId || !state.turnAbort || state.cancelled) throw new Error('Git turn ended');
  markRoutingToolUse(state, 'git-routing');
  return state.turnAbort.signal;
}

export async function authorizeGitAction(id: string, title: string, expectedSignal: AbortSignal): Promise<AbortSignal | null> {
  const state = stateOf(id);
  const session = getSession(id);
  if (!state.turnActive || state.cancelled ||
      !['chat', 'task-chat', 'errand'].includes(session.role) || session.metadata.branch_review || session.metadata.mr_private || getProject(session.project_id)?.kind !== 'project') return null;
  const turnId = state.turnId;
  const signal = state.turnAbort?.signal;
  if (!turnId || signal !== expectedSignal) return null;
  if (state.gitForTurn) {
    addEvent(id, 'notice', { text: title });
    return signal;
  }
  const allowed = await askAllowReject(id, state, session, title);
  return allowed && !state.cancelled && state.turnActive && state.turnId === turnId ? signal : null;
}

async function askAllowReject(id: string, state: HostSessionState, session: Awaited<ReturnType<typeof getSession>>, title: string, restrictionRule?: RestrictionRuleSummary, signal?: AbortSignal): Promise<boolean> {
  if (signal?.aborted) return false;
  const permissionId = randomUUID();
  const request: ACP.RequestPermissionRequest & { restrictionRule?: RestrictionRuleSummary } = {
    sessionId: session.acp_session_id ?? id,
    toolCall: { toolCallId: permissionId, title, kind: 'other' },
    options: [
      { optionId: 'allow', kind: 'allow_once', name: 'Разрешить' },
      { optionId: 'reject', kind: 'reject_once', name: 'Отклонить' },
    ],
    ...(restrictionRule ? { restrictionRule } : {}),
  };
  const cancel = () => {
    const pending = state.permissions.get(permissionId);
    if (!pending) return;
    state.permissions.delete(permissionId);
    pending.resolve({ outcome: { outcome: 'cancelled' } });
    addEvent(id, 'permission_result', { permissionId, cancelled: true });
    if (state.turnActive && !state.cancelled) resumeAfterPermission(id, state);
  };
  try {
    const response = await new Promise<ACP.RequestPermissionResponse>(resolve => {
      state.permissions.set(permissionId, { request, resolve });
      signal?.addEventListener('abort', cancel, { once: true });
      addEvent(id, 'permission', { permissionId, ...request });
      const current = getSession(id);
      updateSession(id, { status: 'waiting', reason: title, metadata: { ...current.metadata, awaiting_permission: true } });
    });
    return response.outcome.outcome === 'selected' && response.outcome.optionId === 'allow';
  } finally {
    signal?.removeEventListener('abort', cancel);
    state.permissions.delete(permissionId);
  }
}

export function captureTurn(id: string): AbortSignal {
  const state = states.get(id);
  if (!state?.turnActive || !state.turnAbort || state.cancelled) throw new Error('The turn has ended');
  return state.turnAbort.signal;
}

/** Marks that the agent called a Plangent command tool in the active turn. */
export function noteCommandToolUse(id: string): void {
  const state = states.get(id);
  if (state?.turnActive) markRoutingToolUse(state, 'shell-routing');
}

function markRoutingToolUse(state: HostSessionState, kind: 'shell-routing' | 'git-routing'): void {
  if (state.toolFailure?.kind === kind) state.toolFailure = null;
  if (state.unexplainedRoutingRefusal?.kind === kind) state.unexplainedRoutingRefusal = null;
  state.turnProgress += 1;
}

export async function authorizeCommand(
  id: string, title: string, lifetime: { turnSignal: AbortSignal; signal: AbortSignal }, restrictionRule?: RestrictionRuleSummary,
): Promise<boolean> {
  const state = stateOf(id);
  const { turnSignal, signal } = lifetime;
  if (!state.turnActive || state.cancelled || state.turnAbort?.signal !== turnSignal || signal.aborted) return false;
  const allowed = await askAllowReject(id, state, getSession(id), title, restrictionRule, signal);
  return allowed && !state.cancelled && state.turnActive && state.turnAbort?.signal === turnSignal && !signal.aborted;
}

// ---------------------------------------------------------------------------
// Native harness tool policy gate

export async function checkNativeTool(id: string, token: string | undefined, input: unknown, requestSignal: AbortSignal) {
  const state = stateOf(id);
  if (!token || token !== nativeToolToken) return null;
  const turnSignal = captureTurn(id);
  const signal = AbortSignal.any([turnSignal, requestSignal]);
  const session = getSession(id);
  const descriptor = agents.describeNativeTool('', '', input) as unknown as {
    toolName: string; toolCallId?: string; approvalIds: string[]; cwd?: string; rawInput?: unknown;
    operations: { label: 'shell' | 'read' | 'write' | 'search' | 'stdin'; title: string; toolCall: ACP.ToolCallUpdate; redirectCommands: boolean }[];
    error?: string;
  };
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
    if (state.turnActive) {
      state.toolFailure = toolFailureForDecision(decision, session, operation.toolCall, reason, undefined, operation.label)
        ?? state.toolFailure;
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
    if (state.turnActive) state.toolFailure = { kind: 'restriction-deny', reason };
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
    if (!signal.aborted && state.turnActive) {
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
  const id = harnessSessionId ? agents.resolveSessionByAcpId(harnessSessionId) : undefined;
  return id ? checkNativeTool(id, token, input, requestSignal) : null;
}

export const checkCodexNativeTool = checkNativeTool;

// ---------------------------------------------------------------------------
// Session controls

export async function setModel(id: string, model: string): Promise<void> {
  await agents.setModel(id, model);
}

export async function setConfig(id: string, configId: string, value: string): Promise<void> {
  await agents.setConfig(id, configId, value);
}

export async function setMode(id: string, modeId: string): Promise<void> {
  await agents.setMode(id, modeId);
}

const AGENT_OWN_METADATA = ['configOptions', 'modes', 'models', 'preferredMode', 'preferredConfig', 'reasoningEffort', 'agentCapabilities', 'authMethods', 'agentInfo', 'protocolVersion', 'deletedAgentName'];

export async function switchAgent(id: string, agentId: string): Promise<void> {
  const session = getSession(id);
  if (session.agent_id === agentId) return;
  const agent = getAgent(agentId);
  if (!agent) throw new Error('Агент не найден');
  if (stateOf(id).turnActive || agents.sessionTurnActive(id) || ['thinking', 'starting', 'waiting'].includes(session.status)) throw new Error('Дождитесь окончания хода');
  await closeSession(id);
  if (!getAgent(agentId) || agents.sessionTurnActive(id)) throw new DomainError('Агент удалён или его настройки изменяются. Выберите другого агента.', 409);
  const kept = Object.fromEntries(Object.entries(getSession(id).metadata).filter(([key]) => !AGENT_OWN_METADATA.includes(key)));
  const hasHistory = history(id).some(e => e.type === 'user' || e.type === 'assistant');
  await agents.updateSession(id, {
    agent_id: agentId,
    model: agent.model,
    acp_session_id: null,
    status: 'ready',
    reason: '',
    metadata: { ...kept, briefed: false, needsContext: hasHistory },
  }, true);
  if (hasHistory) addEvent(id, 'notice', { text: `Агент сменён на «${agent.name}». История чата уйдёт ему со следующим сообщением.` });
  void startSession(id).catch(() => {});
}

export async function cancelSession(id: string): Promise<void> {
  const state = states.get(id);
  if (state) {
    state.cancelled = true;
    state.nativeApproved.clear();
    state.rejectedRules.clear();
    state.toolFailure = null;
    state.unexplainedRoutingRefusal = null;
    state.recoveryPending = null;
    state.turnAbort?.abort();
    for (const [permissionId, pending] of state.permissions) {
      pending.resolve({ outcome: { outcome: 'cancelled' } });
      try { addEvent(id, 'permission_result', { permissionId, cancelled: true }); } catch { /* session deleted */ }
    }
    if (state.permissions.size) clearSessionAwaitingPermission(id);
    state.permissions.clear();
  }
  await agents.cancelSession(id).catch(error => {
    if (!state?.turnActive) throw error;
  });
}

function clearPendingPermissions(id: string): void {
  const state = states.get(id);
  if (!state) return;
  state.cancelled = true;
  state.turnAbort?.abort();
  for (const [permissionId, pending] of state.permissions) {
    pending.resolve({ outcome: { outcome: 'cancelled' } });
    try { addEvent(id, 'permission_result', { permissionId, cancelled: true }); } catch { /* session deleted */ }
  }
  if (state.permissions.size) clearSessionAwaitingPermission(id);
  state.permissions.clear();
}

export async function closeSession(id: string): Promise<void> {
  finishHostTurn(id);
  const state = states.get(id);
  if (state) state.turnCancelled = false;
  await agents.closeSession(id);
}

export function sessionLive(id: string): boolean {
  return agents.sessionLive(id);
}

export function sessionAvailability(id: string) {
  const session = getSession(id);
  const state = states.get(id);
  const booting = session.status === 'starting';
  const busy = booting || ['starting', 'thinking', 'waiting'].includes(session.status)
    || Boolean(state?.turnActive) || agents.sessionTurnActive(id);
  const capabilities = session.metadata.agentCapabilities as { loadSession?: boolean } | undefined;
  const resumable = agents.sessionLive(id) || !session.acp_session_id || !!capabilities?.loadSession;
  return { busy, resumable, available: !busy, booting };
}

/** Whether a prompt turn is actually running in the live ACP process (not merely a waiting chat status). */
export function sessionTurnActive(id: string): boolean {
  return Boolean(states.get(id)?.turnActive) || agents.sessionTurnActive(id);
}

/**
 * Resolves when the chat has no running turn. A queued next prompt keeps it
 * waiting only while the runtime will actually dispatch it (a ready live
 * session); queued prompts of a waiting/error session stay untouched.
 */
export async function waitForSessionTurnEnd(id: string): Promise<void> {
  while (turnPending(id)) {
    await new Promise<void>(resolve => {
      let settled = false;
      const finish = () => {
        if (settled) return;
        settled = true;
        sessionSignals.off('turn_idle', done);
        sessionSignals.off('error-state', done);
        sessionSignals.off('turn_end', done);
        clearTimeout(timer);
        resolve();
      };
      const done = (sessionId: string) => { if (sessionId === id) finish(); };
      const timer = setTimeout(finish, 50);
      timer.unref?.();
      sessionSignals.on('turn_idle', done);
      sessionSignals.on('error-state', done);
      sessionSignals.on('turn_end', done);
      if (!turnPending(id)) finish();
    });
    await new Promise<void>(resolve => setImmediate(resolve));
  }
}

function reconcileSessionState(id: string): void {
  const state = states.get(id);
  if (!state) return;
  try {
    const session = getSession(id);
    if (session.status === 'error' && (state.permissions.size > 0 || state.turnActive)) {
      finishHostTurn(id);
    }
  } catch {
    states.delete(id);
  }
}

export function snapshot(id: string) {
  reconcileSessionState(id);
  const session = getSession(id);
  const state = states.get(id);
  const permissions = state ? [...state.permissions].map(([permissionId, p]) => ({ permissionId, ...p.request })) : [];
  return {
    session,
    commands: sessionCommands(session),
    queue: agents.queuedPrompts(id),
    streaming: agents.sessionStreaming(id),
    permissions,
  };
}

export function cachedAgentOptions(agentId: string): ReturnType<typeof agents.cachedAgentOptions> {
  return agents.cachedAgentOptions(agentId);
}

export async function agentOptions(agentId: string, refresh = false) {
  return agents.probeAgentOptions(agentId, refresh, APP_VERSION);
}

export function conversationLost(error: unknown): boolean {
  if ((error as { code?: number })?.code === -32002) return true;
  const data = error && typeof error === 'object' ? (error as { data?: unknown }).data : undefined;
  return /resource not found|no rollout found|session not found/i.test(String(error) + ' ' + (typeof data === 'string' ? data : JSON.stringify(data ?? '')));
}

export { isBypassMode };
