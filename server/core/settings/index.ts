export { autoSlotLimit as automaticCommandSlotLimit } from '../../infrastructure/terminal/command-slots';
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
} from '../../infrastructure/settings/adapter';
export type {
  AgentChoice,
  AgentChoiceInput,
  AgentPurpose,
  ExplicitAgentOverride,
} from '../../infrastructure/settings/adapter';
export * from './git-settings';
