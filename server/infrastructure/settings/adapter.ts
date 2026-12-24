/**
 * Connection of the native settings addon to the Node server.
 *
 * The `NativeSettings` handle delegates to the shared `NativeRuntime`; all
 * storage, inheritance, validation, agent selection and proxy encryption live
 * in `plangent-settings`. Cross-domain reads of projects are resolved natively
 * in `plangent-node`, so there is no Node callback composition anymore.
 *
 * Native failures are restored as the public error classes existing callers
 * handle: `ProjectError` where the former Node implementation threw it,
 * `DomainError` for a missing role agent, `SecretVaultError` for an unavailable
 * vault and plain `Error` for validation and other failures.
 */
import type { Agent, AgentPreset, GitSettings, LayoutProfile } from '@contracts';
import type { AgentProxySettings, ProxyConnection } from '../../models/agent-proxy';
import { DomainError } from '../../models/domain-error';
import { ProjectError } from '../../models/project-error';
import { getSecretVault, SecretVaultError } from '../secrets';
import { loadNativeAddon } from '../native/addon';
import type {
  NativeCallResult,
  NativeError,
  NativeExternalVaultCallbacks,
  NativeSettings,
} from '../native/addon';
import { ensureNativeRuntime, nativeVaultSyncCallbacks } from '../native/runtime';

export interface AppSetting {
  value: string;
  updated_at: string | null;
}

export type AgentPurpose = 'git' | 'review' | 'fixer' | 'conflict' | 'orchestrator' | 'queue';

export interface AgentChoiceInput {
  explicit?: string | null;
  saved?: string | null;
  purpose?: AgentPurpose;
}

export interface ExplicitAgentOverride {
  agentId?: string;
  model?: string;
  effort?: string;
}

export interface AgentChoice {
  agentId: string;
  model: string;
  effort: string;
}

export type GitSettingSource = 'project' | 'group' | 'global' | 'default';

export interface ResolvedGitSettings {
  values: GitSettings;
  sources: Record<keyof GitSettings, GitSettingSource>;
}

export interface SavedAgentProxy {
  settings: AgentProxySettings;
  connection: ProxyConnection | null;
}

export type AgentInput = Partial<Omit<Agent, 'id' | 'created_at'>> & { name: string };
export type AgentPatch = Partial<Omit<Agent, 'id' | 'created_at'>>;

export type RestrictionScope = 'global' | 'group' | 'project';
export type RestrictionKind = 'command' | 'read_file' | 'write_file';
export type RestrictionMatchMode = 'glob' | 'substring' | 'regex';
export type RestrictionAction = 'ask' | 'deny';

export interface RestrictionRuleRecord {
  id: string;
  scope: RestrictionScope;
  target_id: string | null;
  excluded: string[];
  detached_from: string | null;
  kind: RestrictionKind;
  pattern: string;
  match_mode: RestrictionMatchMode;
  action: RestrictionAction;
  enabled: boolean;
  title: string;
  description: string;
  created_at: string;
  updated_at: string;
}

export interface ResolvedRestrictionRule {
  rule: RestrictionRuleRecord;
  origin: RestrictionScope;
}

export interface RestrictionRuleInput {
  scope: RestrictionScope;
  target_id: string | null;
  kind: RestrictionKind;
  pattern: string;
  match_mode: RestrictionMatchMode;
  action: RestrictionAction;
  enabled: boolean;
  title: string;
  description: string;
}

export interface RestrictionRuleOverrides {
  kind?: RestrictionKind;
  pattern?: string;
  match_mode?: RestrictionMatchMode;
  action?: RestrictionAction;
  enabled?: boolean;
  title?: string;
  description?: string;
}

let instance: NativeSettings | undefined;

function native(): NativeSettings {
  instance ??= new (loadNativeAddon().NativeSettings)();
  return instance;
}

function settingsRuntime(): NativeSettings {
  ensureNativeRuntime();
  return native();
}

function payload(value: unknown): string {
  return JSON.stringify(value === undefined ? null : value);
}

function partialPayload(value: unknown): string {
  return JSON.stringify(value ?? {});
}

function explicitPayload(explicit: ExplicitAgentOverride | undefined): string | null {
  return explicit === undefined || explicit === null ? null : JSON.stringify(explicit);
}

function activeVaultCallbacks(): NativeExternalVaultCallbacks | undefined {
  try {
    return nativeVaultSyncCallbacks(getSecretVault());
  } catch {
    // Without an active JS vault the shared runtime uses its default native
    // vault; explicit `vault_unavailable` results still cross unchanged.
    return undefined;
  }
}

interface RestoreMode {
  projectCodes?: ReadonlyArray<string>;
}

