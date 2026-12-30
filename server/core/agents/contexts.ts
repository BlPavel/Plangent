/**
 * Node.js chat contexts and the public chat facade over `NativeChat`.
 *
 * Each context key owns the declarative `ChatProfile` and dynamic turn
 * preparation for one isolated role. All turn mechanics, permissions, queueing
 * and recovery live in the Level 2 `plangent-chat` crate; this module only
 * supplies role profiles, domain briefings, workspace context and the
 * JavaScript event/signal fan-out shared with existing consumers.
 */
import path from 'node:path';
import { EventEmitter } from 'node:events';
import type { AgentSession, PermissionPolicy } from '../../models';
import type { McpServer, ToolCallUpdate } from '../../models/acp';
import { APP_VERSION, broadcast } from '../shared';
import { cleanupRestrictionChatDirectory, getAgent } from '../settings';
import { getProject, groupMembers, readOnlyRoots } from '../projects';
import * as chatAdapter from '../../infrastructure/chat/adapter';
import * as assistantAdapter from '../../infrastructure/assistant/adapter';
import * as agentsAdapter from '../../infrastructure/agents/adapter';
import type {
  ChatConfigureOptions,
  ChatContextBridge,
  ChatProfileWire,
  ChatSnapshot,
  CommandExecutionContextWire,
  DynamicTurnContextWire,
  FolderScopeWire,
  NativeChatEvent,
  PendingPermission,
  SessionAvailability,
  SessionCommandResult,
  TurnContextRequestWire,
} from '../../infrastructure/chat/adapter';

// ---------------------------------------------------------------------------
// Idle policy helpers (formerly sessions/idle-policy.ts)

export const COMPLETED_WORK_IDLE_MS = 60_000;
export const CHAT_IDLE_MS = 5 * 60_000;
const shortLivedRoles = new Set<AgentSession['role']>(['executor', 'task-reviewer', 'plan-reviewer', 'queue-orchestrator', 'feedback-extractor']);

export interface SessionIdlePolicyPayload {
  idle_timeout_ms: number;
  work_finished_idle_timeout_ms: number;
}

export function sessionIdlePolicy(session: Pick<AgentSession, 'role'>): SessionIdlePolicyPayload {
  return {
    idle_timeout_ms: CHAT_IDLE_MS,
    work_finished_idle_timeout_ms: shortLivedRoles.has(session.role) ? COMPLETED_WORK_IDLE_MS : CHAT_IDLE_MS,
  };
}

export function idleTimeout(session: Pick<AgentSession, 'role' | 'metadata'>): number {
  return shortLivedRoles.has(session.role) && typeof session.metadata.workFinishedAt === 'number'
    ? COMPLETED_WORK_IDLE_MS : CHAT_IDLE_MS;
}

export function idleDeadline(session: Pick<AgentSession, 'role' | 'metadata'>, idleSince: number): number {
  const finished = typeof session.metadata.workFinishedAt === 'number' ? session.metadata.workFinishedAt : 0;
  return Math.max(idleSince, finished) + idleTimeout(session);
}

// ---------------------------------------------------------------------------
// Interview focus and declarative commands

/** Interview focus and save tool of the session's role; throws when unavailable. */
export function interviewFocus(session: Pick<AgentSession, 'role' | 'metadata'>): { section: string; focus: string; read: string; save: string } {
  if (session.role === 'analyst') return { section: 'analysis', focus: 'Requirements, goals, scope, constraints and unknowns.', read: 'get_analysis', save: 'save_section' };
  if (session.role === 'planner') return { section: 'plan', focus: 'Implementation alternatives, dependencies, executable order and completion checks.', read: 'get_plan', save: 'submit_plan' };
  if (session.role === 'material-author' && session.metadata.material_type === 'architecture')
    return { section: 'architecture', focus: 'Architecture decisions and tradeoffs: responsibility, boundaries, interactions, state ownership, contracts, failures and concurrency where relevant.', read: 'get_material', save: 'submit_material' };
  if (session.role === 'material-author' && session.metadata.material_type === 'qa')
    return { section: 'qa', focus: 'Observable behaviour, acceptance criteria, boundaries, errors and ambiguities. Keep expected results separate from verification methods; never invent requirements.', read: 'get_material', save: 'submit_material' };
  throw new Error('Interview is not available for this session');
}

