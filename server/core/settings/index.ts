import { moduleDependencies } from './dependencies';
export { autoSlotLimit as automaticCommandSlotLimit } from '../../infrastructure/terminal/command-slots';
export { agentProxySettings, saveAgentProxy, agentProxyUrl, checkAgentProxy, shutdownAgentProxy } from './agent-proxy';
import * as queries from '../../infrastructure/db/repositories/settings/index';
export function readSetting(key: string) {
  const row = queries.rowSelectAppSettings(key) as { value: string; updated_at: string } | undefined;
  return { value: row?.value ?? '', updated_at: row?.updated_at ?? null };
}
export function writeSetting(key: string, value: string): void {
  queries.writeSettingInsertAppSettings(key, value);
}

import type { getProject, ProjectError } from '../projects';
import { DomainError } from '../../models/domain-error';
import { resolveGitSettings, validateGitSettings, withoutProjectOnly, type GitSettings } from './git-settings';
export * from './git-settings';
/** Explicit choices take precedence over saved choices, purpose settings and project defaults. */
export function resolveAgentChoice(projectId: string, choices: { explicit?: string | null; saved?: string | null; purpose?: 'git' | 'review' | 'conflict' | 'orchestrator' } = {}) {
  const project = moduleDependencies.projects.getProject(projectId);
  const settings = choices.purpose ? effectiveGitSettings(projectId).values : null;
  const purpose = choices.purpose === 'conflict' && !settings?.conflict_agent_id ? 'git' : choices.purpose;
  const configured = settings && purpose ? settings[`${purpose}_agent_id`] : '';
  // A project without its own default agent uses its group's.
  const group = project?.group_id ? moduleDependencies.projects.getProject(project.group_id) : null;
  const agentId = choices.explicit || choices.saved || configured || project?.default_agent_id || group?.default_agent_id || '';
  return { agentId, model: configured === agentId && settings && purpose ? settings[`${purpose}_agent_model`] : '',
    effort: configured === agentId && settings && purpose ? settings[`${purpose}_agent_effort`] : '' };
}
export function effectiveGitSettings(id: string) {
  const project = moduleDependencies.projects.getProject(id);
  if (!project) throw new moduleDependencies.projects.ProjectError('Project not found');
  const own = project.kind === 'group' ? withoutProjectOnly(project.git_settings) : project.git_settings;
  return resolveGitSettings(project.group_id ? moduleDependencies.projects.getProject(project.group_id)?.git_settings : {}, own, globalGitSettings());
}

/** App-wide git settings («Настройки»): the level under every group and project. */
export function globalGitSettings(): Partial<GitSettings> {
  const row = queries.rowSelectAppSettings2() as { value: string } | undefined;
  try { return row ? validateGitSettings(JSON.parse(row.value)) : {}; } catch { return {}; }
}
export function saveGlobalGitSettings(value: unknown) {
  let settings: Partial<GitSettings>;
  try { settings = validateGitSettings(value); } catch (error) { throw new moduleDependencies.projects.ProjectError((error as Error).message); }
  queries.saveGlobalGitSettingsInsertAppSettings(JSON.stringify(settings));
  return settings;
}

/** Who does the git work (commit messages, commit split, MR description): the configured agent, else the project's. */
export function gitAgent(id: string) { return configuredAgent(id, 'git', 'Выберите агента для коммитов и МР в настройках'); }
/** Who reviews code with the developer: the configured review agent, else the project's. */
export function reviewAgent(id: string, explicit?: { agentId?: string; model?: string; effort?: string }) {
  const choice = resolveAgentChoice(id, { purpose: 'review', explicit: explicit?.agentId });
  if (!choice.agentId) throw new DomainError('Выберите агента для ревью в настройках проекта');
  // A model or reasoning picked for this review wins over the configured ones.
  return { agentId: choice.agentId, model: explicit?.model || choice.model, effort: explicit?.effort || choice.effort };
}
/** Who resolves merge/rebase conflicts: the configured conflict agent, else the git agent, else the project's. */
export function conflictAgent(id: string) {
  const choice = resolveAgentChoice(id, { purpose: 'conflict' });
  if (!choice.agentId) throw new DomainError('Выберите агента для конфликтов в настройках');
  return choice;
}
/** Who supervises stuck queue steps: the configured orchestrator agent, else the project's default. */
export function orchestratorAgent(id: string, explicit?: { agentId?: string; model?: string; effort?: string }): { agentId: string; model: string; effort: string } {
  const choice = resolveAgentChoice(id, { purpose: 'orchestrator', explicit: explicit?.agentId });
  if (!choice.agentId) throw new DomainError('Выберите агента для оркестратора очереди в настройках');
  // An explicit empty string picks the agent's own default; an omitted field inherits the project choice.
  return {
    agentId: choice.agentId,
    model: explicit?.model !== undefined ? explicit.model : choice.model,
    effort: explicit?.effort !== undefined ? explicit.effort : choice.effort,
  };
}
function configuredAgent(id: string, kind: 'git' | 'review', missing: string): { agentId: string; model: string; effort: string } {
  const choice = resolveAgentChoice(id, { purpose: kind });
  if (!choice.agentId) throw new DomainError(missing);
  return choice;
}

export { configureDependencies as configureSettingsDependencies } from './dependencies';
