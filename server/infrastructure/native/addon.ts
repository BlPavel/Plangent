/**
 * Loading of the shared native addon `plangent-node.node`.
 *
 * The addon exports one constructor per Rust module section (`Git`,
 * `Terminals`, `Integrations`, `Files`). Every adapter loads it through this module, so
 * the file is looked up and cached once per process. Requests are typed objects
 * encoded as JSON; failures cross the boundary as `NativeError` values of
 * `NativeCallResult`.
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

/** Filesystem watch event delivered by the native `Files` module. */
export interface NativeWatchEvent {
  kind: 'invalidated' | 'changed';
  root: string;
}

/** One item of the native content search stream. */
export interface NativeFilesSearchItem {
  done: boolean;
  /** JSON-serialized `ContentSearchEvent` (`match` or `done`). */
  event?: string | null;
  error?: NativeError | null;
}

/**
 * Files section of the addon: the Rust `Files` class.
 *
 * The constructor registers the single filesystem watch event receiver of the
 * process; path checks are synchronous, reads and searches return promises.
 */
export interface NativeFiles {
  // Paths and pure checks (synchronous)
  resolveProjectPath(root: string, target: string): NativeCallResult;
  resolveCodePath(root: string, target: string, allowRoot: boolean): NativeCallResult;
  isBinary(bytes: Buffer): boolean;
  validateSearchQuery(query: unknown): NativeCallResult;
  relevantChange(relativePath: string): boolean;

  // Reads, listings and path search (asynchronous)
  readBytes(root: string, target: string, maxBytes?: number | null): Promise<NativeCallResult>;
  readFile(root: string, target: string): Promise<NativeCallResult>;
  listDirectory(root: string, query: unknown): Promise<NativeCallResult>;
  listFiles(root: string, query: unknown): Promise<NativeCallResult>;
  findPaths(root: string, query: unknown): Promise<NativeCallResult>;
  invalidatePathCache(root: string): void;

  // Streaming content search with cancellation
  beginOperation(): string;
  cancelOperation(operation: string): void;
  endOperation(operation: string): void;
  searchStart(operation: string, root: string, query: unknown): Promise<NativeCallResult>;
  searchNext(stream: string): Promise<NativeFilesSearchItem>;
  searchClose(stream: string): void;

  // Filesystem watching
  watch(root: string, options?: unknown): NativeCallResult;
  unwatch(id: string): void;
  shutdown(): void;
}

export type NativeFilesConstructor = new (
  onEvent: (event: NativeWatchEvent) => void,
) => NativeFiles;

/**
 * Callbacks of an external JS secret vault (Electron `SafeStorageVault`).
 *
 * Synchronous methods pass them per call through `syncCallbacks`, because
 * waiting for the event loop on the JS thread would deadlock Node.js.
 * Asynchronous HTTP methods receive them once through `configureVault` and
 * call them through threadsafe functions while the JS thread stays free.
 */
export interface NativeExternalVaultCallbacks {
  kind: 'safe-storage' | 'dev-file' | 'in-memory';
  isAvailable(): boolean;
  encrypt(plain: string): Buffer;
  decrypt(blob: Buffer): string;
}

/** Vault configuration accepted by the native `Integrations.configureVault`. */
export type NativeVaultConfig =
  | { kind: 'dev-file'; dataDir: string }
  | { kind: 'in-memory'; key?: Buffer }
  | { kind: 'external'; callbacks: NativeExternalVaultCallbacks };

/** Integrations section of the addon: the Rust `Integrations` class. */
export interface NativeIntegrations {
  /** Opens the already migrated `plangent.db`. */
  open(dbPath: string): NativeCallResult;
  /** Releases the SQLite file handle; idempotent. */
  close(): void;
  configureVault(config: NativeVaultConfig): NativeCallResult;
  /** Availability and kind; an external vault passes its sync callbacks. */
  storageStatus(syncCallbacks?: NativeExternalVaultCallbacks): NativeCallResult;

  listOrganizations(): NativeCallResult;
  getOrganization(id: string): NativeCallResult;
  saveOrganization(inputJson: string, id?: string | null): NativeCallResult;
  deleteOrganization(id: string): NativeCallResult;

  listCredentials(): NativeCallResult;
  getCredential(id: string): NativeCallResult;
  saveCredential(inputJson: string, id?: string | null): NativeCallResult;
  setPassword(
    id: string,
    password: string,
    syncCallbacks?: NativeExternalVaultCallbacks,
  ): NativeCallResult;
  deleteCredential(id: string): NativeCallResult;

  listConnections(): NativeCallResult;
  getConnection(id: string): NativeCallResult;
  requireConnection(id: string): NativeCallResult;
  effectiveCredential(connectionJson: string): NativeCallResult;
  saveConnection(inputJson: string, id?: string | null): NativeCallResult;
  deleteConnection(id: string): NativeCallResult;

  beginOperation(): string;
  cancelOperation(operationId: string): void;
  finishOperation(operationId: string): void;
  authenticatedRequest(
    operationId: string,
    connectionId: string,
    path: string,
    optionsJson?: string | null,
  ): Promise<NativeCallResult>;
  checkConnection(operationId: string, connectionId: string): Promise<NativeCallResult>;

  listPresets(): NativeCallResult;
  normalizeBaseUrl(valueJson: string): NativeCallResult;
  relativePath(valueJson: string): NativeCallResult;
  requestUrl(base: string, path: string): NativeCallResult;
  validateAuthConfig(strategy: string, valueJson: string): NativeCallResult;
  matches(replyJson: string, ruleJson?: string | null): NativeCallResult;
  redact(valueJson: string, secretHeadersJson: string): NativeCallResult;
}

export type NativeIntegrationsConstructor = new () => NativeIntegrations;

/**
 * Shape of `plangent-node.node`: one constructor per Rust module section.
 *
 * The Git constructor stays generic so its adapter keeps the full native
 * protocol type without this loader depending on a consumer.
 */
export interface NativeAddonBinding<GitConstructor extends new () => unknown = new () => unknown> {
  Git: GitConstructor;
  Terminals: NativeTerminalsConstructor;
  Integrations: NativeIntegrationsConstructor;
  Files: NativeFilesConstructor;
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
