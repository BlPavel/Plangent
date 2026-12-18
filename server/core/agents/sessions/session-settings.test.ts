import test from 'node:test';
import assert from 'node:assert/strict';
import { agentSessionSettings } from './session-settings';
test('Claude sessions disable attribution and bypass; other adapters keep their settings', () => {
  const base = { id: 'custom', command: 'node', acp_command: 'npx', acp_args: [] as string[] };
  for (const agent of [{ ...base, id: 'agent-claude' }, { ...base, command: 'claude' }, { ...base, acp_args: ['@agentclientprotocol/claude-agent-acp@0.84.0'] }]) {
    const options = agentSessionSettings(agent)._meta!.claudeCode.options;
    assert.deepEqual(options.settings.attribution, { commit: '', pr: '', sessionUrl: false });
    assert.equal(options.settings.includeCoAuthoredBy, false);
    assert.equal(options.allowDangerouslySkipPermissions, false);
  }
  assert.deepEqual(agentSessionSettings(base), {});
});

test('Claude programmatic settings pin the proxy over settings.json without forwarding unrelated secrets', () => {
  const agent = { id: 'agent-claude', command: 'claude', acp_command: '', acp_args: [], use_proxy: true };
  const env = { HTTPS_PROXY: 'http://local:123', https_proxy: 'http://local:123', NO_PROXY: 'localhost', OPENAI_API_KEY: 'private' };
  const options = agentSessionSettings(agent, env)._meta!.claudeCode.options;
  assert.equal(options.settings.env!.HTTPS_PROXY, env.HTTPS_PROXY);
  assert.equal(options.settings.env!.https_proxy, env.https_proxy);
  assert.equal(options.settings.env!.NO_PROXY, '127.0.0.1,localhost,::1');
  assert.equal(options.settings.env!.OPENAI_API_KEY, undefined);
  assert.equal(agentSessionSettings({ ...agent, use_proxy: false }, env)._meta!.claudeCode.options.settings.env, undefined);
});

test('only Claude adapters receive file deny rules as SDK permission denies', () => {
  const rules = [
    { id: 'env', kind: 'read_file' as const, pattern: '.env', matchMode: 'glob' as const, action: 'deny' as const, title: 'Secrets' },
    { id: 'migrations', kind: 'write_file' as const, pattern: 'migrations/**', matchMode: 'glob' as const, action: 'deny' as const, title: 'Migrations' },
    { id: 'ask-env', kind: 'read_file' as const, pattern: 'config/**', matchMode: 'glob' as const, action: 'ask' as const, title: 'Ask config' },
    { id: 'command', kind: 'command' as const, pattern: 'deploy', matchMode: 'substring' as const, action: 'deny' as const, title: 'Deploy' },
  ];
  const claude = { id: 'custom', command: 'node', acp_command: 'npx', acp_args: ['@agentclientprotocol/claude-agent-acp@0.108.0'] };
  const options = agentSessionSettings(claude, {}, rules)._meta!.claudeCode.options as {
    settings: { permissions?: { deny?: string[] } };
  };
  assert.deepEqual(options.settings.permissions?.deny, ['Read(./.env)', 'Edit(./migrations/**)']);

  const other = { id: 'custom', command: 'node', acp_command: process.execPath, acp_args: ['mock-agent.mjs'] };
  assert.deepEqual(agentSessionSettings(other, {}, rules), {});
  const permissions = agentSessionSettings(claude, {}, [rules[2]])._meta!.claudeCode.options.settings.permissions;
  assert.equal(permissions.deny, undefined);
  for (const name of ['Read', 'Glob', 'Grep', 'Edit', 'Write', 'Bash', 'PowerShell']) assert.ok(permissions.ask?.includes(name), name);

  const hooked = agentSessionSettings(claude, {}, rules, { command: 'node "hook.cjs"' })._meta!.claudeCode.options.settings as {
    permissions?: { ask?: string[]; deny?: string[] };
    hooks?: { PreToolUse?: { matcher: string; hooks: { type: string; command: string; timeout: number }[] }[] };
  };
  assert.equal(hooked.permissions?.ask, undefined, 'the hook is the single approval gate when installed');
  assert.deepEqual(hooked.permissions?.deny, ['Read(./.env)', 'Edit(./migrations/**)']);
  assert.equal(hooked.hooks?.PreToolUse?.length, 1);
  assert.equal(hooked.hooks?.PreToolUse?.[0].matcher, '.*');
  assert.deepEqual(hooked.hooks?.PreToolUse?.[0].hooks, [{ type: 'command', command: 'node "hook.cjs"', timeout: 600 }]);
});
