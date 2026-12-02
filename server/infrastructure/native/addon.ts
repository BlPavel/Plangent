/**
 * Loading of the shared native addon `plangent-node.node`.
 *
 * The addon exports one constructor per Rust module section (`Git`,
 * `Terminals`). Every adapter loads it through this module, so the file is
 * looked up and cached once per process. Requests are typed objects encoded as
 * JSON; failures cross the boundary as `NativeError` values of `NativeCallResult`.
 *
 * The addon is packed as an Electron `extraResources` file and copied next to
 * the compiled server for ordinary Node runs.
 */
import fs from 'node:fs';
import path from 'node:path';

// ---------------------------------------------------------------------------
// Native surface

export interface NativeError {
  code: string;
  message: string;
  output?: string | null;
  status: number;
  details?: string | null;
}

export interface NativeCallResult {
  ok: boolean;
  error?: NativeError | null;
  json?: string | null;
  bytes?: Buffer | null;
}

/** PTY event delivered by the native `Terminals` module. */
export interface NativeTerminalEvent {
  kind: 'data' | 'exit';
  sessionId: string;
  /** PTY start the event belongs to; a restart changes it. */
  instanceId: string;
  /** Grows in delivery order, so a snapshot can mark what a socket already has. */
  seq: number;
  data?: string | null;
  exitCode?: number | null;
}

/**
 * Terminals section of the addon: the Rust `Terminals` class.
 *
 * The constructor registers the single PTY event receiver of the process;
 * synchronous calls return `NativeCallResult`, asynchronous ones its promise.
 */
export interface NativeTerminals {
  listShells(): NativeCallResult;
  listTerminals(filter?: unknown): NativeCallResult;
  getTerminal(id: string): NativeCallResult;
  createTerminal(request: unknown): NativeCallResult;
  renameTerminal(id: string, title: string): NativeCallResult;
  snapshotTerminal(id: string): NativeCallResult;
  writeTerminal(id: string, data: string): NativeCallResult;
  resizeTerminal(id: string, cols: number, rows: number): NativeCallResult;
  clearTerminalBuffer(id: string): NativeCallResult;

  restartTerminal(id: string, env?: unknown): Promise<NativeCallResult>;
  closeTerminal(id: string): Promise<NativeCallResult>;
  closeWorkspaceTerminals(workspaceId: string): Promise<NativeCallResult>;
  shutdownTerminals(): Promise<NativeCallResult>;
  runningInProject(projectId: string): Promise<NativeCallResult>;
  viewingWarnings(projectId: string, workspaceId?: string): Promise<NativeCallResult>;

  childProcessesOf(pids: number[]): Promise<NativeCallResult>;
  killProcessTree(pid: number): Promise<NativeCallResult>;
}

export type NativeTerminalsConstructor = new (
  onEvent: (event: NativeTerminalEvent) => void,
) => NativeTerminals;

/**
 * Shape of `plangent-node.node`: one constructor per Rust module section.
 *
 * The Git constructor stays generic so its adapter keeps the full native
 * protocol type without this loader depending on a consumer.
 */
export interface NativeAddonBinding<GitConstructor extends new () => unknown = new () => unknown> {
  Git: GitConstructor;
  Terminals: NativeTerminalsConstructor;
}

// ---------------------------------------------------------------------------
// Loading

const ADDON_FILE = 'plangent-node.node';

function platformName(): string {
  return `${process.platform}-${process.arch}`;
}

/**
 * Paths searched for the addon: the packaged Electron resource, the compiled
 * server copy and the source tree.
 *
 * `PLANGENT_NATIVE_ADDON_PATH` overrides them; `PLANGENT_NATIVE_GIT_PATH` is
 * kept for compatibility with the former Git-only loader.
 */
export function nativeAddonCandidates(): string[] {
  const override = process.env.PLANGENT_NATIVE_ADDON_PATH || process.env.PLANGENT_NATIVE_GIT_PATH;
  if (override) return [path.resolve(override)];
  const directories: string[] = [];
  const resources = (process as NodeJS.Process & { resourcesPath?: string }).resourcesPath;
  if (resources) directories.push(path.join(resources, 'native'));
  directories.push(path.resolve(__dirname, '..', 'native'));
  directories.push(path.resolve(__dirname, '..', '..', 'native'));
  directories.push(path.resolve(__dirname, '..', '..', '..', 'native'));
  return directories.map(directory => path.join(directory, ADDON_FILE));
}

export function nativeAddonPath(): string {
  const candidates = nativeAddonCandidates();
  const found = candidates.find(candidate => fs.existsSync(candidate));
  if (!found) {
    throw new Error(
      `Не удалось загрузить нативный модуль Plangent. Платформа: ${platformName()}. ` +
      `Искали: ${candidates.join(', ')}. Соберите его командой npm run build:native.`,
    );
  }
  return found;
}

let binding: NativeAddonBinding | undefined;

/** The single binding of this process; every adapter shares its constructors. */
export function loadNativeAddon<GitConstructor extends new () => unknown = new () => unknown>(): NativeAddonBinding<GitConstructor> {
  if (!binding) {
    const file = nativeAddonPath();
    try {
      binding = require(file) as NativeAddonBinding;
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      throw new Error(
        `Не удалось загрузить нативный модуль Plangent. Платформа: ${platformName()}. Путь: ${file}. ${message}`,
      );
    }
  }
  return binding as NativeAddonBinding<GitConstructor>;
}
