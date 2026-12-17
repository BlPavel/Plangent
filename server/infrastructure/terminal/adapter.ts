/**
 * Connection of the native terminals module to the server.
 *
 * The addon exports one `Terminals` instance per process, so every consumer
 * shares the terminal registry. This adapter is the only owner of the WebSocket
 * binding: the native module publishes PTY events through a single receiver and
 * the adapter routes them to the sockets attached to each session.
 *
 * Requests and results are typed objects encoded as JSON; native failures are
 * restored as the server's `DomainError` with the same message and HTTP status.
 */
import { WebSocket } from 'ws';
import type { RunningTerminal, Terminal, TerminalShell } from '@contracts';
import { DomainError } from '../../models/domain-error';
import { loadNativeAddon } from '../native/addon';
import type { NativeCallResult, NativeError, NativeTerminalEvent, NativeTerminals } from '../native/addon';

// ---------------------------------------------------------------------------
// Native protocol types (camelCase JSON of the Rust contract)

export interface ChildProcessInfo {
  pid: number;
  name: string;
}

export interface CreateNativeTerminalRequest {
  projectId: string;
  workspaceId: string | null;
  cwd: string;
  shell?: string;
  command?: string;
  title?: string;
  env?: Record<string, string>;
}

export type WorkspaceFilter =
  | { kind: 'any' }
  | { kind: 'rootOnly' }
  | { kind: 'workspace'; id: string };

export interface TerminalListFilter {
  projectId?: string;
  workspace?: WorkspaceFilter;
}

interface NativeShellInfo {
  id: string;
  name: string;
  label: string;
  command: string;
  args: string[];
}

interface NativeTerminalInfo {
  id: string;
  projectId: string;
  workspaceId: string | null;
  title: string;
  shell: string;
  cwd: string;
  status: 'running' | 'exited';
  exitCode: number | null;
}

interface NativeTerminalSnapshot {
  buffer: string;
  exitCode: number | null;
  /** PTY start the snapshot was read from; `null` while a restart swaps PTYs. */
  instanceId: string | null;
  /** Sequence number of the last event already reflected in the snapshot. */
  lastSeq: number;
}

interface NativeRunningTerminalInfo {
  id: string;
  title: string;
  workspaceId: string | null;
  processes: ChildProcessInfo[];
}

// ---------------------------------------------------------------------------
// Results and errors

function toDomainError(error: NativeError | null | undefined): DomainError {
  const failure = error ?? {
    code: 'terminal_io',
    message: 'Terminal operation failed',
    status: 500,
  };
  return new DomainError(failure.message, failure.status);
}

function decode<T>(result: NativeCallResult): T {
  if (!result.ok) throw toDomainError(result.error);
  return (result.json ? JSON.parse(result.json) : null) as T;
}

/** `exitCode: null` from Rust is `undefined` in the client contract. */
function toTerminal(info: NativeTerminalInfo): Terminal {
  return {
    id: info.id,
    projectId: info.projectId,
    title: info.title,
    shell: info.shell,
    cwd: info.cwd,
    workspaceId: info.workspaceId,
    exitCode: info.exitCode ?? undefined,
    status: info.status,
  };
}

function toRunningTerminal(info: NativeRunningTerminalInfo): RunningTerminal {
  return {
    id: info.id,
    title: info.title,
    workspaceId: info.workspaceId,
    processes: info.processes.map(({ pid, name }) => ({ pid, name })),
  };
}

// ---------------------------------------------------------------------------
// Native instance and event routing

/** Sockets attached to each terminal session; owned by the Node.js adapter. */
const sockets = new Map<string, Set<WebSocket>>();

/**
 * What a socket already has: the PTY start it subscribed to and the last event
 * sequence the snapshot contained.
 *
 * The native event callback runs in a later event-loop turn than the snapshot,
 * so a chunk written to the buffer just before the snapshot can arrive as a
 * live event too. The sequence skips it. A restart starts a new PTY with a new
 * instance id; events of the previous start are dropped even if a client
 * reconnects before the old reader has finished.
 */
interface ClientState {
  instanceId: string | null;
  seq: number;
}

const clientState = new WeakMap<WebSocket, ClientState>();

function closeSockets(sessionId: string): void {
  const clients = sockets.get(sessionId);
  if (!clients) return;
  sockets.delete(sessionId);
  for (const ws of clients) ws.close();
  clients.clear();
}

function routeEvent(event: NativeTerminalEvent): void {
  const clients = sockets.get(event.sessionId);
  if (!clients?.size) return;
  const payload = JSON.stringify(event.kind === 'data'
    ? { type: 'data', data: event.data ?? '' }
    : { type: 'exit', exitCode: event.exitCode ?? 0 });
  for (const ws of clients) {
    if (ws.readyState !== WebSocket.OPEN) continue;
    const state = clientState.get(ws);
    if (!state || state.instanceId !== event.instanceId || event.seq <= state.seq) continue;
    state.seq = event.seq;
    ws.send(payload);
  }
}

let instance: NativeTerminals | undefined;

/** The single native `Terminals` instance of this process. */
function nativeTerminals(): NativeTerminals {
  instance ??= new (loadNativeAddon().Terminals)(routeEvent);
  return instance;
}

// ---------------------------------------------------------------------------
// Shells and terminals

export function listShells(): TerminalShell[] {
  return decode<NativeShellInfo[]>(nativeTerminals().listShells()).map(({ id, label }) => ({ id, label }));
}

function filterPayload(filter?: TerminalListFilter): Record<string, unknown> | undefined {
  if (!filter) return undefined;
  return {
    ...(filter.projectId !== undefined ? { projectId: filter.projectId } : {}),
    workspace: filter.workspace ?? { kind: 'any' },
  };
}