const INTERVIEW_SPEC = {
  name: 'interview',
  description: 'Уточнить решения небольшими раундами вопросов',
  prompt_template: 'The developer enabled Plangent interview mode. Call get_interview_guide and follow it.',
  allow_agent_namespace_bypass: true,
};

// ---------------------------------------------------------------------------
// Context keys and profiles

export const CHAT_CONTEXT_KEYS = [
  'chat',
  'branch-review',
  'mr-private',
  'analyst',
  'planner',
  'material-author',
  'librarian',
  'restriction-librarian',
  'code-fixer',
  'executor',
  'queue-orchestrator',
  'iterative-orchestrator',
  'iterative-executor',
  'iterative-consolidator',
  'feedback-extractor',
  'feedback-analyzer',
  'errand',
  'task-chat',
  'task-reviewer',
  'plan-reviewer',
  'committer',
  'conflict-resolver',
] as const;

export type ChatContextKey = typeof CHAT_CONTEXT_KEYS[number];

/** Deterministic context key of a stored session (including legacy sessions). */
export function resolveContextKey(session: Pick<AgentSession, 'role' | 'metadata'>): string {
  const metadata = session.metadata ?? {};
  const declared = metadata.context_key;
  if (typeof declared === 'string' && declared.trim()) return declared.trim();
  if (session.role === 'librarian' && metadata.library_section === 'restrictions') return 'restriction-librarian';
  const branchReview = metadata.branch_review;
  const hasBranchReview = typeof branchReview === 'string'
    ? branchReview.trim().length > 0
    : branchReview === true;
  if (session.role === 'chat' && hasBranchReview) return 'branch-review';
  if (session.role === 'chat' && metadata.mr_private === true) return 'mr-private';
  return session.role;
}

type SessionTool = 'run_command' | 'git_action';

let sessionToolAvailability: ((session: AgentSession, tool: SessionTool) => boolean) | undefined;

function toolAvailable(session: AgentSession, tool: SessionTool): boolean {
  try {
    return sessionToolAvailability?.(session, tool) ?? false;
  } catch {
    return false;
  }
}

/** Replaces the role tool matrix, supplied by the MCP server composition. */
export function configureSessionToolAvailability(available: (session: AgentSession, tool: SessionTool) => boolean): void {
  sessionToolAvailability = available;
}

let applicationToolCall: (toolCall: Pick<ToolCallUpdate, 'title' | 'kind' | 'rawInput'>) => boolean = () => false;
let applicationToolName: (name: string) => boolean = () => false;

/** Installs the Plangent MCP tool recognizer used by policy and recovery. */
export function configureApplicationTools(
  recognize: (toolCall: Pick<ToolCallUpdate, 'title' | 'kind' | 'rawInput'>) => boolean,
  recognizeName?: (name: string) => boolean,
): void {
  applicationToolCall = recognize;
  if (recognizeName) applicationToolName = recognizeName;
}

function isPlangentMcpName(name: string): boolean {
  return /^mcp[_.]+plangent[_.]/i.test(name);
}

function isApplicationTool(toolName: string, toolCall: unknown): boolean {
  if (!toolCall || typeof toolCall !== 'object') {
    return (!!toolName && applicationToolName(toolName)) || isPlangentMcpName(toolName);
  }
  if (isPlangentMcpName(toolName)) return true;
  return applicationToolCall(toolCall as Pick<ToolCallUpdate, 'title' | 'kind' | 'rawInput'>);
}

const FIXED_READ_ONLY_KEYS = new Set<string>([
  'branch-review', 'mr-private', 'analyst', 'planner', 'material-author', 'librarian', 'restriction-librarian',
  'feedback-extractor', 'feedback-analyzer', 'task-reviewer', 'plan-reviewer', 'committer',
]);

const NEVER_DISCUSS_KEYS = new Set<string>([
  'planner', 'librarian', 'restriction-librarian', 'feedback-extractor', 'feedback-analyzer', 'committer',
]);

const INTERVIEW_KEYS = new Set<string>(['analyst', 'planner', 'material-author']);

