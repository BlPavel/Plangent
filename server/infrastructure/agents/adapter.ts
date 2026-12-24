/**
 * Connection of the native agents addon to the Node server.
 *
 * `NativeAgents` owns the `plangent-agents` facade: session storage, ACP
 * transport and adapter pool, proxy gateway, CLI management and subscription
 * limits. This adapter is the only caller of that class. It converts the JSON
 * wire contract and restores the public error classes existing callers handle:
 * `DomainError` for conflict/cancelled runtime decisions, `AgentCliMissingError`
 * with its installation offer and `SecretVaultError` for an unavailable vault.
 */
import path from 'node:path';
import type {
  AgentCliStatus,
  AgentLimits,
  AgentProxyCheck,
  AgentSession,
  RawConfigOption,
  SessionEvent,
} from '@contracts';

export interface AgentUpdateResult {
  cli: { ok: true; output: string } | { ok: false; error: string } | null;
  adapter: { ok: true; package: string; from: string; to: string } | { ok: false; package: string; error: string } | null;
}
import { DomainError } from '../../models/domain-error';
import { DATA_DIR } from '../paths';
import { SecretVaultError } from '../secrets';
import { ensureNativeRuntime } from '../native/runtime';
import { loadNativeAddon } from '../native/addon';
import type {
  NativeAgentHostCallbacks,
  NativeAgents,
  NativeCallResult,
  NativeError,
} from '../native/addon';

export interface AgentInstallPlan {
  package: string;
  version: string;
  bin: string;
  command: string;
}

export class AgentCliMissingError extends Error {
  readonly code = 'agent_cli_missing';
  constructor(
    readonly command: string,
    readonly plan: AgentInstallPlan | null,
    message?: string,
  ) {
    super(message ?? (!plan && path.basename(command).replace(/\.(?:cmd|exe|bat)$/i, '').toLowerCase() === 'npx'
      ? 'Для запуска агента нужен Node.js/npm (npx). Установите Node.js и повторите.'
      : plan
        ? `CLI «${command}» не установлен. Установите: npm install -g ${plan.package}@${plan.version}`
        : `CLI «${command}» не установлен. Установите его вручную.`));
  }
  get install() {
    return this.plan ? { package: `${this.plan.package}@${this.plan.version}`, command: this.command, bin: this.plan.bin } : null;
  }
}

export interface QueuedPrompt {
  id: string;
  session_id: string;
  content: string;
}

export interface AgentAcpOptions {
  commands?: { name: string; description: string }[];
  configOptions?: RawConfigOption[] | null;
  modes?: { currentModeId?: string; availableModes: { id: string; name: string; description?: string | null }[] } | null;
  models?: unknown;
  agent?: { name?: string; title?: string | null; version?: string } | null;
  capabilities?: { loadSession: boolean; mcpHttp: boolean } | null;
  launch?: string;
  at: number;
}

export interface NativeToolOperation {
  label: 'shell' | 'read' | 'write' | 'search' | 'stdin';
  title: string;
  toolCall: Record<string, unknown>;
  redirectCommands: boolean;
}

export interface NativeToolDescriptor {
  toolName: string;
  toolCallId?: string;
  approvalIds: string[];
  cwd?: string;
  rawInput?: unknown;
  operations: NativeToolOperation[];
  error?: string;
}

export interface TurnOutcome {
  stop_reason?: string;
  stopReason?: string;
}

export interface SessionPatchInput extends Partial<Omit<AgentSession, 'id' | 'project_id' | 'created_at' | 'updated_at'>> {}

export interface HostCallbacks {
  onSessionEvent(payload: { sessionId: string; event: SessionEvent }): void;
  onSessionUpdated(payload: { session: AgentSession }): void;
  onTurnSignal(payload: { sessionId: string; signal: unknown }): void;
  onStreamDelta(payload: { sessionId: string; kind: string; text: string }): void;
  onQueueChanged(payload: { sessionId: string }): void;
  authorizePermission(payload: unknown): Promise<unknown>;
  authorizeFs(payload: unknown): Promise<unknown>;
  followUp(payload: unknown): Promise<unknown>;
  prepareQueuedPrompt(payload: { sessionId: string; content: string }): Promise<Record<string, unknown> | null>;
}