export function listTerminals(filter?: TerminalListFilter): Terminal[] {
  return decode<NativeTerminalInfo[]>(nativeTerminals().listTerminals(filterPayload(filter))).map(toTerminal);
}

export function getTerminal(id: string): Terminal | null {
  const info = decode<NativeTerminalInfo | null>(nativeTerminals().getTerminal(id));
  return info ? toTerminal(info) : null;
}

export function createTerminal(request: CreateNativeTerminalRequest): Terminal {
  return toTerminal(decode<NativeTerminalInfo>(nativeTerminals().createTerminal({
    projectId: request.projectId,
    workspaceId: request.workspaceId,
    cwd: request.cwd,
    ...(request.shell !== undefined ? { shell: request.shell } : {}),
    ...(request.command !== undefined ? { command: request.command } : {}),
    ...(request.title !== undefined ? { title: request.title } : {}),
    ...(request.env !== undefined ? { env: request.env } : {}),
  })));
}

export function renameTerminal(id: string, title: string): Terminal {
  return toTerminal(decode<NativeTerminalInfo>(nativeTerminals().renameTerminal(id, title)));
}

export function clearTerminalBuffer(id: string): Terminal {
  return toTerminal(decode<NativeTerminalInfo>(nativeTerminals().clearTerminalBuffer(id)));
}

export async function restartTerminal(id: string, env?: Record<string, string>): Promise<Terminal> {
  closeSockets(id);
  return toTerminal(decode<NativeTerminalInfo>(await nativeTerminals().restartTerminal(id, env ?? {})));
}

export async function closeTerminal(id: string): Promise<void> {
  closeSockets(id);
  decode(await nativeTerminals().closeTerminal(id));
}

export async function closeWorkspaceTerminals(workspaceId: string): Promise<void> {
  for (const terminal of listTerminals({ workspace: { kind: 'workspace', id: workspaceId } })) {
    closeSockets(terminal.id);
  }
  decode(await nativeTerminals().closeWorkspaceTerminals(workspaceId));
}

export async function shutdownTerminals(): Promise<void> {
  for (const sessionId of [...sockets.keys()]) closeSockets(sessionId);
  decode(await nativeTerminals().shutdownTerminals());
}

export async function runningTerminals(projectId: string): Promise<RunningTerminal[]> {
  return decode<NativeRunningTerminalInfo[]>(await nativeTerminals().runningInProject(projectId)).map(toRunningTerminal);
}

export async function viewingTerminalWarnings(projectId: string, workspaceId: string | null): Promise<RunningTerminal[]> {
  return decode<NativeRunningTerminalInfo[]>(
    await nativeTerminals().viewingWarnings(projectId, workspaceId ?? undefined),
  ).map(toRunningTerminal);
}

// ---------------------------------------------------------------------------
// WebSocket sessions

interface ClientMessage {
  type?: unknown;
  data?: unknown;
  cols?: unknown;
  rows?: unknown;
}

function handleMessage(sessionId: string, raw: Buffer): void {
  let message: ClientMessage;
  try {
    message = JSON.parse(raw.toString()) as ClientMessage;
  } catch {
    return;
  }
  try {
    if (message.type === 'input' && typeof message.data === 'string') {
      decode(nativeTerminals().writeTerminal(sessionId, message.data));
    } else if (message.type === 'resize' && typeof message.cols === 'number' && typeof message.rows === 'number') {
      decode(nativeTerminals().resizeTerminal(sessionId, message.cols, message.rows));
    }
  } catch {
    // A write to an already finished session is ignored, as before.
  }
}

/**
 * Attaches a WebSocket to an existing session.
 *
 * The snapshot is read synchronously and carries the sequence of the last
 * event it already reflects; the socket registers that sequence before joining
 * the set, so a chunk that was written to the buffer just before the snapshot
 * is not delivered a second time as a live event. Returns `false` when the
 * session does not exist.
 */
export function attachSocket(sessionId: string, ws: WebSocket): boolean {
  let snapshot: NativeTerminalSnapshot;
  try {
    snapshot = decode<NativeTerminalSnapshot>(nativeTerminals().snapshotTerminal(sessionId));
  } catch (error) {
    if (error instanceof DomainError && error.status === 404) return false;
    throw error;
  }

  clientState.set(ws, { instanceId: snapshot.instanceId, seq: snapshot.lastSeq });

  const clients = sockets.get(sessionId) ?? new Set<WebSocket>();
  sockets.set(sessionId, clients);
  clients.add(ws);

  if (snapshot.buffer) ws.send(JSON.stringify({ type: 'data', data: snapshot.buffer }));
  if (snapshot.exitCode !== null && snapshot.exitCode !== undefined) {
    ws.send(JSON.stringify({ type: 'exit', exitCode: snapshot.exitCode }));
  }

  ws.on('message', (message: Buffer) => handleMessage(sessionId, message));
  ws.on('close', () => {
    clients.delete(ws);
    if (!clients.size && sockets.get(sessionId) === clients) sockets.delete(sessionId);
  });

  return true;
}

// ---------------------------------------------------------------------------
// Process tree

/** Terminates a process and its descendants; a missing PID is a no-op. */
export async function killProcessTree(pid: number | undefined): Promise<void> {
  if (!pid) return;
  decode(await nativeTerminals().killProcessTree(pid));
}

export async function childProcessesOf(pids: number[]): Promise<Map<number, ChildProcessInfo[]>> {
  if (!pids.length) return new Map();
  const children = decode<Record<string, ChildProcessInfo[]>>(await nativeTerminals().childProcessesOf(pids));
  return new Map(Object.entries(children).map(([pid, processes]) => [Number(pid), processes]));
}
