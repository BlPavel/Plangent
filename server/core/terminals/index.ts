/**
 * Terminal domain facade.
 *
 * Resolves the project, the viewed workspace, its working folder and environment
 * for the HTTP and WebSocket layers, then delegates every operation to the
 * native terminals adapter. The HTTP route stays a thin translation of requests
 * and errors; this module owns the application rules.
 */
import type { WebSocket } from 'ws';
import type { RunningTerminal, Terminal, TerminalShell } from '@contracts';
import { DomainError } from '../../models/domain-error';
import { getProject } from '../projects';
import { getWorkspace, rootForWorkspace, viewedWorkspaceId, workspaceEnv } from '../workspaces';
import * as adapter from '../../infrastructure/terminal/adapter';

/** Like the setup command: the project's variables, and in a workspace its own ports. */
function terminalEnv(projectId: string, workspaceId: string | null): Record<string, string> {
  const project = getProject(projectId);
  return { ...project?.config.extra_env, ...(workspaceId ? workspaceEnv(getWorkspace(workspaceId)) : {}) };
}

export function listShells(): TerminalShell[] {
  return adapter.listShells();
}

export function listTerminals(query: { projectId?: string; workspace?: string } = {}): Terminal[] {
  return adapter.listTerminals({
    ...(query.projectId !== undefined ? { projectId: query.projectId } : {}),
    ...(query.workspace === undefined ? {} : {
      workspace: query.workspace === ''
        ? { kind: 'rootOnly' as const }
        : { kind: 'workspace' as const, id: query.workspace },
    }),
  });
}

export function createTerminal(input: {
  projectId: string;
  workspaceId?: string | null;
  workspace?: string | null;
  shell?: string;
}): Terminal {
  const project = getProject(input.projectId);
  if (!project) throw new DomainError('Проект не найден', 400);
  // Without an explicit choice the terminal opens where the user is viewing.
  const workspaceId = input.workspaceId === undefined && input.workspace === undefined
    ? viewedWorkspaceId(project.id)
    : input.workspaceId ?? input.workspace ?? null;
  let cwd: string;
  let env: Record<string, string>;
  try {
    cwd = rootForWorkspace(project.id, workspaceId);
    env = terminalEnv(project.id, workspaceId);
  } catch (error) {
    // Creating a terminal answered every workspace resolution failure with 400
    // (missing, removed and not-yet-ready workspace alike). The workspace
    // routes keep their own 404/409 statuses; this boundary does not.
    if (error instanceof DomainError) throw new DomainError(error.message, 400);
    throw error;
  }
  return adapter.createTerminal({
    projectId: project.id,
    workspaceId,
    cwd,
    ...(input.shell !== undefined ? { shell: input.shell } : {}),
    env,
  });
}

export function renameTerminal(id: string, title: string | undefined): Terminal {
  // An empty title leaves the previous one, so an ignored field keeps the name.
  return adapter.renameTerminal(id, title ?? '');
}

export async function restartTerminal(id: string): Promise<Terminal> {
  const terminal = adapter.getTerminal(id);
  if (!terminal) throw new DomainError('Терминал не найден', 404);
  return adapter.restartTerminal(id, terminalEnv(terminal.projectId, terminal.workspaceId));
}

export function clearTerminalBuffer(id: string): Terminal {
  return adapter.clearTerminalBuffer(id);
}

export function closeTerminal(id: string): Promise<void> {
  return adapter.closeTerminal(id);
}

export function closeWorkspaceTerminals(workspaceId: string): Promise<void> {
  return adapter.closeWorkspaceTerminals(workspaceId);
}

export function shutdownTerminals(): Promise<void> {
  return adapter.shutdownTerminals();
}

export function runningTerminals(projectId: string): Promise<RunningTerminal[]> {
  return adapter.runningTerminals(projectId);
}

/** A running terminal with the workspace metadata the viewing-warning contract carries. */
export interface RunningTerminalDetails extends RunningTerminal {
  projectId: string;
  shell: string;
  cwd: string;
}

export async function viewingTerminalWarnings(projectId: string, workspaceId: string | null): Promise<RunningTerminalDetails[]> {
  const running = await adapter.viewingTerminalWarnings(projectId, workspaceId);
  // A process snapshot knows the terminal only by id; the registry supplies its folder and shell.
  const terminals = new Map(adapter.listTerminals({ projectId }).map(terminal => [terminal.id, terminal]));
  return running.map(info => {
    const terminal = terminals.get(info.id);
    return {
      ...info,
      projectId: terminal?.projectId ?? projectId,
      shell: terminal?.shell ?? '',
      cwd: terminal?.cwd ?? '',
    };
  });
}

export function attachSocket(sessionId: string, ws: WebSocket): boolean {
  return adapter.attachSocket(sessionId, ws);
}