let instance: NativeAgents | undefined;

function native(): NativeAgents {
  instance ??= new (loadNativeAddon().NativeAgents)();
  return instance;
}

function agentsRuntime(): NativeAgents {
  ensureNativeRuntime();
  return native();
}

function payload(value: unknown): string {
  return JSON.stringify(value === undefined ? null : value);
}

function parseDetails(error: NativeError): Record<string, unknown> | undefined {
  if (!error.details) return undefined;
  try {
    const parsed = JSON.parse(error.details) as unknown;
    return parsed && typeof parsed === 'object' ? parsed as Record<string, unknown> : undefined;
  } catch {
    return undefined;
  }
}

function splitPackageSpec(spec: string): { package: string; version: string } {
  const index = spec.lastIndexOf('@');
  if (index <= 0) return { package: spec, version: 'latest' };
  return { package: spec.slice(0, index), version: spec.slice(index + 1) || 'latest' };
}

function restoreError(failure: NativeError | null | undefined): Error {
  const error: NativeError = failure ?? {
    code: 'internal',
    message: 'Agents operation failed',
    status: 500,
  };
  if (error.code === 'conflict') return new DomainError(error.message, error.status || 409);
  if (error.code === 'vault_unavailable') return new SecretVaultError();
  if (error.code === 'agent_cli_missing') {
    const details = parseDetails(error);
    const command = typeof details?.command === 'string' ? details.command : '';
    const install = details?.install && typeof details.install === 'object'
      ? details.install as Record<string, unknown>
      : null;
    const plan: AgentInstallPlan | null = install && typeof install.package === 'string'
      ? { ...splitPackageSpec(install.package), bin: String(install.bin ?? ''), command: String(install.command ?? command) }
      : null;
    return new AgentCliMissingError(command, plan, error.message);
  }
  return Object.assign(new Error(error.message), { code: error.code, status: error.status });
}

function decode<T>(result: NativeCallResult): T {
  if (!result.ok) throw restoreError(result.error);
  return (result.json ? JSON.parse(result.json) : null) as T;
}

// ---------------------------------------------------------------------------
// CLI path helpers (managed npm installs live under DATA_DIR/agent-cli)

const cliPrefix = path.resolve(DATA_DIR, 'agent-cli');

/** npm puts global binaries in `bin` on POSIX and directly in the prefix on Windows. */
export function cliBinDirs(platform: NodeJS.Platform, base = cliPrefix): string[] {
  return platform === 'win32' ? [base, path.join(base, 'bin')] : [path.join(base, 'bin')];
}

export function agentCliPath(current = ''): string {
  return [...new Set([...cliBinDirs(process.platform), ...current.split(path.delimiter).filter(Boolean)])].join(path.delimiter);
}

// ---------------------------------------------------------------------------
// Lifecycle and host callbacks

export function initSessions(): void {
  decode<null>(agentsRuntime().initSessions());
}

export function configureHostCallbacks(callbacks: HostCallbacks): void {
  const nativeCallbacks: NativeAgentHostCallbacks = {
    onSessionEvent: json => callbacks.onSessionEvent(JSON.parse(json)),
    onSessionUpdated: json => callbacks.onSessionUpdated(JSON.parse(json)),
    onTurnSignal: json => {
      callbacks.onTurnSignal(JSON.parse(json));
      return true;
    },
    onStreamDelta: json => callbacks.onStreamDelta(JSON.parse(json)),
    onQueueChanged: json => callbacks.onQueueChanged(JSON.parse(json)),
    authorizePermission: json => callbacks.authorizePermission(JSON.parse(json)).then(value => JSON.stringify(value)),
    authorizeFs: json => callbacks.authorizeFs(JSON.parse(json)).then(value => JSON.stringify(value)),
    followUp: json => callbacks.followUp(JSON.parse(json)).then(value => JSON.stringify(value)),
    prepareQueuedPrompt: json => callbacks.prepareQueuedPrompt(JSON.parse(json)).then(value => JSON.stringify(value)),
  };
  decode<null>(agentsRuntime().configureHostCallbacks(nativeCallbacks));
}