function profileFor(key: ChatContextKey, session: AgentSession): ChatProfileWire {
  if ((key as string) === 'assistant') {
    return {
      policy_mode: 'fixed_read_only',
      discussion_mode: 'never',
      ignore_readonly_preferred_mode: false,
      auto_title: true,
      allow_agent_switch: true,
      allow_git_for_turn: false,
      allow_shell_commands: false,
      file_access: 'all_projects_read_only',
      write_scope: 'standard',
      require_verified_fs_interception: true,
      idle_policy: sessionIdlePolicy(session),
      turn_end: { status: 'ready', reason: '', readonly_reason: 'Обсуждение завершено' },
      recover_unexplained_routing: false,
      slash_commands: [],
      guidance: {
        include_command_guidance: true,
        include_git_guidance: false,
        include_mcp_guidance: true,
        include_file_link_guidance: true,
      },
      has_run_command_tool: false,
      has_git_action_tool: false,
    };
  }
  const metadata = session.metadata ?? {};
  const globalRestriction = key === 'restriction-librarian' && metadata.library_scope === 'global';
  const fixedReadOnly = FIXED_READ_ONLY_KEYS.has(key);
  const hasRunCommand = key === 'restriction-librarian' || key === 'librarian'
    ? false
    : !globalRestriction && toolAvailable(session, 'run_command');
  const hasGitAction = !globalRestriction && toolAvailable(session, 'git_action');
  const slashCommands = INTERVIEW_KEYS.has(key) ? [INTERVIEW_SPEC] : [];
  const policyMode: ChatProfileWire['policy_mode'] = fixedReadOnly
    ? 'fixed_read_only'
    : { configurable: { default_policy: 'ask' } };
  const idlePolicy = sessionIdlePolicy(session);
  const executor = key === 'executor';
  return {
    policy_mode: policyMode,
    discussion_mode: NEVER_DISCUSS_KEYS.has(key) ? 'never' : 'when_read_only',
    ignore_readonly_preferred_mode: key === 'code-fixer',
    auto_title: key === 'chat' && !session.task_id && !metadata.mr_private,
    allow_agent_switch: key === 'chat' || key === 'errand' || key === 'queue-orchestrator',
    allow_git_for_turn: key === 'chat' || key === 'errand' || key === 'task-chat',
    allow_shell_commands: ['chat', 'errand', 'task-chat', 'executor', 'code-fixer'].includes(key),
    file_access: globalRestriction ? 'none' : 'workspace',
    write_scope: key === 'code-fixer'
      ? 'root_only'
      : key === 'conflict-resolver' ? 'root_only_no_delete_move' : 'standard',
    require_verified_fs_interception: false,
    idle_policy: idlePolicy,
    turn_end: executor
      ? { status: 'waiting', reason: 'Агент остановился без отчёта', readonly_reason: 'Обсуждение завершено' }
      : { status: 'ready', reason: '', readonly_reason: '' },
    recover_unexplained_routing: key === 'code-fixer' || key === 'executor' || key === 'errand',
    slash_commands: slashCommands,
    guidance: globalRestriction
      ? {
          include_command_guidance: false,
          include_git_guidance: false,
          include_mcp_guidance: false,
          include_file_link_guidance: false,
        }
      : {
          include_command_guidance: true,
          include_git_guidance: true,
          include_mcp_guidance: true,
          include_file_link_guidance: true,
        },
    has_run_command_tool: hasRunCommand,
    has_git_action_tool: hasGitAction,
  };
}

/** Current declarative profile of a session (used by transport checks). */
export function chatProfileForSession(session: AgentSession): ChatProfileWire {
  const key = resolveContextKey(session) as ChatContextKey;
  return profileFor(key, session);
}

// ---------------------------------------------------------------------------
// Event fan-out, session signals and turn signals

export const sessionSignals = new EventEmitter();
const chatEventListeners = new Set<(event: NativeChatEvent) => void>();
const turnControllers = new Map<string, AbortController>();
const turnKeepAlives = new Map<string, ReturnType<typeof setInterval>>();

/** Keeps the Node event loop alive while a turn is in flight in Rust. */
function keepTurnAlive(id: string): void {
  if (turnKeepAlives.has(id)) return;
  const timer = setInterval(() => {
    if (!chatAdapter.turnActive(id)) {
      clearInterval(timer);
      turnKeepAlives.delete(id);
    }
  }, 25);
  turnKeepAlives.set(id, timer);
}

function clearTurnKeepAlive(id: string): void {
  const timer = turnKeepAlives.get(id);
  if (!timer) return;
  clearInterval(timer);
  turnKeepAlives.delete(id);
}

/** Subscribes to the outbound chat event stream (`core/feedback` uses it). */
export function subscribeChatEvents(listener: (event: NativeChatEvent) => void): () => void {
  chatEventListeners.add(listener);
  return () => { chatEventListeners.delete(listener); };
}

