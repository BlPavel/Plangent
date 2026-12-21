/**
 * Minimal Agent Client Protocol data shapes kept in the Node layer.
 *
 * The ACP transport lives in `plangent-agents`; Node keeps these protocol
 * types for routes, permissions, native-tool hooks and tests.
 */
export interface TextContent {
  type: 'text';
  text: string;
  annotations?: unknown;
  _meta?: unknown;
}

export interface ImageContent {
  type: 'image';
  data: string;
  mimeType: string;
  uri?: string | null;
  _meta?: unknown;
}

export interface AudioContent {
  type: 'audio';
  data: string;
  mimeType: string;
  _meta?: unknown;
}

export interface ResourceLink {
  type: 'resource_link';
  uri: string;
  name: string;
  title?: string | null;
  description?: string | null;
  mimeType?: string | null;
  size?: number | null;
  _meta?: unknown;
}

export interface EmbeddedResource {
  type: 'resource';
  resource: {
    uri: string;
    mimeType?: string | null;
    text?: string;
    blob?: string;
    [key: string]: unknown;
  };
  _meta?: unknown;
}

export type ContentBlock =
  | TextContent
  | ImageContent
  | AudioContent
  | ResourceLink
  | EmbeddedResource;

export interface McpServerHttp {
  type?: 'http';
  name: string;
  url: string;
  headers?: { name: string; value: string }[];
}

export interface McpServerStdio {
  type?: 'stdio';
  name: string;
  command: string;
  args?: string[];
  env?: { name: string; value: string }[];
}

export type McpServer = McpServerHttp | McpServerStdio;

export interface PermissionOption {
  optionId: string;
  name: string;
  kind: string;
  _meta?: unknown;
}

export interface ToolCallLocation {
  path: string;
  line?: number | null;
}

export interface ToolCallContentDiff {
  type: 'diff';
  path: string;
  oldText?: string | null;
  newText: string;
  _meta?: unknown;
}

export interface ToolCallContentContent {
  type: 'content';
  content: ContentBlock;
  _meta?: unknown;
}

export interface ToolCallContentTerminal {
  type: 'terminal';
  terminalId: string;
  _meta?: unknown;
}

export type ToolCallContent =
  | ToolCallContentDiff
  | ToolCallContentContent
  | ToolCallContentTerminal;

export type ToolKind = 'read' | 'edit' | 'delete' | 'move' | 'search' | 'execute' | 'think' | 'fetch' | 'switch_mode' | 'other';

export interface ToolCallUpdate {
  toolCallId: string;
  title?: string | null;
  kind?: ToolKind | null;
  status?: 'pending' | 'in_progress' | 'completed' | 'failed' | null;
  content?: ToolCallContent[] | null;
  locations?: ToolCallLocation[] | null;
  rawInput?: unknown;
  rawOutput?: unknown;
  _meta?: Record<string, unknown> | null;
}

export interface RequestPermissionRequest {
  sessionId: string;
  toolCall: ToolCallUpdate;
  options: PermissionOption[];
  _meta?: unknown;
}

export interface RequestPermissionResponse {
  outcome:
    | { outcome: 'cancelled' }
    | { outcome: 'selected'; optionId: string };
  _meta?: { reason?: string; [key: string]: unknown };
}

export interface ReadTextFileRequest {
  sessionId: string;
  path: string;
  line?: number | null;
  limit?: number | null;
  _meta?: unknown;
}

export interface ReadTextFileResponse {
  content: string;
}

export interface WriteTextFileRequest {
  sessionId: string;
  path: string;
  content: string;
  _meta?: unknown;
}

export interface WriteTextFileResponse {
  [key: string]: unknown;
}

export interface SessionMode {
  id: string;
  name: string;
  description?: string | null;
  _meta?: unknown;
}

export interface SessionModeState {
  currentModeId: string;
  availableModes: SessionMode[];
  _meta?: unknown;
}

export interface SessionConfigChoice {
  value: string;
  name: string;
  description?: string | null;
  _meta?: unknown;
}

export interface SessionConfigOption {
  id: string;
  name?: string;
  description?: string | null;
  category?: string | null;
  type?: string;
  currentValue?: string | boolean;
  options?: (SessionConfigChoice | { group?: string; name?: string; options: SessionConfigChoice[] })[];
  _meta?: unknown;
}

export interface SessionModelState {
  currentModelId: string;
  availableModels: { modelId: string; name: string; description?: string | null }[];
}

export interface SessionNotification {
  sessionId: string;
  update: {
    sessionUpdate: string;
    content?: ContentBlock;
    [key: string]: unknown;
  };
}

export interface InitializeResponse {
  protocolVersion?: number;
  agentInfo?: { name?: string; title?: string | null; version?: string } | null;
  agentCapabilities?: {
    loadSession?: boolean;
    mcpCapabilities?: { http?: boolean };
    sessionCapabilities?: { additionalDirectories?: boolean };
    [key: string]: unknown;
  } | null;
  authMethods?: unknown[];
  [key: string]: unknown;
}

export interface NewSessionResponse {
  sessionId: string;
  configOptions?: SessionConfigOption[] | null;
  modes?: SessionModeState | null;
  models?: SessionModelState | null;
  [key: string]: unknown;
}

export interface LoadSessionResponse {
  configOptions?: SessionConfigOption[] | null;
  modes?: SessionModeState | null;
  models?: SessionModelState | null;
  [key: string]: unknown;
}
