import type { Agent } from '../../../models';
import type { RestrictionRule } from '../../../infrastructure/commands/adapter';
import { presetForAgentId } from '../catalog/presets';
import { enforceAgentProxy } from './env';

function claudeRulePath(pattern: string): string {
  const trimmed = pattern.trim();
  return /^(?:\.{0,2}[\\/]|[A-Za-z]:[\\/]|~)/.test(trimmed) ? trimmed : `./${trimmed}`;
}

/** File deny rules claude-agent-acp forwards to the Claude SDK as permission deny rules. */
function claudeDeniedPaths(rules: RestrictionRule[]): string[] {
  return rules
    .filter(rule => rule.action === 'deny' && (rule.kind === 'read_file' || rule.kind === 'write_file'))
    .map(rule => `${rule.kind === 'read_file' ? 'Read' : 'Edit'}(${claudeRulePath(rule.pattern)})`);
}

/** Session-only settings forwarded by claude-agent-acp to the Claude SDK. */
export function agentSessionSettings(
  agent: Pick<Agent, 'id' | 'command' | 'acp_command' | 'acp_args'> & { use_proxy?: boolean },
  env?: Record<string, string | undefined>,
  rules: RestrictionRule[] = [],
) {
  const claude = presetForAgentId[agent.id] === 'claude'
    || /(?:^|[/\\])claude(?:\.exe)?$/i.test(agent.command)
    || /claude-agent-acp|claude-code-acp/.test([agent.acp_command, ...(agent.acp_args ?? [])].join(' '));
  if (!claude) return {};
  const deny = claudeDeniedPaths(rules);
  return { _meta: { claudeCode: { options: {
    settings: { attribution: { commit: '', pr: '', sessionUrl: false }, includeCoAuthoredBy: false,
      ...(deny.length ? { permissions: { deny } } : {}),
      ...(agent.use_proxy && env?.HTTPS_PROXY ? { env: enforceAgentProxy({}, env.HTTPS_PROXY) } : {}) },
    allowDangerouslySkipPermissions: false,
  } } } };
}