function notifyChatEventListeners(event: NativeChatEvent): void {
  for (const listener of [...chatEventListeners]) {
    try {
      listener(event);
    } catch (error) {
      console.error('[chat] event subscriber failed:', error);
    }
  }
}

function ensureTurnController(id: string): AbortController {
  let controller = turnControllers.get(id);
  if (!controller) {
    controller = new AbortController();
    turnControllers.set(id, controller);
  }
  return controller;
}

function abortTurnController(id: string): void {
  const controller = turnControllers.get(id);
  if (!controller) return;
  turnControllers.delete(id);
  if (!controller.signal.aborted) controller.abort();
}

function handleChatEvent(event: NativeChatEvent): void {
  switch (event.kind) {
    case 'session_event':
      broadcast({ type: 'agent_event', event: event.event });
      break;
    case 'session_updated':
      broadcast({ type: 'agent_session', session: event.session });
      break;
    case 'session_deleted':
      broadcast({
        type: 'agent_session_deleted',
        sessionId: event.session_id,
        taskId: event.task_id ?? undefined,
        projectId: event.project_id ?? undefined,
      });
      break;
    case 'stream_delta':
      broadcast({ type: 'agent_delta', sessionId: event.session_id, kind: event.stream_kind, text: event.text });
      break;
    case 'queue_changed':
      broadcast({ type: 'agent_queue', sessionId: event.session_id });
      break;
    case 'thinking':
      sessionSignals.emit('thinking', event.session_id);
      notifyChatEventListeners(event);
      break;
    case 'turn_started':
      ensureTurnController(event.session_id);
      sessionSignals.emit('turn_start', event.session_id, event.text);
      break;
    case 'developer_message':
      notifyChatEventListeners(event);
      break;
    case 'turn_ended':
      clearTurnKeepAlive(event.session_id);
      abortTurnController(event.session_id);
      sessionSignals.emit('turn_end', event.session_id);
      break;
    case 'turn_idle':
      clearTurnKeepAlive(event.session_id);
      abortTurnController(event.session_id);
      sessionSignals.emit('turn_idle', event.session_id);
      break;
    case 'error_state':
      clearTurnKeepAlive(event.session_id);
      abortTurnController(event.session_id);
      sessionSignals.emit('error-state', event.session_id, event.reason);
      break;
  }
}

// ---------------------------------------------------------------------------
// Domain dependencies injected from the composition root

export interface AgentContextDependencies {
  workspaces: {
    rootForSession(session: AgentSession): Promise<string>;
    writableRootsForSession(session: AgentSession): Promise<string[]>;
    assertTaskWorkspaceReady(taskId: string): void;
    ensureWorkspaceSetup(taskId: string): Promise<void>;
    envForSession(session: AgentSession): Record<string, string>;
    upstreamWorkspaceRoots?(taskId: string): string[];
  };
}

export type ChatTurnHandler = (
  session: AgentSession,
  request: TurnContextRequestWire,
) => Promise<DynamicTurnContextWire>;

export type ChatCommandHandler = (
  session: AgentSession,
) => Promise<CommandExecutionContextWire>;

export interface ChatContextHandlers {
  profile?: (session: AgentSession) => ChatProfileWire;
  prepareTurn?: ChatTurnHandler;
  prepareCommand?: ChatCommandHandler;
}

const contextHandlers = new Map<string, ChatContextHandlers>();

/** Registers domain-owned turn and command handlers for one context key. */
export function registerChatContext(key: string, handlers: ChatContextHandlers): void {
  contextHandlers.set(key, handlers);
}

let dependencies: AgentContextDependencies | undefined;
let mcpConfig: (session: AgentSession, http: boolean) => McpServer[] = () => [];
let contextsRegistered = false;

function currentHookUrl(): string {
  return `${process.env.PLANGENT_URL ?? 'http://127.0.0.1:3001'}/mcp/native-tool`;
}

function ensureBridgeConfigured(): void {
  const options: ChatConfigureOptions = {
    onChatEvent: handleChatEvent,
    isApplicationTool,
    resolveContextKey: session => resolveContextKey(session),
    clientVersion: APP_VERSION,
    nativeToolHookUrl: currentHookUrl(),
  };
  chatAdapter.configure(options);
}

function syncRuntimeConfig(): void {
  chatAdapter.syncRuntimeConfig(APP_VERSION, currentHookUrl());
}