export async function shutdown(): Promise<void> {
  decode<null>(await native().shutdown());
}

// ---------------------------------------------------------------------------
// Session storage and prompt queue

function toSessionPatch(patch: SessionPatchInput): Record<string, unknown> {
  const result: Record<string, unknown> = {};
  for (const key of ['title', 'status', 'reason', 'agent_id', 'model', 'policy', 'metadata'] as const) {
    if (patch[key] !== undefined) result[key] = patch[key];
  }
  if (Object.prototype.hasOwnProperty.call(patch, 'acp_session_id')) {
    result.acp_session_id = patch.acp_session_id ?? '';
  }
  return result;
}

export function createSession(input: Record<string, unknown>): AgentSession {
  return decode<AgentSession>(agentsRuntime().createSession(payload(input)));
}

export function getSession(id: string): AgentSession {
  return decode<AgentSession>(agentsRuntime().getSession(id));
}

export function listSessions(projectId?: string): AgentSession[] {
  return decode<AgentSession[]>(agentsRuntime().listSessions(projectId ?? null));
}

export function listTaskSessions(projectId: string, taskId: string): AgentSession[] {
  return decode<AgentSession[]>(agentsRuntime().listTaskSessions(projectId, taskId));
}

export function updateSession(id: string, patch: SessionPatchInput, notify = true): AgentSession {
  return decode<AgentSession>(agentsRuntime().updateSession(id, payload(toSessionPatch(patch)), notify));
}

export async function deleteSession(id: string): Promise<void> {
  decode<null>(await agentsRuntime().deleteSession(id));
}

export function addEvent(sessionId: string, type: string, payloadValue: Record<string, unknown>): SessionEvent {
  return decode<SessionEvent>(agentsRuntime().addEvent(sessionId, type, payload(payloadValue)));
}

export function history(sessionId: string): SessionEvent[] {
  return decode<SessionEvent[]>(agentsRuntime().history(sessionId));
}

export function toolCallPayload(sessionId: string, toolCallId: string): Record<string, unknown> | undefined {
  return decode<Record<string, unknown> | null>(agentsRuntime().toolCallPayload(sessionId, toolCallId)) ?? undefined;
}

export function queuedPrompts(sessionId: string): QueuedPrompt[] {
  return decode<QueuedPrompt[]>(agentsRuntime().queuedPrompts(sessionId));
}

export function enqueuePrompt(sessionId: string, content: string): QueuedPrompt {
  return decode<QueuedPrompt>(agentsRuntime().enqueuePrompt(sessionId, content));
}

export function editQueuedPrompt(sessionId: string, promptId: string, content?: string): void {
  decode<null>(agentsRuntime().editQueuedPrompt(sessionId, promptId, content ?? null));
}

// ---------------------------------------------------------------------------
// Runtime turns, ACP and one-shot

export async function startSession(sessionId: string, context: Record<string, unknown>): Promise<{ pid: number; acpSessionId?: string | null }> {
  const raw = decode<{ pid: number; acp_session_id?: string | null }>(
    await agentsRuntime().startSession(sessionId, payload(context)),
  );
  return { pid: raw.pid, acpSessionId: raw.acp_session_id ?? null };
}

export async function runTurn(sessionId: string, context: Record<string, unknown>): Promise<TurnOutcome> {
  return decode<TurnOutcome>(await agentsRuntime().runTurn(sessionId, payload(context)));
}

export async function cancelSession(sessionId: string): Promise<void> {
  decode<null>(await agentsRuntime().cancelSession(sessionId));
}

export async function closeSession(sessionId: string): Promise<void> {
  decode<null>(await agentsRuntime().closeSession(sessionId));
}

export async function setModel(sessionId: string, model: string): Promise<void> {
  decode<null>(await agentsRuntime().setModel(sessionId, model));
}

export async function setMode(sessionId: string, mode: string): Promise<void> {
  decode<null>(await agentsRuntime().setMode(sessionId, mode));
}

export async function setConfig(sessionId: string, key: string, value: string): Promise<void> {
  decode<null>(await agentsRuntime().setConfig(sessionId, key, value));
}

