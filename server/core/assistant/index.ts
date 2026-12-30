/**
 * Public facade of the global Plangent Assistant.
 *
 * All domain logic (help base, safe inspection, proposal storage, validation
 * and transactional application) lives in Rust (`plangent-assistant` and
 * `AssistantWorkflows`). This module only adapts the native calls, builds the
 * Node docs hooks for applying proposals and publishes the committed state on
 * the WebSocket event stream.
 */
import type {
  AgentSession,
  AssistantAgentOption,
  AssistantSessionCreateBody,
  SettingsProposal,
  SettingsProposalScope,
} from '@contracts';
import type { NativeDocsHooks } from '../../infrastructure/native/addon';
import { validateConfig } from '../../infrastructure/docs-sources/config';
import { hasVerifiedToolInterception } from '../../infrastructure/agents/adapter';
import * as assistantAdapter from '../../infrastructure/assistant/adapter';
import * as workflowsAdapter from '../../infrastructure/workflows/adapter';
import { isDocsSyncRunning } from '../projects';
import { listAgents } from '../settings';
import { broadcast } from '../shared';

export type {
  HelpTopicDocument,
  HelpTopicSummary,
  CreateSettingsProposalInput,
  AssistantMcpConfigOptions,
} from '../../infrastructure/assistant/adapter';

function docsHooks(): NativeDocsHooks {
  return {
    isSyncRunning: projectId => isDocsSyncRunning(projectId),
    validateConfig: configJson => JSON.stringify(validateConfig(JSON.parse(configJson))),
  };
}

/** Agent compatibility metadata for the Assistant agent selector. */
export function listAssistantAgents(): AssistantAgentOption[] {
  return listAgents(false).map(agent => ({
    id: agent.id,
    name: agent.name,
    active: agent.active,
    verified_tool_interception: hasVerifiedToolInterception(agent.id),
  }));
}

// Sessions -------------------------------------------------------------------

export function listSessions(): AgentSession[] {
  return assistantAdapter.listSessions();
}

export function createSession(input: AssistantSessionCreateBody): AgentSession {
  return assistantAdapter.createSession(input);
}

// Help -----------------------------------------------------------------------

export function listHelpTopics() {
  return assistantAdapter.listHelpTopics();
}

export function readHelpTopic(topic: string) {
  return assistantAdapter.readHelpTopic(topic);
}

// Inspection -----------------------------------------------------------------

export function getOverview() {
  return assistantAdapter.getOverview();
}

export function getTargetSettings(scope: SettingsProposalScope, targetId?: string | null) {
  return assistantAdapter.getTargetSettings(scope, targetId);
}

// Proposals ------------------------------------------------------------------

export function listProposals(sessionId?: string | null): SettingsProposal[] {
  return assistantAdapter.listProposals(sessionId);
}

export function createProposal(
  sessionId: string,
  input: assistantAdapter.CreateSettingsProposalInput,
): SettingsProposal {
  const proposal = assistantAdapter.createProposal(sessionId, input);
  broadcast({ type: 'settings_proposal', proposal });
  return proposal;
}

export function rejectProposal(id: string): SettingsProposal {
  const proposal = assistantAdapter.rejectProposal(id);
  broadcast({ type: 'settings_proposal', proposal });
  return proposal;
}

export async function applyProposal(id: string): Promise<SettingsProposal> {
  const outcome = await workflowsAdapter.applySettingsProposal(id, docsHooks());
  if (outcome.outcome === 'stale') {
    broadcast({ type: 'settings_proposal', proposal: outcome.proposal });
    throw Object.assign(new Error(outcome.reason), { code: 'conflict', status: 409 });
  }
  for (const warning of outcome.exclude_warnings) {
    console.error(
      `[assistant] failed to update .git/info/exclude in ${warning.repo_root}: ${warning.message}`,
    );
  }
  broadcast({ type: 'settings_proposal', proposal: outcome.proposal });
  broadcast({
    type: 'settings_changed',
    scope: outcome.proposal.scope,
    targetId: outcome.proposal.target_id,
    areas: outcome.changed_areas,
  });
  return outcome.proposal;
}
