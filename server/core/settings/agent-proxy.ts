import { AgentProxyBridge } from '../../infrastructure/agent-proxy/bridge';
import { connectThroughProxy } from '../../infrastructure/agent-proxy/tunnel';
import type { AgentProxySettings, AgentProxyCheck, ProxyConnection } from '../../models/agent-proxy';
import {
  agentProxySettings as settings,
  agentProxyConnection,
  saveAgentProxy as saveProxy,
} from '../../infrastructure/settings/adapter';

const bridge = new AgentProxyBridge();
let signature = '';

function signatureOf(connection: ProxyConnection | null): string {
  return JSON.stringify(connection);
}

export function agentProxySettings(): AgentProxySettings {
  return settings();
}

export function saveAgentProxy(input: unknown): AgentProxySettings {
  const saved = saveProxy(input);
  // Closing old tunnels is synchronous. A removed proxy must stop existing connections too.
  bridge.configure(saved.connection);
  signature = signatureOf(saved.connection);
  return saved.settings;
}

/** Returns only a local gateway URL: remote proxy credentials stay in the server. */
export async function agentProxyUrl(): Promise<string> {
  // A missing/unreadable secret blocks launch, never connects directly.
  const upstream = agentProxyConnection();
  const key = signatureOf(upstream);
  if (key !== signature) { bridge.configure(upstream); signature = key; }
  return bridge.url();
}

export async function checkAgentProxy(): Promise<AgentProxyCheck> {
  const config = agentProxyConnection();
  const results = await Promise.all(['api.openai.com', 'api.anthropic.com'].map(async host => {
    try {
      const socket = await connectThroughProxy(config, host, 443);
      socket.destroy();
      return { host, ok: true };
    } catch (error) { return { host, ok: false, error: (error as Error).message }; }
  }));
  return { ok: results.every(result => result.ok), results };
}

export async function shutdownAgentProxy(): Promise<void> { signature = ''; await bridge.close(); }
