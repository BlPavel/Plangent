import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { closeDb, getDb } from '../../infrastructure/db/schema';
import { createAgent, deleteAgent, getAgent, listAgents, updateAgent, agentPresets, initializeAgentPresets } from '../../core/settings';
import { addEvent, createSession, getSession, history, initSessions } from '../../core/agents/sessions/sessions';
import { addAgentDeletion } from '../../infrastructure/db/migrations/017-agent-deletion';
import { updateAgentCli, agentCliStatus, installAgentCliForAgent } from '../../core/agents';
import { agentCliPath, cliBinDirs } from '../../infrastructure/agents/adapter';
import { DATA_DIR } from '../../infrastructure/paths';

test('Claude API preset exposes a configurable Anthropic-compatible endpoint', () => {
  const presets = agentPresets();
  const claudeApi = presets['claude-api'];
  assert.equal(claudeApi.name, 'Claude API');
  assert.equal(claudeApi.acp_command, presets.claude.acp_command);
  assert.deepEqual(claudeApi.acp_args, presets.claude.acp_args);
  assert.equal(claudeApi.command, '');
  assert.equal(claudeApi.update_command, '');
  assert.equal(claudeApi.env?.ANTHROPIC_BASE_URL, 'https://api.anthropic.com');
  assert.equal(claudeApi.env?.ANTHROPIC_AUTH_TOKEN, '');
  assert.equal(claudeApi.env?.ANTHROPIC_API_KEY, '');
  assert.equal(claudeApi.env?.CLAUDE_CODE_OAUTH_TOKEN, '');
  assert.equal(claudeApi.env?.ANTHROPIC_MODEL, undefined);
  assert.deepEqual(Object.keys(presets).sort(), ['antigravity', 'claude', 'claude-api', 'codex', 'deepseek', 'opencode', 'qwen']);
});

test('macOS preset update installs and launches a CLI from Plangent data', { skip: process.platform !== 'darwin' }, async t => {
  const fixture = await fs.mkdtemp(path.join(os.tmpdir(), 'fake npm '));
  const originalPath = process.env.PATH;
  t.after(async () => {
    if (originalPath === undefined) delete process.env.PATH;
    else process.env.PATH = originalPath;
    closeDb();
    await fs.rm(fixture, { recursive: true, force: true });
  });

  await fs.writeFile(path.join(fixture, 'npm'), [
    '#!/bin/sh',
    'set -eu',
    'test "$1" = install',
    'test "$2" = --global',
    'test "$3" = --prefix',
    'test "$7" = @qwen-code/qwen-code@latest',
    'mkdir -p "$4/bin"',
    'printf "#!/bin/sh\\nprintf updated\\n" > "$4/bin/qwen"',
    'chmod +x "$4/bin/qwen"',
  ].join('\n'), { mode: 0o755 });
  process.env.PATH = agentCliPath(`${fixture}${path.delimiter}${originalPath ?? ''}`);
  const preset = agentPresets().qwen;
  const agent = await createAgent({ name: preset.name, command: preset.command, acp_command: preset.acp_command,
    acp_args: preset.acp_args, update_command: preset.update_command });
  getDb().prepare('INSERT INTO agent_acp_options(agent_id, options, updated_at) VALUES (?,?,?)').run(agent.id, '{}', Date.now());
  assert.deepEqual(await updateAgentCli(agent.id), { cli: { ok: true, output: '' }, adapter: null });
  assert.equal(getDb().prepare('SELECT options FROM agent_acp_options WHERE agent_id=?').get(agent.id), undefined);
  await fs.access(path.join(DATA_DIR, 'agent-cli', 'bin', 'qwen'));
  const { stdout } = await promisify(execFile)('qwen', ['--acp']);
  assert.equal(stdout, 'updated');
});

test('OpenCode preset exposes its native ACP mode and npm install source', () => {
  const preset = agentPresets().opencode;
  assert.equal(preset.name, 'OpenCode');
  assert.equal(preset.acp_command, 'opencode');
  assert.deepEqual(preset.acp_args, ['acp']);
  assert.equal(preset.command, 'opencode');
  assert.equal(preset.update_command, 'npm install -g @opencode/cli@latest');
  assert.equal(preset.layout_profile?.main?.file, 'AGENTS.md');
  assert.equal(preset.layout_profile?.skills?.dir, '.opencode/skills');
  assert.equal(preset.layout_profile?.commands?.dir, '.opencode/commands');
});

