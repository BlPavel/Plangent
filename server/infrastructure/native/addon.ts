/**
 * Loading of the shared native addon `plangent-node.node`.
 *
 * The addon exports one constructor per Rust module section (`Git`,
 * `Terminals`, `Integrations`, `Files`, `NativeCommands`) plus the shared
 * `NativeRuntime` and the domain handles `NativeSettings`, `NativeProjects`,
 * `NativeAgents` and `NativeAgentInstructions`.
 * Every adapter loads it through this module, so the file is looked up and
 * cached once per process. Requests are typed objects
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

/** Shared database/vault lifecycle of the Rust database domains. */
export interface NativeRuntime {
  /** Opens the already migrated `db_path` and stores the managed `data_dir`. */
  open(dbPath: string, dataDir: string, helpDir?: string | null): NativeCallResult;
  /** Releases the SQLite file handle; idempotent. */
  close(): void;
  /** Applies the active secret vault configuration and rebuilds the domains. */
  configureVault(config: NativeVaultConfig): NativeCallResult;
}

export type NativeRuntimeConstructor = new () => NativeRuntime;

/** Settings section of the addon: the Rust `NativeSettings` class. */
export interface NativeSettings {
  readSetting(key: string): NativeCallResult;
  writeSetting(key: string, value: string): NativeCallResult;
  getFeedbackSettings(scope: string, scopeId?: string | null): NativeCallResult;
  saveFeedbackSettings(
    scope: string,
    scopeId: string | null | undefined,
    inputJson: string,
  ): NativeCallResult;

  agentPresets(): NativeCallResult;
  initializeAgentPresets(): NativeCallResult;
  listAgents(activeOnly: boolean): NativeCallResult;
  listAllAgents(): NativeCallResult;
  getAgent(id: string): NativeCallResult;

  globalGitSettings(): NativeCallResult;
  saveGlobalGitSettings(valueJson: string): NativeCallResult;
  effectiveGitSettings(projectId: string): NativeCallResult;
  validateGitSettings(valueJson: string): NativeCallResult;
  resolveGitSettings(groupJson: string, projectJson: string, globalJson: string): NativeCallResult;
  withoutProjectOnly(settingsJson: string): NativeCallResult;
  parsePortSetting(entry: string): NativeCallResult;

  resolveAgentChoice(projectId: string, choicesJson: string): NativeCallResult;
  gitAgent(projectId: string): NativeCallResult;
  reviewAgent(projectId: string, explicitJson?: string | null): NativeCallResult;
  fixerAgent(projectId: string, explicitJson?: string | null): NativeCallResult;
  conflictAgent(projectId: string): NativeCallResult;
  orchestratorAgent(projectId: string, explicitJson?: string | null): NativeCallResult;
  queueAgent(projectId: string, explicitJson?: string | null): NativeCallResult;

  agentProxySettings(): NativeCallResult;
  agentProxyConnection(syncCallbacks?: NativeExternalVaultCallbacks): NativeCallResult;

  listRestrictionRules(scope: string, targetId?: string | null): NativeCallResult;
  effectiveRestrictionRules(projectId: string): NativeCallResult;
  createRestrictionRule(inputJson: string): NativeCallResult;
  updateRestrictionRule(id: string, inputJson: string): NativeCallResult;
  deleteRestrictionRule(id: string): NativeCallResult;
  setRestrictionRuleExcluded(
    ruleId: string,
    projectId: string,
    excluded: boolean,
  ): NativeCallResult;
  detachRestrictionRule(
    ruleId: string,
    projectId: string,
    overridesJson?: string | null,
  ): NativeCallResult;

