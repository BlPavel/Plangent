import type { AgentProxySettings, AgentProxyCheck, ProxyConnection } from '../../models/agent-proxy';
import {
  agentProxyConnection,
  agentProxySettings as settings,
  saveAgentProxy as saveProxy,
} from '../../infrastructure/settings/adapter';
import {
  localProxyUrl,
  checkAgentProxy as checkProxy,
  shutdown as shutdownAgents,
} from '../../infrastructure/agents/adapter';

export function agentProxySettings(): AgentProxySettings {
  return settings();
}

export function saveAgentProxy(input: unknown): AgentProxySettings {
  // The Rust settings runtime guard reconfigures and drops active gateway tunnels synchronously.
  const saved = saveProxy(input);
  return saved.settings;
}

/** Returns only a local gateway URL: remote proxy credentials stay in the server. */
export async function agentProxyUrl(): Promise<string> {
  // A missing/unreadable secret blocks launch, never connects directly.
  agentProxyConnection();
  return localProxyUrl();
}

export async function checkAgentProxy(): Promise<AgentProxyCheck> {
  // Validate that a configured proxy connection exists (raises a clear settings error otherwise).
  agentProxyConnection();
  return checkProxy();
}

export async function shutdownAgentProxy(): Promise<void> {
  // The agents runtime owns the gateway lifecycle; `shutdown()` closes it together with sessions.
  await shutdownAgents().catch(() => {});
}

export type { ProxyConnection };