test('Antigravity preset configures agy update', () => {
  const preset = agentPresets().antigravity;
  assert.equal(preset.command, 'agy');
  assert.equal(preset.acp_command, 'agy');
  assert.equal(preset.update_command, 'agy update');
  assert.deepEqual(preset.env, { AGY_CLI_DISABLE_AUTO_UPDATE: 'true' });
});

test('managed CLI folders follow the npm layout of each platform', () => {
  const base = path.join(os.tmpdir(), 'agent-cli');
  assert.deepEqual(cliBinDirs('win32', base), [base, path.join(base, 'bin')]);
  assert.deepEqual(cliBinDirs('darwin', base), [path.join(base, 'bin')]);
  assert.deepEqual(cliBinDirs('linux', base), [path.join(base, 'bin')]);
  assert.equal(agentCliPath('/existing').split(path.delimiter).at(-1), '/existing');
});

test('native agents report an install plan; npx adapters do not', async t => {
  t.after(closeDb);
  const native = await createAgent({
    name: 'OpenCode plan', acp_command: 'opencode', acp_args: ['acp'], command: 'opencode',
    update_command: 'npm install -g @opencode/cli@latest',
  });
  const nativeStatus = await agentCliStatus(native);
  assert.equal(nativeStatus.installable, true);
  assert.equal(nativeStatus.package, '@opencode/cli@latest');
  const adapter = await createAgent({
    name: 'Codex adapter plan', acp_command: 'npx', acp_args: ['--yes', '@agentclientprotocol/codex-acp@2.7.0'],
    command: 'codex', update_command: 'npm install -g @openai/codex@latest',
  });
  const adapterStatus = await agentCliStatus(adapter);
  assert.equal(adapterStatus.installable, false);
  const custom = await createAgent({
    name: 'Custom update plan', acp_command: 'opencode', acp_args: ['acp'], command: 'opencode',
    update_command: 'opencode upgrade',
  });
  assert.equal((await agentCliStatus(custom)).installable, false);
});

test('a missing native CLI installs into Plangent data and becomes launchable', async t => {
  const fixture = await fs.mkdtemp(path.join(os.tmpdir(), 'plangent fake npm '));
  t.after(async () => { closeDb(); await fs.rm(fixture, { recursive: true, force: true }); });
  // The fake npm writes the same shim the real one would, so PATH lookup exercises the real layout.
  await fs.writeFile(path.join(fixture, 'fake-npm.cjs'), [
    "const fs = require('node:fs'), path = require('node:path');",
    "const args = process.argv.slice(2), index = args.indexOf('--prefix'), prefix = args[index + 1];",
    "fs.mkdirSync(path.join(prefix, 'bin'), { recursive: true });",
    "if (process.platform === 'win32') fs.writeFileSync(path.join(prefix, 'plangent-fake.cmd'), '@echo off\\r\\n');",
    "else fs.writeFileSync(path.join(prefix, 'bin', 'plangent-fake'), '#!/bin/sh\\nexit 0\\n', { mode: 0o755 });",
  ].join('\n'));
  if (process.platform === 'win32') {
    await fs.writeFile(path.join(fixture, 'npm.cmd'), '@echo off\r\nnode "%~dp0fake-npm.cjs" %*\r\n');
  } else {
    await fs.writeFile(path.join(fixture, 'npm'), '#!/bin/sh\nexec node "$(dirname "$0")/fake-npm.cjs" "$@"\n', { mode: 0o755 });
  }
  const agent = await createAgent({
    name: 'Fake', acp_command: 'plangent-fake', acp_args: [],
    env: { PATH: agentCliPath(`${fixture}${path.delimiter}${process.env.PATH ?? ''}`) },
    use_proxy: false, command: 'plangent-fake', update_command: 'npm install -g plangent-fake@latest',
    layout_profile: null, model: '', reasoning_effort: '', active: true,
  });
  assert.deepEqual((await agentCliStatus(agent)).installed, false);
  await installAgentCliForAgent(agent);
  const installed = await agentCliStatus(agent);
  assert.equal(installed.installed, true);
  assert.equal(installed.state, 'done');
});