  defaultInstructionText(itemType: string): NativeCallResult;
  builtinProtocol(name: string): NativeCallResult;
  listLibraryItems(filterJson: string): NativeCallResult;
  getLibraryItem(id: string): NativeCallResult;
  libraryItemsFor(projectId: string, itemType?: string | null): NativeCallResult;
  resolveInstructionText(itemType: string, projectId?: string | null): NativeCallResult;
  instructionTextState(
    itemType: string,
    scope: string,
    projectId?: string | null,
  ): NativeCallResult;
  listReviewSkills(itemType: string, projectId: string): NativeCallResult;
  resolveCodeReviewSkill(projectId: string, selectionJson: string): NativeCallResult;
  resolveMaterialReviewSkill(
    itemType: string,
    projectId: string,
    skillId?: string | null,
  ): NativeCallResult;
  validateLibraryAvailability(inputJson: string): NativeCallResult;
}

export type NativeSettingsConstructor = new () => NativeSettings;

/** Workflows section of the addon: the Rust `NativeWorkflows` class. */
export interface NativeWorkflows {
  deleteConnection(id: string): NativeCallResult;
  createProject(inputJson: string, docsHooks: NativeDocsHooks): NativeCallResult;
  updateProject(
    id: string,
    inputJson: string,
    docsHooks: NativeDocsHooks,
  ): Promise<NativeCallResult>;
  beginOperation(onOutput?: ((chunk: string) => void) | null): string;
  cancelOperation(operationId: string): void;
  finishOperation(operationId: string): void;
  createProjectFromFolder(
    operationId: string,
    inputJson: string,
    optionsJson: string,
    docsHooks: NativeDocsHooks,
  ): Promise<NativeCallResult>;
  createAgent(inputJson: string): Promise<NativeCallResult>;
  updateAgent(id: string, patchJson: string): Promise<NativeCallResult>;
  deleteAgent(id: string): Promise<NativeCallResult>;
  saveAgentProxy(
    inputJson: string,
    syncCallbacks?: NativeExternalVaultCallbacks,
  ): NativeCallResult;

  saveLibraryItem(inputJson: string): Promise<NativeCallResult>;
  applyLibraryProposal(proposalId: string, overrideJson?: string | null): Promise<NativeCallResult>;
  removeLibraryItem(id: string, projectId?: string | null): Promise<NativeCallResult>;
  setLibraryOverride(
    itemId: string,
    agentType: string,
    content: string | null,
  ): Promise<NativeCallResult>;
  syncAllInstructions(): Promise<NativeCallResult>;
  syncExcludes(projectIdsJson?: string | null): Promise<NativeCallResult>;
  syncWorkspaceInstructions(projectId: string, root: string): NativeCallResult;
  cleanupAgentLayout(layoutJson: string): NativeCallResult;
  resyncAfterRegroup(beforeJson: string, afterJson: string): Promise<NativeCallResult>;
  applySettingsProposal(proposalId: string, docsHooks: NativeDocsHooks): Promise<NativeCallResult>;
}

export type NativeWorkflowsConstructor = new () => NativeWorkflows;

/**
 * Host callbacks installed by `NativeAgents.configureHostCallbacks`.
 *
 * Every callback receives one JSON payload string:
 * - `onSessionEvent`: `{ sessionId, event }` (`event` is `SessionEventRecord`);
 * - `onSessionUpdated`: `{ session }` (`session` is `AgentSessionRecord`);
 * - `onTurnSignal`: `{ sessionId, signal }` (`signal` is `TurnSignal`);
 * - `onStreamDelta`: `{ sessionId, kind, text }`;
 * - `onQueueChanged`: `{ sessionId }`;
 * - `authorizePermission`: `{ sessionId, request }` (`request` is
 *   `PermissionAuthRequest`); resolves to `PermissionAuthResponse` JSON;
 * - `authorizeFs`: `{ sessionId, request }` (`request` is `FsAuthRequest`);
 *   resolves to `FsAuthDecision` JSON (`"Allow"` or
 *   `{"Deny":{"reason":...}}`);
 * - `prepareQueuedPrompt`: `{ sessionId, content }`; resolves to a
 *   `TurnLaunchContext` JSON object or `null`.
 */