function hookScriptPath(): string {
  const resources = (process as NodeJS.Process & { resourcesPath?: string }).resourcesPath;
  const hookFile = 'codex-restriction-hook.cjs';
  return resources && __dirname.includes('app.asar')
    ? path.join(resources, hookFile)
    : path.join(__dirname, '../../api/mcp', hookFile);
}

function nativeToolHookCommand(): string {
  return `node "${hookScriptPath().replaceAll('\\', '/')}"`;
}

/** Configures the MCP server factory and native-tool hook command. */
export function configureSessionHost(config: { mcp?: typeof mcpConfig } = {}): void {
  if (config.mcp) mcpConfig = config.mcp;
  process.env.PLANGENT_NATIVE_TOOL_HOOK_COMMAND = nativeToolHookCommand();
  assistantAdapter.configure({ mcpConfig: (session, http) => mcpConfig(session, http) });
  if (!contextsRegistered && dependencies) {
    ensureBridgeConfigured();
    registerContexts();
  }
}

// ---------------------------------------------------------------------------
// Dynamic turn context preparation

async function readOnlyRootsForSession(session: AgentSession): Promise<string[]> {
  const roots = [...readOnlyRoots()];
  const project = session.project_id ? getProject(session.project_id) : null;
  if (project?.kind === 'group') {
    for (const member of groupMembers(project.id)) {
      if (member.repo_path && !roots.includes(member.repo_path)) roots.push(member.repo_path);
    }
  }
  const declared = session.metadata?.read_only_roots;
  if (Array.isArray(declared)) {
    for (const root of declared) {
      if (typeof root === 'string' && root.trim() && !roots.includes(root)) roots.push(root);
    }
  }
  if (session.task_id) {
    try {
      for (const root of dependencies?.workspaces.upstreamWorkspaceRoots?.(session.task_id) ?? []) {
        if (root && !roots.includes(root)) roots.push(root);
      }
    } catch { /* task or repository is unavailable */ }
  }
  return roots;
}

function declaredFolderScope(session: AgentSession): FolderScopeWire | undefined {
  const declared = session.metadata?.folder_scope;
  if (!declared || typeof declared !== 'object' || Array.isArray(declared)) return undefined;
  const scope = declared as Partial<FolderScopeWire> & {
    readOnly?: unknown;
    restrictWrites?: boolean;
    restrictReads?: boolean;
  };
  if (typeof scope.root !== 'string' || !scope.root.trim()
    || !Array.isArray(scope.writable) || !scope.writable.every(entry => typeof entry === 'string')) {
    return undefined;
  }
  return {
    root: scope.root,
    writable: scope.writable,
    read_only: Array.isArray(scope.read_only)
      ? scope.read_only.filter((entry): entry is string => typeof entry === 'string')
      : Array.isArray(scope.readOnly)
        ? scope.readOnly.filter((entry): entry is string => typeof entry === 'string')
        : [],
    restrict_writes: scope.restrict_writes === true || scope.restrictWrites === true,
    restrict_reads: scope.restrict_reads === true || scope.restrictReads === true,
  };
}

async function sessionScope(session: AgentSession, sessionRoot?: string): Promise<FolderScopeWire | undefined> {
  const declared = declaredFolderScope(session);
  if (declared) return declared;
  if (!dependencies) throw new Error('Agent context dependencies are not configured');
  const project = session.project_id ? getProject(session.project_id) : null;
  if (!project) return undefined;
  const root = sessionRoot ?? await dependencies.workspaces.rootForSession(session);
  const writable = await dependencies.workspaces.writableRootsForSession(session);
  const readOnly = await readOnlyRootsForSession(session);
  return {
    root,
    writable,
    read_only: readOnly,
    restrict_writes: root !== project.repo_path,
    restrict_reads: false,
  };
}

function stringEnvironment(...layers: (Record<string, unknown> | undefined)[]): Record<string, string> {
  const result: Record<string, string> = {};
  for (const layer of layers) {
    if (!layer) continue;
    for (const [key, value] of Object.entries(layer)) {
      if (typeof value === 'string') result[key] = value;
    }
  }
  return result;
}

export interface BaseTurnContextOptions {
  cwd?: string;
  extraEnv?: Record<string, string>;
  noScope?: boolean;
}