test('deleting an agent after run removal clears project defaults and cached options', async t => {
  t.after(closeDb);
  const db = getDb();
  const agent = await createAgent({ name: 'Agent to delete', acp_command: 'node' });
  const other = await createAgent({ name: 'Agent to keep', acp_command: 'node' });
  const insertProject = db.prepare('INSERT INTO projects (id, name, repo_path, default_agent_id) VALUES (?, ?, ?, ?)');
  insertProject.run('delete-project', 'Delete project', '/delete-project', agent.id);
  insertProject.run('keep-project', 'Keep project', '/keep-project', other.id);
  const writeOptions = db.prepare('INSERT INTO agent_acp_options(agent_id, options, updated_at) VALUES (?,?,?)');
  writeOptions.run(agent.id, '{}', Date.now());
  writeOptions.run(other.id, '{}', Date.now());
  assert.equal(db.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name='runs'").get(), undefined);

  assert.equal(await deleteAgent(agent.id), true);
  assert.equal(getAgent(agent.id), null);
  assert.deepEqual(db.prepare('SELECT default_agent_id FROM projects WHERE id=?').get('delete-project'), { default_agent_id: null });
  assert.equal(db.prepare('SELECT options FROM agent_acp_options WHERE agent_id=?').get(agent.id), undefined);
  assert.ok(getAgent(other.id));
  assert.deepEqual(db.prepare('SELECT default_agent_id FROM projects WHERE id=?').get('keep-project'), { default_agent_id: other.id });
  assert.equal((db.prepare('SELECT options FROM agent_acp_options WHERE agent_id=?').get(other.id) as { options: string }).options, '{}');
  assert.equal(await deleteAgent(agent.id), false);
  assert.deepEqual(db.pragma('foreign_key_check'), []);
});

test('soft deletion preserves chats and history, hides the agent and allows a replacement with the same name', async t => {
  t.after(closeDb);
  const db = getDb();
  initSessions();
  const agent = await createAgent({ name: 'Agent with a chat', acp_command: 'node' });
  db.prepare('INSERT INTO projects (id, name, repo_path, default_agent_id) VALUES (?, ?, ?, ?)')
    .run('chat-project', 'Chat project', '/chat-project', agent.id);
  const session = createSession({ project_id: 'chat-project', agent_id: agent.id, role: 'chat', policy: 'ask' });
  addEvent(session.id, 'assistant', { text: 'Saved response' });

  assert.equal(await deleteAgent(agent.id), true);
  assert.equal(getAgent(agent.id), null);
  assert.equal(await updateAgent(agent.id, { active: true }), null);
  assert.ok(!listAgents().some(item => item.id === agent.id));
  assert.ok(!listAgents(true).some(item => item.id === agent.id));
  assert.equal(getSession(session.id).agent_id, agent.id);
  assert.equal(getSession(session.id).metadata.deletedAgentName, agent.name);
  assert.equal(history(session.id)[0].payload.text, 'Saved response');
  assert.deepEqual(db.prepare('SELECT default_agent_id FROM projects WHERE id=?').get('chat-project'), { default_agent_id: null });
  assert.ok(db.prepare('SELECT deleted_at FROM agents WHERE id=?').get(agent.id));
  addAgentDeletion(db);
  addAgentDeletion(db);
  closeDb();
  assert.equal(getAgent(agent.id), null, 'deleted agents stay hidden after reopening the database');
  assert.equal(getSession(session.id).metadata.deletedAgentName, agent.name);
  const replacement = await createAgent({ name: agent.name, acp_command: 'node' });
  assert.notEqual(replacement.id, agent.id);
  assert.equal(replacement.name, agent.name);
  assert.deepEqual(getDb().pragma('foreign_key_check'), []);
});

test('built-in agent presets seed without overwriting existing rows', async t => {
  t.after(closeDb);
  initializeAgentPresets();
  const claude = getAgent('agent-claude');
  const codex = getAgent('agent-codex');
  assert.ok(claude);
  assert.ok(codex);
  assert.equal(claude!.layout_profile?.main?.file, 'CLAUDE.md');
  const created = await createAgent({ name: 'Custom preset test', acp_command: 'node' });
  initializeAgentPresets();
  assert.equal(getAgent(created.id)?.name, 'Custom preset test');
});