export interface NativeAgentHostCallbacks {
  onSessionEvent(payloadJson: string): void;
  onSessionUpdated(payloadJson: string): void;
  onTurnSignal(payloadJson: string): boolean;
  onStreamDelta(payloadJson: string): void;
  onQueueChanged(payloadJson: string): void;
  authorizePermission(payloadJson: string): Promise<string>;
  authorizeFs(payloadJson: string): Promise<string>;
  followUp(payloadJson: string): Promise<string>;
  prepareQueuedPrompt(payloadJson: string): Promise<string>;
}

/** Agents section of the addon: the Rust `NativeAgents` class. */
export interface NativeAgents {
  initSessions(): NativeCallResult;
  configureHostCallbacks(callbacks: NativeAgentHostCallbacks): NativeCallResult;
  shutdown(): Promise<NativeCallResult>;
  startSession(sessionId: string, contextJson: string): Promise<NativeCallResult>;
  sessionLive(sessionId: string): boolean;
  hasVerifiedToolInterception(agentId: string): NativeCallResult;
  stopIdleSessions(nowMs?: number | null): Promise<NativeCallResult>;

  createSession(inputJson: string): NativeCallResult;
  getSession(id: string): NativeCallResult;
  listSessions(projectId?: string | null): NativeCallResult;
  listTaskSessions(projectId: string, taskId: string): NativeCallResult;
  updateSession(id: string, patchJson: string, notify: boolean): NativeCallResult;
  deleteSession(id: string): Promise<NativeCallResult>;
  addEvent(sessionId: string, eventType: string, payloadJson: string): NativeCallResult;
  history(sessionId: string): NativeCallResult;
  toolCallPayload(sessionId: string, toolCallId: string): NativeCallResult;
  queuedPrompts(sessionId: string): NativeCallResult;
  enqueuePrompt(sessionId: string, content: string): NativeCallResult;
  editQueuedPrompt(
    sessionId: string,
    promptId: string,
    content?: string | null,
  ): NativeCallResult;

  runTurn(sessionId: string, contextJson: string): Promise<NativeCallResult>;
  cancelSession(sessionId: string): Promise<NativeCallResult>;
  closeSession(sessionId: string): Promise<NativeCallResult>;
  setModel(sessionId: string, model: string): Promise<NativeCallResult>;
  setMode(sessionId: string, mode: string): Promise<NativeCallResult>;
  setConfig(sessionId: string, key: string, value: string): Promise<NativeCallResult>;
  switchAgent(sessionId: string, agentId: string): Promise<NativeCallResult>;
  sessionTurnActive(sessionId: string): boolean;
  sessionStreaming(sessionId: string): NativeCallResult;
  resolveSessionByAcpId(acpSessionId: string): string | null;
  probeAgentOptions(
    agentId: string,
    refresh: boolean,
    clientVersion: string,
  ): Promise<NativeCallResult>;
  cachedAgentOptions(agentId: string): NativeCallResult;
  runOneShot(requestJson: string): Promise<NativeCallResult>;
  describeNativeTool(harness: string, toolName: string, inputJson: string): NativeCallResult;

  localProxyUrl(): Promise<NativeCallResult>;
  checkAgentProxy(): Promise<NativeCallResult>;
  resolvedAgentEnv(agentId: string, extraEnvJson: string): Promise<NativeCallResult>;

  cliStatus(agentId: string): Promise<NativeCallResult>;
  installAgentCli(agentId: string): Promise<NativeCallResult>;
  updateAgentCli(agentId: string): Promise<NativeCallResult>;
  agentLimits(
    agentId: string,
    force: boolean,
    clientVersion: string,
  ): Promise<NativeCallResult>;
}

export type NativeAgentsConstructor = new () => NativeAgents;

/** Callbacks of one Node.js chat context registered in `NativeChat`. */
export interface NativeChatContext {
  /** Serialized session JSON → serialized profile JSON. */
  resolveProfile(sessionJson: string): string;
  /** Serialized session/request JSON → Promise of serialized dynamic context JSON. */
  prepareTurn(payloadJson: string): Promise<string>;
  /** Serialized session JSON → Promise of serialized command context JSON. */
  prepareCommand(payloadJson: string): Promise<string>;
}

