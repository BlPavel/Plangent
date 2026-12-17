export { autoSlotLimit as automaticCommandSlotLimit } from '../../infrastructure/commands/adapter';
export { agentProxySettings, saveAgentProxy, agentProxyUrl, checkAgentProxy, shutdownAgentProxy } from './agent-proxy';
export {
  readSetting,
  writeSetting,
  resolveAgentChoice,
  effectiveGitSettings,
  globalGitSettings,
  saveGlobalGitSettings,
  gitAgent,
  reviewAgent,
  fixerAgent,
  conflictAgent,
  orchestratorAgent,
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
export * from './git-settings';
