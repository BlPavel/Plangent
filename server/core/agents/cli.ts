import type { AgentCliStatus, AgentLimits } from '@contracts';
import * as agents from '../../infrastructure/agents/adapter';
import type { AgentUpdateResult } from '../../infrastructure/agents/adapter';
import { APP_VERSION } from '../shared';

export type { AgentUpdateResult } from '../../infrastructure/agents/adapter';
export { AgentCliMissingError } from '../../infrastructure/agents/adapter';
export type { AgentInstallPlan } from '../../infrastructure/agents/adapter';

export async function agentCliStatus(agent: { id: string }): Promise<AgentCliStatus> {
  return agents.cliStatus(agent.id);
}

export async function installAgentCliForAgent(agent: { id: string }): Promise<void> {
  return agents.installAgentCli(agent.id);
}

export async function updateAgentCli(agentId: string): Promise<AgentUpdateResult> {
  return agents.updateAgentCli(agentId);
}

export async function agentLimits(agentId: string, force = false): Promise<AgentLimits> {
  return agents.agentLimits(agentId, force, APP_VERSION);
}