/** Process-wide chat bridge configuration. */
export interface NativeChatConfigure {
  onChatEvent(payloadJson: string): void;
  isApplicationTool(payloadJson: string): boolean;
  resolveContextKey(sessionJson: string): string;
  clientVersion: string;
  nativeToolHookUrl: string;
}

/** Chat section of the addon: the Rust `NativeChat` class. */
export interface NativeChat {
  configure(options: NativeChatConfigure): NativeCallResult;
  setConfig(clientVersion: string, nativeToolHookUrl: string): NativeCallResult;
  registerContext(key: string, context: NativeChatContext): NativeCallResult;

  createSession(inputJson: string): NativeCallResult;
  updateSession(id: string, patchJson: string, notify: boolean): NativeCallResult;
  updateAgentTitle(id: string, title: string): NativeCallResult;
  deleteSession(id: string): Promise<NativeCallResult>;
  startSession(id: string): Promise<NativeCallResult>;
  sendPrompt(id: string, contentJson: string, optionsJson: string): Promise<NativeCallResult>;
  cancelSession(id: string): Promise<NativeCallResult>;
  closeSession(id: string): Promise<NativeCallResult>;
  switchAgent(id: string, agentId: string): Promise<NativeCallResult>;
  enableExecution(id: string, policy: string): Promise<NativeCallResult>;
  setModel(id: string, model: string): Promise<NativeCallResult>;
  setMode(id: string, mode: string): Promise<NativeCallResult>;
  setConfigOption(id: string, configId: string, value: string): Promise<NativeCallResult>;
  answerPermission(id: string, permissionId: string, optionId: string): NativeCallResult;
  rejectedRestrictionRule(id: string, ruleId: string): NativeCallResult;

  authorizeGitAction(id: string, title: string, operationId: string): Promise<NativeCallResult>;
  checkNativeTool(
    id: string,
    bearerToken: string,
    inputJson: string,
    operationId: string,
  ): Promise<NativeCallResult>;
  checkNativeToolByRequest(
    bearerToken: string,
    inputJson: string,
    operationId: string,
  ): Promise<NativeCallResult>;
  runSessionCommand(id: string, inputJson: string, operationId: string): Promise<NativeCallResult>;
  readSessionCommandOutput(id: string, queryJson: string): NativeCallResult;

  snapshot(id: string): NativeCallResult;
  availability(id: string): NativeCallResult;
  turnActive(id: string): boolean;
  isLive(id: string): boolean;
  waitForTurnEnd(id: string): Promise<NativeCallResult>;
  stopIdleSessions(nowMs?: number | null): Promise<NativeCallResult>;
  shutdown(): Promise<NativeCallResult>;

  beginOperation(): string;
  cancelOperation(operationId: string): boolean;
  finishOperation(operationId: string): void;
}

export type NativeChatConstructor = new () => NativeChat;

/** Process-wide MCP configuration callback of the Assistant chat context. */
export interface NativeAssistantConfigure {
  /** Receives `{ session, http }` JSON and returns the MCP servers JSON array. */
  mcpConfig(payloadJson: string): string;
}

/** Assistant section of the addon: the Rust `NativeAssistant` class. */
export interface NativeAssistant {
  configure(options: NativeAssistantConfigure): NativeCallResult;
  listSessions(): NativeCallResult;
  createSession(inputJson: string): NativeCallResult;
  listHelpTopics(): NativeCallResult;
  readHelpTopic(topic: string): NativeCallResult;
  getOverview(): NativeCallResult;
  getTargetSettings(scope: string, targetId?: string | null): NativeCallResult;
  listProposals(sessionId?: string | null): NativeCallResult;
  createProposal(sessionId: string, inputJson: string): NativeCallResult;
  rejectProposal(id: string): NativeCallResult;
}

export type NativeAssistantConstructor = new () => NativeAssistant;