function restoreError(failure: NativeError | null | undefined, mode: RestoreMode = {}): Error {
  const error: NativeError = failure ?? {
    code: 'internal',
    message: 'Settings operation failed',
    status: 500,
  };
  if (error.code === 'agent_not_configured') return new DomainError(error.message, error.status || 400);
  if (error.code === 'conflict') return new DomainError(error.message, error.status || 409);
  if (error.code === 'vault_unavailable') return new SecretVaultError();
  if (mode.projectCodes?.includes(error.code)) return new ProjectError(error.message);
  return Object.assign(new Error(error.message), { code: error.code, status: error.status });
}

function decode<T>(result: NativeCallResult, mode: RestoreMode = {}): T {
  if (!result.ok) throw restoreError(result.error, mode);
  return (result.json ? JSON.parse(result.json) : null) as T;
}

// ---------------------------------------------------------------------------
// Static Git settings helpers (no database required)

export function defaultGitSettings(): GitSettings {
  return resolveGitSettings({}, {}, {}).values;
}

export function withoutProjectOnly(settings: Partial<GitSettings> = {}): Partial<GitSettings> {
  return decode(native().withoutProjectOnly(partialPayload(settings)));
}

export function resolveGitSettings(
  groupSettings: Partial<GitSettings> = {},
  project: Partial<GitSettings> = {},
  global: Partial<GitSettings> = {},
): ResolvedGitSettings {
  return decode(native().resolveGitSettings(
    partialPayload(groupSettings),
    partialPayload(project),
    partialPayload(global),
  ));
}

export function parsePortSetting(entry: string): { name: string; port: number } {
  return decode(native().parsePortSetting(entry));
}

export function validateGitSettings(value: unknown): Partial<GitSettings> {
  return decode(native().validateGitSettings(payload(value)));
}

// ---------------------------------------------------------------------------
// App settings and hierarchical Git settings

export function readSetting(key: string): AppSetting {
  return decode(settingsRuntime().readSetting(key));
}

export function writeSetting(key: string, value: string): void {
  decode(settingsRuntime().writeSetting(key, value));
}

export function globalGitSettings(): Partial<GitSettings> {
  return decode(settingsRuntime().globalGitSettings());
}

export function saveGlobalGitSettings(value: unknown): Partial<GitSettings> {
  return decode(
    settingsRuntime().saveGlobalGitSettings(payload(value)),
    { projectCodes: ['validation'] },
  );
}

export function effectiveGitSettings(projectId: string): ResolvedGitSettings {
  return decode(
    settingsRuntime().effectiveGitSettings(projectId),
    { projectCodes: ['validation', 'not_found'] },
  );
}

// ---------------------------------------------------------------------------
// Agent catalog and presets

function normalizeLayoutProfile(profile: LayoutProfile | null | undefined): LayoutProfile | null {
  if (!profile) return null;
  const slot = (value: LayoutProfile['skills']) => {
    if (!value) return undefined;
    return {
      ...value,
      ...(value.asSkill ? { asSkill: true } : {}),
      ...(value.asMerged ? { asMerged: true } : {}),
    };
  };
  const skills = slot(profile.skills);
  const commands = slot(profile.commands);
  return {
    ...(skills ? { skills } : {}),
    ...(commands ? { commands } : {}),
    ...(profile.main ? { main: profile.main } : {}),
  };
}

function normalizeAgent(record: Agent): Agent {
  return {
    ...record,
    layout_profile: normalizeLayoutProfile(record.layout_profile),
  };
}

export function agentPresets(): Record<string, AgentPreset> {
  const presets = decode<Array<AgentPreset & { id: string }>>(native().agentPresets());
  const result: Record<string, AgentPreset> = {};
  for (const entry of presets) {
    const { id, ...preset } = entry;
    result[id] = {
      name: preset.name,
      acp_command: preset.acp_command,
      acp_args: preset.acp_args,
      ...(preset.env && Object.keys(preset.env).length ? { env: preset.env } : {}),
      command: preset.command,
      update_command: preset.update_command,
      layout_profile: normalizeLayoutProfile(preset.layout_profile),
    };
  }
  return result;
}

/** Preset of a seeded built-in agent id (`agent-claude`, `agent-codex`). */
export function presetForAgentId(agentId: string): AgentPreset | undefined {
  const key = agentId === 'agent-claude' ? 'claude' : agentId === 'agent-codex' ? 'codex' : undefined;
  return key ? agentPresets()[key] : undefined;
}

export function initializeAgentPresets(): void {
  decode<null>(settingsRuntime().initializeAgentPresets());
}

export function listAgents(activeOnly = false): Agent[] {
  return decode<Agent[]>(settingsRuntime().listAgents(activeOnly)).map(normalizeAgent);
}