/** Neutral turn base shared by domain-owned handlers: workspace, environment, MCP and scope only. */
export async function prepareBaseTurnContext(
  session: AgentSession,
  request: TurnContextRequestWire,
  options: BaseTurnContextOptions = {},
): Promise<DynamicTurnContextWire> {
  if (!dependencies) throw new Error('Agent context dependencies are not configured');
  const agent = getAgent(session.agent_id);
  const project = session.project_id ? getProject(session.project_id) : null;
  if (!agent || !project) throw new Error('Агент или проект не найден');
  if (session.task_id && !session.metadata.mr_private && !chatAdapter.isLive(session.id)) {
    dependencies.workspaces.assertTaskWorkspaceReady(session.task_id);
  }
  const cwd = options.cwd ?? await dependencies.workspaces.rootForSession(session);
  const extraEnv = options.extraEnv ?? stringEnvironment(
    project.config?.extra_env as Record<string, unknown> | undefined,
    dependencies.workspaces.envForSession(session),
  );
  const mcpServers = mcpConfig(session, request.mcp_http) ?? [];
  const scope = options.noScope ? undefined : await sessionScope(session, cwd);
  if (request.for_boot) {
    return {
      cwd,
      writable_roots: scope?.writable ?? [],
      extra_read_only_roots: scope?.read_only ?? [],
      folder_scope_override: scope ?? null,
      extra_env: extraEnv,
      mcp_servers: mcpServers,
      system_blocks: [],
      reference_query_text: null,
      marks_briefed: false,
    };
  }
  return {
    cwd,
    writable_roots: scope?.writable ?? [],
    extra_read_only_roots: scope?.read_only ?? [],
    folder_scope_override: scope ?? null,
    extra_env: extraEnv,
    mcp_servers: mcpServers,
    system_blocks: [],
    reference_query_text: request.prompt_text,
    marks_briefed: false,
  };
}

export function appendSystemBlock(context: DynamicTurnContextWire, text: string): DynamicTurnContextWire {
  if (text) context.system_blocks.push({ type: 'text', text });
  return context;
}

/** Applies the session briefing (preferred domain text or metadata fallback) as the first block. */
export function withSessionBriefing(
  context: DynamicTurnContextWire,
  session: AgentSession,
  request: TurnContextRequestWire,
  preferredBriefing = '',
): DynamicTurnContextWire {
  const briefing = preferredBriefing || (typeof session.metadata.briefing === 'string' ? session.metadata.briefing : '');
  const needed = Boolean(briefing && (!request.briefed || request.needs_context));
  if (needed) context.system_blocks.unshift({ type: 'text', text: briefing });
  context.marks_briefed = Boolean(briefing) && needed;
  return context;
}

export const chatContextHelpers = {
  prepareBaseTurnContext,
  appendSystemBlock,
  withSessionBriefing,
};

async function prepareNeutralTurnContext(
  session: AgentSession,
  request: TurnContextRequestWire,
): Promise<DynamicTurnContextWire> {
  const context = await prepareBaseTurnContext(session, request);
  if (request.for_boot) return context;
  return withSessionBriefing(context, session, request);
}

/** Neutral command context shared by all contexts unless an owner overrides it. */
export async function prepareCommandContext(session: AgentSession): Promise<CommandExecutionContextWire> {
  if (!dependencies) throw new Error('Agent context dependencies are not configured');
  if (session.task_id) await dependencies.workspaces.ensureWorkspaceSetup(session.task_id);
  const project = session.project_id ? getProject(session.project_id) : null;
  if (!project) throw new Error('Агент или проект не найден');
  const root = await dependencies.workspaces.rootForSession(session);
  const writable = await dependencies.workspaces.writableRootsForSession(session);
  const readOnly = await readOnlyRootsForSession(session);
  const extraEnv = stringEnvironment(project.config?.extra_env as Record<string, unknown> | undefined, dependencies.workspaces.envForSession(session));
  return {
    root,
    writable_roots: writable,
    extra_read_only_roots: readOnly,
    extra_env: extraEnv,
  };
}

function contextFor(key: ChatContextKey): ChatContextBridge {
  return {
    resolveProfile: session => contextHandlers.get(key)?.profile?.(session) ?? profileFor(key, session),
    prepareTurn: (session, request) => {
      const handler = contextHandlers.get(key)?.prepareTurn;
      return handler ? handler(session, request) : prepareNeutralTurnContext(session, request);
    },
    prepareCommand: session => {
      const handler = contextHandlers.get(key)?.prepareCommand;
      return handler ? handler(session) : prepareCommandContext(session);
    },
  };
}

