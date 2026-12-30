export { autoSlotLimit as automaticCommandSlotLimit } from '../../infrastructure/commands/adapter';
export { agentProxySettings, saveAgentProxy, agentProxyUrl, checkAgentProxy, shutdownAgentProxy } from './agent-proxy';
export {
  readSetting,
  writeSetting,
  agentPresets,
  presetForAgentId,
  initializeAgentPresets,
  listAgents,
  listAllAgents,
  getAgent,
  createAgent,
  updateAgent,
  deleteAgent,
  resolveAgentChoice,
  effectiveGitSettings,
  globalGitSettings,
  saveGlobalGitSettings,
  gitAgent,
  reviewAgent,
  fixerAgent,
  conflictAgent,
  orchestratorAgent,
  queueAgent,
  listRestrictionRules,
  effectiveRestrictionRules,
  createRestrictionRule,
  updateRestrictionRule,
  deleteRestrictionRule,
  setRestrictionRuleExcluded,
  detachRestrictionRule,
} from '../../infrastructure/settings/adapter';
export type {
  AgentChoice,
  AgentChoiceInput,
  AgentInput,
  AgentPatch,
  AgentPurpose,
  ExplicitAgentOverride,
  RestrictionAction,
  RestrictionKind,
  RestrictionMatchMode,
  RestrictionRuleInput,
  RestrictionRuleOverrides,
  RestrictionRuleRecord,
  RestrictionScope,
  ResolvedRestrictionRule,
} from '../../infrastructure/settings/adapter';
export { configureSettingsDependencies, isRestrictionChat, isGlobalRestrictionChat, buildRestrictionProposal, buildAssistantRestrictionProposal, resolveRestrictionProposal } from './restriction-proposals';
export { createRestrictionChatContext, cleanupRestrictionChatDirectory } from './restriction-chat-context';
export type { RestrictionChatContextHelpers } from './restriction-chat-context';
export * from './git-settings';
export * from './library';