/** Includes soft-deleted rows so library sync can clean files installed for old layouts. */
export function listAllAgents(): Agent[] {
  return decode<Agent[]>(settingsRuntime().listAllAgents()).map(normalizeAgent);
}

export function getAgent(id: string): Agent | null {
  return decode<Agent | null>(settingsRuntime().getAgent(id));
}

export function createAgent(input: AgentInput): Agent {
  return normalizeAgent(decode<Agent>(settingsRuntime().createAgent(payload(input))));
}

export async function updateAgent(id: string, patch: AgentPatch): Promise<Agent | null> {
  const updated = decode<Agent | null>(await settingsRuntime().updateAgent(id, payload(patch)));
  return updated ? normalizeAgent(updated) : null;
}

export async function deleteAgent(id: string): Promise<boolean> {
  return decode<boolean>(await settingsRuntime().deleteAgent(id));
}

// ---------------------------------------------------------------------------
// Agent selection by role

export function resolveAgentChoice(
  projectId: string,
  choices: AgentChoiceInput = {},
): AgentChoice {
  return decode(
    settingsRuntime().resolveAgentChoice(projectId, payload(choices)),
    { projectCodes: ['not_found'] },
  );
}

export function gitAgent(projectId: string): AgentChoice {
  return decode(settingsRuntime().gitAgent(projectId), { projectCodes: ['not_found'] });
}

export function reviewAgent(
  projectId: string,
  explicit?: ExplicitAgentOverride,
): AgentChoice {
  return decode(
    settingsRuntime().reviewAgent(projectId, explicitPayload(explicit)),
    { projectCodes: ['not_found'] },
  );
}

export function fixerAgent(
  projectId: string,
  explicit?: ExplicitAgentOverride,
): AgentChoice {
  return decode(
    settingsRuntime().fixerAgent(projectId, explicitPayload(explicit)),
    { projectCodes: ['not_found'] },
  );
}

export function conflictAgent(projectId: string): AgentChoice {
  return decode(settingsRuntime().conflictAgent(projectId), { projectCodes: ['not_found'] });
}

export function orchestratorAgent(
  projectId: string,
  explicit?: ExplicitAgentOverride,
): AgentChoice {
  return decode(
    settingsRuntime().orchestratorAgent(projectId, explicitPayload(explicit)),
    { projectCodes: ['not_found'] },
  );
}

export function queueAgent(
  projectId: string,
  explicit?: ExplicitAgentOverride,
): AgentChoice {
  return decode(
    settingsRuntime().queueAgent(projectId, explicitPayload(explicit)),
    { projectCodes: ['not_found'] },
  );
}

// ---------------------------------------------------------------------------
// Agent proxy configuration

export function agentProxySettings(): AgentProxySettings {
  return decode(settingsRuntime().agentProxySettings());
}

export function agentProxyConnection(): ProxyConnection {
  return decode(settingsRuntime().agentProxyConnection(activeVaultCallbacks()));
}

export function saveAgentProxy(input: unknown): SavedAgentProxy {
  return decode(settingsRuntime().saveAgentProxy(payload(input), activeVaultCallbacks()));
}

// ---------------------------------------------------------------------------
// Agent restriction rules

export function listRestrictionRules(
  scope: RestrictionScope,
  targetId?: string | null,
): ResolvedRestrictionRule[] {
  return decode(settingsRuntime().listRestrictionRules(scope, targetId ?? null));
}

export function effectiveRestrictionRules(projectId: string): ResolvedRestrictionRule[] {
  return decode(settingsRuntime().effectiveRestrictionRules(projectId));
}

export function createRestrictionRule(input: RestrictionRuleInput): RestrictionRuleRecord {
  return decode(settingsRuntime().createRestrictionRule(payload(input)));
}

export function updateRestrictionRule(
  id: string,
  input: RestrictionRuleInput,
): RestrictionRuleRecord {
  return decode(settingsRuntime().updateRestrictionRule(id, payload(input)));
}

export function deleteRestrictionRule(id: string): void {
  decode(settingsRuntime().deleteRestrictionRule(id));
}

export function setRestrictionRuleExcluded(
  ruleId: string,
  projectId: string,
  excluded: boolean,
): RestrictionRuleRecord {
  return decode(settingsRuntime().setRestrictionRuleExcluded(ruleId, projectId, excluded));
}

export function detachRestrictionRule(
  ruleId: string,
  projectId: string,
  overrides?: RestrictionRuleOverrides,
): RestrictionRuleRecord {
  const overridesJson = overrides === undefined ? null : JSON.stringify(overrides);
  return decode(settingsRuntime().detachRestrictionRule(ruleId, projectId, overridesJson));
}

export { restoreError as restoreSettingsError };
