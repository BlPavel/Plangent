import type { GitSettings } from '@contracts';
import * as adapter from '../../infrastructure/settings/adapter';

export type { GitSettings } from '@contracts';
export type { GitSettingSource, ResolvedGitSettings } from '../../infrastructure/settings/adapter';

export const defaultGitSettings: GitSettings = adapter.defaultGitSettings();

/** A group has no repository: the base branch and the people on merge requests are each project's own. */
export function withoutProjectOnly(settings: Partial<GitSettings> = {}): Partial<GitSettings> {
  return adapter.withoutProjectOnly(settings);
}

/** Nearest wins: the project, its group, the app-wide values from «Настройки», the built-in defaults. */
export function resolveGitSettings(
  groupSettings: Partial<GitSettings> = {},
  project: Partial<GitSettings> = {},
  global: Partial<GitSettings> = {},
) {
  return adapter.resolveGitSettings(groupSettings, project, global);
}

/** «PORT=3001»: an environment variable and the port it has in the main folder. */
export function parsePortSetting(entry: string): { name: string; port: number } {
  return adapter.parsePortSetting(entry);
}

export function validateGitSettings(value: unknown): Partial<GitSettings> {
  return adapter.validateGitSettings(value);
}