/** Commands section of the addon: the Rust `NativeCommands` class. */
export interface NativeCommands {
  autoSlotLimit(): number;
  evaluatePermission(requestJson: string): NativeCallResult;
  evaluateFsOperation(requestJson: string): NativeCallResult;
  runCommand(requestJson: string, operationId: string): Promise<NativeCallResult>;
  cancelCommand(operationId: string): boolean;
  readCommandLog(queryJson: string): NativeCallResult;
  slotStatus(slotLimit: number): NativeCallResult;
  listLaunchCommands(root: string, locale?: string): Promise<NativeCallResult>;
}

export type NativeCommandsConstructor = new () => NativeCommands;

/** Synchronous hooks of the Node-owned docs-sources engine. */
export interface NativeDocsHooks {
  isSyncRunning(projectId: string): boolean;
  /** Returns the validated config JSON or throws an error. */
  validateConfig(configJson: string): string;
}

/** Projects section of the addon: the Rust `NativeProjects` class. */
export interface NativeProjects {
  listProjects(kind?: string | null): NativeCallResult;
  getProject(id: string): NativeCallResult;
  getProjectByKey(key: string): NativeCallResult;
  groupMembers(groupId: string): NativeCallResult;
  listProjectsWithActiveTasks(): NativeCallResult;

  deleteProject(id: string, docsHooks: NativeDocsHooks): NativeCallResult;

  groupFolder(id: string): NativeCallResult;
  syncGroupReadme(groupId: string): Promise<NativeCallResult>;
  writableRoots(projectJson: string): NativeCallResult;
  readOnlyRoots(): NativeCallResult;
  mentionedReferences(projectJson: string, text: string): NativeCallResult;

  listGroupRepoLinks(groupId: string): NativeCallResult;
  getGroupRepoLink(linkId: string): NativeCallResult;
  createGroupRepoLink(groupId: string, inputJson: string): NativeCallResult;
  updateGroupRepoLink(groupId: string, linkId: string, patchJson: string): NativeCallResult;
  deleteGroupRepoLink(groupId: string, linkId: string): NativeCallResult;

  inspectProjectGit(root: string): Promise<NativeCallResult>;
}

export type NativeProjectsConstructor = new () => NativeProjects;

/** Agent instructions section of the addon: the Rust `NativeAgentInstructions` class. */
export interface NativeAgentInstructions {
  syncItemsFiles(itemsJson: string, activeAgentsJson: string): NativeCallResult;
  unsyncItemFiles(
    itemJson: string,
    activeAgentsJson: string,
    onlyRootsJson: string,
  ): NativeCallResult;
  rollbackFiles(entriesJson: string): NativeCallResult;
  syncAll(
    itemsJson: string,
    allAgentsJson: string,
    projectsJson: string,
  ): Promise<NativeCallResult>;
  syncExcludes(
    projectsJson: string,
    activeAgentsJson: string,
  ): Promise<NativeCallResult>;
  syncWorkspace(
    root: string,
    itemsJson: string,
    activeAgentsJson: string,
  ): NativeCallResult;
  removeAgentFiles(agentJson: string, projectRootsJson: string): NativeCallResult;
  prepareWorkspaceOverlay(
    projectRepoPath: string,
    worktreeRoot: string,
    itemsJson: string,
    activeAgentsJson: string,
  ): NativeCallResult;
  restoreWorkspaceOverlay(worktreeRoot: string): NativeCallResult;
}

export type NativeAgentInstructionsConstructor = new () => NativeAgentInstructions;

/** Integrations section of the addon: the Rust `Integrations` class. */
export interface NativeIntegrations {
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
  NativeCommands: NativeCommandsConstructor;
  NativeRuntime: NativeRuntimeConstructor;
  NativeSettings: NativeSettingsConstructor;
  NativeProjects: NativeProjectsConstructor;
  NativeAgents: NativeAgentsConstructor;
  NativeChat: NativeChatConstructor;
  NativeAssistant: NativeAssistantConstructor;
  NativeAgentInstructions: NativeAgentInstructionsConstructor;
  NativeWorkflows: NativeWorkflowsConstructor;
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
