import type * as ACP from '@agentclientprotocol/sdk';
import { Readable, Writable } from 'stream';
import type { startAdapter } from './process';

interface CodexHook {
  key: string;
  currentHash: string;
  eventName: 'preToolUse' | string;
  source: string;
  matcher?: string;
  command?: string;
  enabled: boolean;
  trustStatus: string;
}

const loadSdk = new Function('return import("@agentclientprotocol/sdk")') as () => Promise<typeof ACP>;
export interface AdapterCallbacks {
  update: (event: ACP.SessionNotification) => void;
  permission: (request: ACP.RequestPermissionRequest) => Promise<ACP.RequestPermissionResponse>;
  readTextFile?: (request: ACP.ReadTextFileRequest) => Promise<ACP.ReadTextFileResponse>;
  writeTextFile?: (request: ACP.WriteTextFileRequest) => Promise<ACP.WriteTextFileResponse>;
}
export async function connectAdapter(child: ReturnType<typeof startAdapter>, callbacks: AdapterCallbacks) {
  const sdk = await loadSdk();
  const { readTextFile, writeTextFile } = callbacks;
  const app = sdk.client({ name: 'Plangent' })
    .onNotification('session/update', p => callbacks.update(p.params))
    .onRequest('session/request_permission', p => callbacks.permission(p.params));
  const fileError = (error: unknown): never => {
    if (error instanceof sdk.RequestError) throw error;
    throw new sdk.RequestError(-32000, error instanceof Error ? error.message : String(error));
  };
  if (readTextFile) app.onRequest('fs/read_text_file', async p => {
    try { return await readTextFile(p.params); } catch (error) { return fileError(error); }
  });
  if (writeTextFile) app.onRequest('fs/write_text_file', async p => {
    try { return await writeTextFile(p.params); } catch (error) { return fileError(error); }
  });
  const connection = app.connect(sdk.ndJsonStream(Writable.toWeb(child.stdin!) as WritableStream<Uint8Array>, Readable.toWeb(child.stdout!) as ReadableStream<Uint8Array>));
  const clientCapabilities: ACP.ClientCapabilities = readTextFile || writeTextFile
    ? { fs: { readTextFile: Boolean(readTextFile), writeTextFile: Boolean(writeTextFile) } }
    : {};
  return {
    closed: connection.closed,
    close: () => connection.close(),
    initialize: (version: string) => connection.agent.request('initialize', { protocolVersion: sdk.PROTOCOL_VERSION, clientInfo: { name: 'Plangent', version }, clientCapabilities }),
    listCodexHooks: (cwd: string) => connection.agent.request('_codex/hooks/list', { cwd }) as Promise<{ hooks: CodexHook[] }>,
    trustCodexHooks: (cwd: string, hooks: Pick<CodexHook, 'key' | 'currentHash'>[]) =>
      connection.agent.request('_codex/hooks/trust', { cwd, hooks }) as Promise<{ trusted: boolean }>,
    newSession: (params: ACP.NewSessionRequest) => connection.agent.request('session/new', params),
    loadSession: (params: ACP.LoadSessionRequest) => connection.agent.request('session/load', params),
    closeSession: (params: { sessionId: string }) => connection.agent.request('session/close', params),
    setConfig: (params: ACP.SetSessionConfigOptionRequest) => connection.agent.request('session/set_config_option', params),
    setMode: (params: ACP.SetSessionModeRequest) => connection.agent.request('session/set_mode', params),
    setModel: (params: { sessionId: string; modelId: string }) => connection.agent.request('session/set_model', params),
    prompt: (params: ACP.PromptRequest) => connection.agent.request('session/prompt', params),
    cancel: (params: ACP.CancelNotification) => connection.agent.notify('session/cancel', params),
  };
}
export type AdapterConnection = Awaited<ReturnType<typeof connectAdapter>>;