function registerContexts(): void {
  if (contextsRegistered) return;
  for (const key of CHAT_CONTEXT_KEYS) {
    chatAdapter.registerContext(key, contextFor(key));
  }
  contextsRegistered = true;
}

/** Stores composition-root dependencies and registers all Node contexts. */
export function configureAgentContexts(agentDependencies: AgentContextDependencies): void {
  dependencies = agentDependencies;
  ensureBridgeConfigured();
  registerContexts();
}

// ---------------------------------------------------------------------------
// Chat facade (formerly sessions/host.ts)

export interface SendPromptOptions {
  fromDeveloper?: boolean;
}

function wantsDeveloperCapture(options: SendPromptOptions | boolean | undefined): boolean {
  return typeof options === 'boolean' ? options : options?.fromDeveloper === true;
}

export async function startSession(id: string): Promise<{ process: { pid: number } }> {
  syncRuntimeConfig();
  const info = await chatAdapter.startSession(id);
  return { process: { pid: info.pid } };
}

export async function enableExecution(id: string, policy: PermissionPolicy = 'allow-all'): Promise<void> {
  syncRuntimeConfig();
  await chatAdapter.enableExecution(id, policy);
}

function maxUserEventSeq(id: string): number {
  try {
    return agentsAdapter.history(id)
      .filter(event => event.type === 'user')
      .reduce((max, event) => Math.max(max, event.seq), 0);
  } catch {
    return 0;
  }
}

export async function sendPrompt(
  id: string,
  content: unknown[],
  gitForTurn = false,
  options: SendPromptOptions | boolean = {},
): Promise<void> {
  await startSession(id);
  const activeBefore = chatAdapter.turnActive(id);
  const userSeqBefore = activeBefore ? 0 : maxUserEventSeq(id);
  await chatAdapter.sendPrompt(id, content, {
    gitForTurn,
    fromDeveloper: wantsDeveloperCapture(options),
  });
  if (chatAdapter.turnActive(id)) keepTurnAlive(id);
  if (activeBefore) return;
  // Preserve the synchronous postcondition of the former host: an awaited
  // prompt has persisted its user event (or already ended with an error).
  const deadline = Date.now() + 5000;
  while (Date.now() < deadline
    && chatAdapter.turnActive(id)
    && maxUserEventSeq(id) <= userSeqBefore) {
    await new Promise(resolve => setTimeout(resolve, 2));
  }
}

export async function shutdownSessions(): Promise<void> {
  for (const id of [...turnKeepAlives.keys()]) clearTurnKeepAlive(id);
  for (const id of [...turnControllers.keys()]) abortTurnController(id);
  await chatAdapter.shutdown().catch(() => {});
  turnControllers.clear();
  await cleanupRestrictionChatDirectory();
}

export function stopIdleSessions(now = Date.now()): void {
  void chatAdapter.stopIdleSessions(now).catch(() => {});
}

export function captureTurn(id: string): AbortSignal {
  if (!chatAdapter.turnActive(id)) throw new Error('The turn has ended');
  const existing = turnControllers.get(id);
  if (existing?.signal.aborted) throw new Error('The turn has ended');
  return ensureTurnController(id).signal;
}

export function captureGitTurn(id: string): AbortSignal {
  if (!chatAdapter.turnActive(id)) throw new Error('Git turn ended');
  const existing = turnControllers.get(id);
  if (existing?.signal.aborted) throw new Error('Git turn ended');
  return ensureTurnController(id).signal;
}

export async function authorizeGitAction(id: string, title: string, expectedSignal: AbortSignal): Promise<AbortSignal | null> {
  if (!expectedSignal || expectedSignal.aborted) return null;
  const current = turnControllers.get(id)?.signal;
  if (!chatAdapter.turnActive(id) || !current || current !== expectedSignal) return null;
  const allowed = await chatAdapter.authorizeGitAction(id, title, expectedSignal);
  return allowed && !expectedSignal.aborted && chatAdapter.turnActive(id) && turnControllers.get(id)?.signal === expectedSignal
    ? expectedSignal
    : null;
}

export async function cancelSession(id: string): Promise<void> {
  const controller = turnControllers.get(id);
  if (controller && !controller.signal.aborted) controller.abort();
  await chatAdapter.cancelSession(id);
}

export async function closeSession(id: string): Promise<void> {
  await chatAdapter.closeSession(id);
  abortTurnController(id);
}