export async function switchAgent(sessionId: string, agentId: string): Promise<AgentSession> {
  return decode<AgentSession>(await agentsRuntime().switchAgent(sessionId, agentId));
}

export function sessionTurnActive(sessionId: string): boolean {
  return agentsRuntime().sessionTurnActive(sessionId);
}

export function sessionStreaming(sessionId: string): { text: string; type: string } | null {
  return decode<{ text: string; type: string } | null>(agentsRuntime().sessionStreaming(sessionId));
}

export function sessionLive(sessionId: string): boolean {
  return agentsRuntime().sessionLive(sessionId);
}

export function resolveSessionByAcpId(acpSessionId: string): string | null {
  return agentsRuntime().resolveSessionByAcpId(acpSessionId);
}

function normalizeOptions(raw: Record<string, unknown> | null): AgentAcpOptions | null {
  if (!raw) return null;
  return {
    ...(raw.commands != null ? { commands: raw.commands as { name: string; description: string }[] } : {}),
    configOptions: (raw.config_options ?? null) as RawConfigOption[] | null,
    modes: (raw.modes ?? null) as AgentAcpOptions['modes'],
    models: (raw.models ?? null) as unknown,
    agent: (raw.agent ?? null) as AgentAcpOptions['agent'],
    capabilities: (raw.capabilities ?? null) as AgentAcpOptions['capabilities'],
    ...(typeof raw.launch === 'string' ? { launch: raw.launch } : {}),
    at: Number(raw.at ?? 0),
  };
}

export function cachedAgentOptions(agentId: string): AgentAcpOptions | null {
  return normalizeOptions(decode<Record<string, unknown> | null>(agentsRuntime().cachedAgentOptions(agentId)));
}

export async function probeAgentOptions(agentId: string, refresh: boolean, clientVersion: string): Promise<AgentAcpOptions> {
  const raw = decode<Record<string, unknown>>(
    await agentsRuntime().probeAgentOptions(agentId, refresh, clientVersion),
  );
  return normalizeOptions(raw)!;
}

export async function runOneShot(request: Record<string, unknown>): Promise<string> {
  return decode<string>(await agentsRuntime().runOneShot(payload(request)));
}

export function describeNativeTool(harness: string, toolName: string, input: unknown): NativeToolDescriptor {
  return decode<NativeToolDescriptor>(agentsRuntime().describeNativeTool(harness, toolName, payload(input)));
}

// ---------------------------------------------------------------------------
// Agent Proxy gateway, CLI and subscription limits

export async function localProxyUrl(): Promise<string> {
  return decode<string>(await agentsRuntime().localProxyUrl());
}

export async function checkAgentProxy(): Promise<AgentProxyCheck> {
  return decode<AgentProxyCheck>(await agentsRuntime().checkAgentProxy());
}

export async function resolvedAgentEnv(agentId: string, extraEnv: Record<string, string> = {}): Promise<Record<string, string>> {
  return decode<Record<string, string>>(await agentsRuntime().resolvedAgentEnv(agentId, payload(extraEnv)));
}

export async function cliStatus(agentId: string): Promise<AgentCliStatus> {
  return decode<AgentCliStatus>(await agentsRuntime().cliStatus(agentId));
}

export async function installAgentCli(agentId: string): Promise<void> {
  decode<null>(await agentsRuntime().installAgentCli(agentId));
}

export async function updateAgentCli(agentId: string): Promise<AgentUpdateResult> {
  return decode<AgentUpdateResult>(await agentsRuntime().updateAgentCli(agentId));
}

export async function agentLimits(agentId: string, force: boolean, clientVersion: string): Promise<AgentLimits> {
  const raw = decode<{ agent_id: string; at: number; windows: AgentLimits['windows']; error?: string | null }>(
    await agentsRuntime().agentLimits(agentId, force, clientVersion),
  );
  return {
    agentId: raw.agent_id,
    at: raw.at,
    windows: raw.windows,
    ...(raw.error != null ? { error: raw.error } : {}),
  };
}

export function stopIdleSessions(nowMs?: number): Promise<void> {
  return agentsRuntime().stopIdleSessions(nowMs ?? null).then(result => decode<null>(result)).then(() => undefined);
}

export { restoreError as restoreAgentsError };
