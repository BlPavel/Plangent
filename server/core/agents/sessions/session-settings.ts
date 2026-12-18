import type { Agent } from '../../../models';
import type { RestrictionRule } from '../../../infrastructure/commands/adapter';
import { enforceAgentProxy } from './env';
import { usesClaudeAdapter, type NativeToolHook } from './native-tool-hook';

const CLAUDE_MEDIATED_TOOLS = ['Bash', 'PowerShell', 'Read', 'Glob', 'Grep', 'LS', 'Edit', 'MultiEdit', 'Write', 'NotebookEdit', 'NotebookRead'];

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
  nativeToolHook?: Pick<NativeToolHook, 'command'>,
) {
  if (!usesClaudeAdapter(agent)) return {};
  const deny = claudeDeniedPaths(rules);
  return { _meta: { claudeCode: { options: {
    settings: { attribution: { commit: '', pr: '', sessionUrl: false }, includeCoAuthoredBy: false,
      // The PreToolUse hook is the primary gate for every native tool. Keep the
      // SDK ask rules only as a fallback when no hook was installed for this
      // session, so an approved hook call never produces a second card.
      permissions: { ...(nativeToolHook ? {} : { ask: [...CLAUDE_MEDIATED_TOOLS] }), ...(deny.length ? { deny } : {}) },
      ...(nativeToolHook ? { hooks: { PreToolUse: [{
        matcher: '.*',
        hooks: [{ type: 'command', command: nativeToolHook.command, timeout: 600 }],
      }] } } : {}),
      ...(agent.use_proxy && env?.HTTPS_PROXY ? { env: enforceAgentProxy({}, env.HTTPS_PROXY) } : {}) },
    allowDangerouslySkipPermissions: false,
  } } } };
}