export function sessionLive(id: string): boolean {
  return chatAdapter.isLive(id);
}

export function sessionAvailability(id: string): SessionAvailability {
  return chatAdapter.availability(id);
}

export function sessionTurnActive(id: string): boolean {
  return chatAdapter.turnActive(id);
}

export async function waitForSessionTurnEnd(id: string): Promise<void> {
  await chatAdapter.waitForTurnEnd(id);
}

export function snapshot(id: string): ChatSnapshot {
  return chatAdapter.snapshot(id);
}

export function answerPermission(id: string, permissionId: string, optionId: string): void {
  chatAdapter.answerPermission(id, permissionId, optionId);
}

export function rejectedRestrictionRule(id: string, ruleId: string | undefined): string | undefined {
  if (!ruleId) return undefined;
  return chatAdapter.rejectedRestrictionRule(id, ruleId) ?? undefined;
}

export async function setModel(id: string, model: string): Promise<void> {
  await chatAdapter.setModel(id, model);
}

export async function setConfig(id: string, configId: string, value: string): Promise<void> {
  await chatAdapter.setConfig(id, configId, value);
}

export async function setMode(id: string, mode: string): Promise<void> {
  await chatAdapter.setMode(id, mode);
}

export async function switchAgent(id: string, agentId: string): Promise<void> {
  syncRuntimeConfig();
  await chatAdapter.switchAgent(id, agentId);
}

export function cachedAgentOptions(agentId: string): ReturnType<typeof agentsAdapter.cachedAgentOptions> {
  return agentsAdapter.cachedAgentOptions(agentId);
}

export async function agentOptions(agentId: string, refresh = false) {
  return agentsAdapter.probeAgentOptions(agentId, refresh, APP_VERSION);
}

export async function checkNativeTool(
  id: string,
  token: string | undefined,
  input: unknown,
  requestSignal?: AbortSignal,
) {
  if (!token) return null;
  return chatAdapter.checkNativeTool(id, token, input, requestSignal);
}

export async function checkNativeToolByRequest(
  token: string | undefined,
  input: unknown,
  requestSignal?: AbortSignal,
) {
  if (!token) return null;
  return chatAdapter.checkNativeToolByRequest(token, input, requestSignal);
}

export const checkCodexNativeTool = checkNativeTool;

export function conversationLost(error: unknown): boolean {
  if ((error as { code?: number })?.code === -32002) return true;
  const data = error && typeof error === 'object' ? (error as { data?: unknown }).data : undefined;
  return /resource not found|no rollout found|session not found/i.test(String(error) + ' ' + (typeof data === 'string' ? data : JSON.stringify(data ?? '')));
}

export async function runSessionCommand(session: AgentSession, args: Record<string, unknown>, requestSignal?: AbortSignal): Promise<SessionCommandResult> {
  const command = String(args.command ?? '').trim();
  if (!command) throw new Error('Invalid command');
  const seconds = args.timeout_seconds === undefined ? 1200 : Number(args.timeout_seconds);
  if (!Number.isFinite(seconds) || seconds < 1) throw new Error('Invalid timeout_seconds');
  if (seconds > 3600) throw new Error('timeout_seconds must be at most 3600');
  return chatAdapter.runSessionCommand(session.id, {
    command,
    cwd: typeof args.cwd === 'string' && args.cwd.trim() ? args.cwd : null,
    heavy: args.heavy !== false,
    timeout_seconds: seconds,
  }, requestSignal);
}

export function readSessionCommandOutput(session: AgentSession, args: Record<string, unknown>): { totalLines: number; text: string } {
  const number = (value: unknown) => value === undefined ? undefined : Number(value);
  const from = number(args.from), count = number(args.count);
  if ([from, count].some(value => value !== undefined && (!Number.isInteger(value) || value < 1))) {
    throw new Error('from and count must be positive integers');
  }
  return chatAdapter.readSessionCommandOutput(session.id, {
    commandId: String(args.commandId),
    grep: typeof args.grep === 'string' && args.grep ? args.grep : undefined,
    from,
    count,
  });
}

export function publishSession(session: AgentSession): void {
  broadcast({ type: 'agent_session', session });
}

export type { PendingPermission };

// Ensure the Node context registry exists before a runtime is opened by code
// paths that only use the session storage facade (for example catalog tests).
ensureBridgeConfigured();
registerContexts();
