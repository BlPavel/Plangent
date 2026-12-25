import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { RestrictionRuleInput, RestrictionRuleRecord } from '../../../core/settings';

const cliSmokeEnabled = process.env.PLANGENT_RESTRICTION_CLI_TESTS === '1';

interface FsReply {
  ok: boolean;
  result?: { content?: string };
  error?: string;
}

function installedClaudeAdapter(): string | undefined {
  const adapters = path.resolve('data/adapters');
  if (!fs.existsSync(adapters)) return undefined;
  const folder = fs.readdirSync(adapters)
    .filter(name => name.startsWith('@agentclientprotocol+claude-agent-acp@'))
    .sort((a, b) => b.localeCompare(a, undefined, { numeric: true }))[0];
  if (!folder) return undefined;
  const packageDir = path.join(adapters, folder, 'node_modules', '@agentclientprotocol', 'claude-agent-acp');
  try {
    const pkg = JSON.parse(fs.readFileSync(path.join(packageDir, 'package.json'), 'utf8')) as { bin?: string | Record<string, string> };
    const bin = typeof pkg.bin === 'string' ? pkg.bin : pkg.bin?.['claude-agent-acp'] ?? Object.values(pkg.bin ?? {})[0];
    return bin ? path.join(packageDir, bin) : undefined;
  } catch {
    return undefined;
  }
}

test('agent sessions enforce plangent-commands restrictions across permissions, shell commands and ACP fs', { timeout: 120000 }, async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-restrictions-'));
  process.env.PLANGENT_DATA_DIR = root;
  const previousToken = process.env.PLANGENT_UI_TOKEN;
  const previousViteToken = process.env.VITE_PLANGENT_UI_TOKEN;
  await import('../../../core-services');
  const api = await import('../../../core/agents');
  const host = await import('../../../core/agents/sessions/host');
  const repository = await import('../../../core/agents/sessions/sessions');
  const { createProject } = await import('../../../core/projects');
  const settings = await import('../../../core/settings');
  const { closeDb } = await import('../../../infrastructure/db/schema');

  repository.initSessions();
  host.configureSessionHost({ mcp: () => [] });
  const repoRoot = path.join(root, 'repo');
  fs.mkdirSync(path.join(repoRoot, 'server', 'migrations'), { recursive: true });
  const project = createProject({ name: 'Restrictions', repo_path: repoRoot });
  const agent = await api.createAgent({
    name: 'Mock restrictions',
    command: process.execPath,
    acp_command: process.execPath,
    acp_args: [path.resolve('server/tests/support/mock-shared-acp-agent.mjs')],
  });
  const session = repository.createSession({ project_id: project.id, agent_id: agent.id, role: 'chat', policy: 'allow-all' });
  const sessionId = session.id;
  const envPath = path.join(repoRoot, '.env');
  const notesPath = path.join(repoRoot, 'notes.txt');
  const migrationPath = path.join(repoRoot, 'server', 'migrations', '001.sql');
  fs.writeFileSync(envPath, 'SECRET=top-secret\nLINE2\n');
  fs.writeFileSync(notesPath, 'one\ntwo\nthree\n');
  fs.writeFileSync(migrationPath, 'original\n');

  const history = () => repository.history(sessionId);
  const turnEnds = () => history().filter(event => event.type === 'turn_end').length;
  const assistantCount = () => history().filter(event => event.type === 'assistant').length;
  const permissionEvents = () => history().filter(event => event.type === 'permission');
  async function until(check: () => boolean, timeoutMs = 10000): Promise<void> {
    const deadline = Date.now() + timeoutMs;
    while (!check()) {
      if (Date.now() > deadline) throw new Error('Timed out: ' + JSON.stringify(host.snapshot(sessionId)));
      await new Promise(resolve => setTimeout(resolve, 25));
    }
  }
  const addRule = (input: Pick<RestrictionRuleInput, 'kind' | 'pattern' | 'match_mode' | 'action' | 'title'>): RestrictionRuleRecord =>
    settings.createRestrictionRule({ scope: 'project', target_id: project.id, ...input, enabled: true, description: '' });
  const updateRule = (record: RestrictionRuleRecord, changes: Partial<RestrictionRuleInput>): RestrictionRuleRecord =>
    settings.updateRestrictionRule(record.id, {
      scope: record.scope, target_id: record.target_id, kind: record.kind, pattern: record.pattern,
      match_mode: record.match_mode, action: record.action, enabled: record.enabled, title: record.title,
      description: record.description, ...changes,
    });
  async function beginPrompt(text: string): Promise<number> {
    const ends = turnEnds();
    await host.sendPrompt(sessionId, [{ type: 'text', text }]);
    return ends;
  }
  async function waitTurnEnd(ends: number): Promise<void> {
    await until(() => turnEnds() > ends && repository.getSession(sessionId).status === 'ready');
  }
  async function lastResponse(before: number): Promise<string> {
    const messages = history().filter(event => event.type === 'assistant');
    assert.ok(messages.length > before, 'mock agent must reply');
    return String(messages.at(-1)!.payload.text ?? '');
  }
  async function promptAwait(text: string): Promise<string> {
    const before = assistantCount();
    const ends = await beginPrompt(text);
    await waitTurnEnd(ends);
    return lastResponse(before);
  }
  async function startPendingPrompt(text: string) {
    const before = assistantCount();
    const ends = await beginPrompt(text);
    await until(() => host.snapshot(sessionId).permissions.length === 1);
    const pending = host.snapshot(sessionId).permissions[0];
    const event = permissionEvents().at(-1)!;
    return { before, ends, pending, event };
  }
  async function answerPending(pending: { before: number; ends: number; pending: { permissionId: string } }, optionId: string): Promise<string> {
    host.answerPermission(sessionId, pending.pending.permissionId, optionId);
    await waitTurnEnd(pending.ends);
    return lastResponse(pending.before);
  }

  try {
    await host.startSession(sessionId);

    await t.test('native permissions use ask and deny rules under allow-all and expose only rule metadata', async () => {
      const rule = addRule({ kind: 'command', pattern: 'session', match_mode: 'substring', action: 'ask', title: 'Confirm mock permission' });
      let ends = await beginPrompt('permission');
      await until(() => host.snapshot(sessionId).permissions.length === 1);
      const pending = host.snapshot(sessionId).permissions[0];
      const event = permissionEvents().at(-1)!;
      assert.deepEqual(event.payload.restrictionRule, { id: rule.id, title: 'Confirm mock permission', kind: 'command', action: 'ask' });
      assert.deepEqual(Object.keys(event.payload.restrictionRule as object).sort(), ['action', 'id', 'kind', 'title']);
      assert.equal('pattern' in (event.payload.restrictionRule as Record<string, unknown>), false);
      host.answerPermission(sessionId, pending.permissionId, 'yes');
      await waitTurnEnd(ends);

      updateRule(rule, { action: 'deny', title: 'Deny mock permission' });
      const beforePermissions = permissionEvents().length;
      const reply = await promptAwait('permission');
      assert.equal(host.snapshot(sessionId).permissions.length, 0);
      assert.match(reply, /"kind":"reject_once"|"optionId":"no"/);
      assert.match(reply, /Deny mock permission/);
      assert.equal(permissionEvents().length, beforePermissions);
      settings.deleteRestrictionRule(rule.id);
    });

    await t.test('ACP fs callbacks evaluate read and write rules on each call and honor line limits', async () => {
      const readRule = addRule({ kind: 'read_file', pattern: '.env', match_mode: 'glob', action: 'ask', title: 'Read env rule' });
      let pending = await startPendingPrompt('fs:read:' + JSON.stringify({ path: envPath }));
      assert.deepEqual(pending.event.payload.restrictionRule, { id: readRule.id, title: 'Read env rule', kind: 'read_file', action: 'ask' });
      assert.equal('pattern' in (pending.event.payload.restrictionRule as object), false);
      let reply: FsReply = JSON.parse(await answerPending(pending, 'allow'));
      assert.equal(reply.ok, true);
      assert.equal(reply.result?.content, 'SECRET=top-secret\nLINE2\n');

      updateRule(readRule, { action: 'deny', title: 'Deny env rule' });
      const beforeDenied = permissionEvents().length;
      reply = JSON.parse(await promptAwait('fs:read:' + JSON.stringify({ path: envPath }))) as FsReply;
      assert.equal(reply.ok, false);
      assert.match(String(reply.error), /access denied/i);
      assert.match(String(reply.error), /Deny env rule/);
      assert.equal(permissionEvents().length, beforeDenied);
      assert.equal(host.snapshot(sessionId).permissions.length, 0);
      settings.deleteRestrictionRule(readRule.id);

      reply = JSON.parse(await promptAwait('fs:read:' + JSON.stringify({ path: envPath }))) as FsReply;
      assert.equal(reply.ok, true);
      assert.equal(reply.result?.content, 'SECRET=top-secret\nLINE2\n');
      const lines = JSON.parse(await promptAwait('fs:read:' + JSON.stringify({ path: notesPath, line: 2, limit: 1 }))) as FsReply;
      assert.equal(lines.ok, true);
      assert.equal(lines.result?.content, 'two');

      const writeRule = addRule({ kind: 'write_file', pattern: 'notes.txt', match_mode: 'glob', action: 'ask', title: 'Write notes rule' });
      pending = await startPendingPrompt('fs:write:' + JSON.stringify({ path: notesPath, content: 'updated by ask' }));
      assert.deepEqual(pending.event.payload.restrictionRule, { id: writeRule.id, title: 'Write notes rule', kind: 'write_file', action: 'ask' });
      reply = JSON.parse(await answerPending(pending, 'reject')) as FsReply;
      assert.equal(reply.ok, false);
      assert.match(String(reply.error), /access denied/i);
      assert.equal(fs.readFileSync(notesPath, 'utf8'), 'one\ntwo\nthree\n');

      pending = await startPendingPrompt('fs:write:' + JSON.stringify({ path: notesPath, content: 'updated by ask' }));
      reply = JSON.parse(await answerPending(pending, 'allow')) as FsReply;
      assert.equal(reply.ok, true);
      assert.equal(fs.readFileSync(notesPath, 'utf8'), 'updated by ask');

      updateRule(writeRule, { action: 'deny', title: 'Deny notes rule' });
      reply = JSON.parse(await promptAwait('fs:write:' + JSON.stringify({ path: notesPath, content: 'denied write' }))) as FsReply;
      assert.equal(reply.ok, false);
      assert.match(String(reply.error), /access denied/i);
      assert.equal(fs.readFileSync(notesPath, 'utf8'), 'updated by ask');
      settings.deleteRestrictionRule(writeRule.id);

      reply = JSON.parse(await promptAwait('fs:write:' + JSON.stringify({ path: notesPath, content: 'allowed write' }))) as FsReply;
      assert.equal(reply.ok, true);
      assert.equal(fs.readFileSync(notesPath, 'utf8'), 'allowed write');
    });

    await t.test('run_command resolves restriction paths against its actual cwd, strips UI tokens and reads logs', async () => {
      const readRule = addRule({ kind: 'read_file', pattern: '.env', match_mode: 'glob', action: 'ask', title: 'Shell read env' });
      const writeRule = addRule({ kind: 'write_file', pattern: 'migrations/**', match_mode: 'glob', action: 'ask', title: 'Shell write migrations' });
      const holdEnds = turnEnds();
      await host.sendPrompt(sessionId, [{ type: 'text', text: 'hold' }]);
      await until(() => repository.getSession(sessionId).status === 'thinking');
      await until(() => {
        try { host.captureTurn(sessionId); return true; } catch { return false; }
      });

      const readCall = api.runSessionCommand(repository.getSession(sessionId),
        { command: `node -e "require('fs').readFileSync('../.env')"`, cwd: 'server' }, new AbortController().signal);
      const readRejected = assert.rejects(readCall, /did not allow/);
      await until(() => host.snapshot(sessionId).permissions.length === 1);
      const readPending = host.snapshot(sessionId).permissions[0];
      const readEvent = permissionEvents().at(-1)!;
      assert.deepEqual(readEvent.payload.restrictionRule, { id: readRule.id, title: 'Shell read env', kind: 'read_file', action: 'ask' });
      assert.equal('pattern' in (readEvent.payload.restrictionRule as object), false);
      host.answerPermission(sessionId, readPending.permissionId, 'reject');
      await readRejected;

      const afterRejectEvents = permissionEvents().length;
      await assert.rejects(api.runSessionCommand(repository.getSession(sessionId),
        { command: `node -e "require('fs').readFileSync('../.env')"`, cwd: 'server' }, new AbortController().signal),
        /Operation denied by restriction rule «Shell read env».*did not allow/);
      assert.equal(permissionEvents().length, afterRejectEvents, 'a rejected ask rule must not ask again in the same turn');
      assert.equal(host.snapshot(sessionId).permissions.length, 0);

      const writeCall = api.runSessionCommand(repository.getSession(sessionId),
        { command: 'echo changed >> migrations/001.sql', cwd: 'server' }, new AbortController().signal);
      const writeRejected = assert.rejects(writeCall, /did not allow/);
      await until(() => host.snapshot(sessionId).permissions.length === 1);
      const writePending = host.snapshot(sessionId).permissions[0];
      const writeEvent = permissionEvents().at(-1)!;
      assert.deepEqual(writeEvent.payload.restrictionRule, { id: writeRule.id, title: 'Shell write migrations', kind: 'write_file', action: 'ask' });
      host.answerPermission(sessionId, writePending.permissionId, 'reject');
      await writeRejected;
      assert.equal(fs.readFileSync(migrationPath, 'utf8'), 'original\n');
      settings.deleteRestrictionRule(readRule.id);
      settings.deleteRestrictionRule(writeRule.id);

      const denyRule = addRule({ kind: 'command', pattern: 'forbidden-run', match_mode: 'substring', action: 'deny', title: 'Forbidden shell run' });
      const beforeDenied = permissionEvents().length;
      await assert.rejects(api.runSessionCommand(repository.getSession(sessionId), { command: 'echo forbidden-run' }), /Forbidden shell run/);
      assert.equal(permissionEvents().length, beforeDenied);
      settings.deleteRestrictionRule(denyRule.id);

      process.env.PLANGENT_UI_TOKEN = 'secret-token';
      process.env.VITE_PLANGENT_UI_TOKEN = 'secret-vite';
      const envResult = await api.runSessionCommand(repository.getSession(sessionId), {
        command: `node -e "console.log(JSON.stringify([process.env.PLANGENT_UI_TOKEN, process.env.VITE_PLANGENT_UI_TOKEN]))"`,
        heavy: false,
      });
      assert.equal(envResult.status, 'ok', JSON.stringify(envResult));
      const visibleTokens = JSON.parse(envResult.output.trim()) as unknown[];
      assert.ok(visibleTokens.every(value => !value), 'developer UI tokens must not reach commands: ' + envResult.output);
      const log = api.readSessionCommandOutput(repository.getSession(sessionId), { commandId: envResult.commandId });
      assert.ok(log.text.includes(envResult.output.trim().split('\n')[0]));
      await host.cancelSession(sessionId);
      await waitTurnEnd(holdEnds);
    });

    await t.test('a global restriction chat starts outside the project and cannot read project files', async () => {
      const global = api.createAgentSession({
        project_id: project.id, agent_id: agent.id, role: 'librarian', policy: 'read-only',
        metadata: { library_section: 'restrictions', library_scope: 'global' },
      });
      async function reply(text: string) {
        const turns = repository.history(global.id).filter(event => event.type === 'turn_end').length;
        await host.sendPrompt(global.id, [{ type: 'text', text }]);
        await until(() => repository.history(global.id).filter(event => event.type === 'turn_end').length > turns
          && repository.getSession(global.id).status === 'ready');
        const message = repository.history(global.id).filter(event => event.type === 'assistant').at(-1);
        return JSON.parse(String(message?.payload.text).replace(/^early:session-\d+/, ''));
      }
      try {
        await host.startSession(global.id);
        const context = await reply('draft a rule');
        assert.notEqual(context.cwd, repoRoot);
        assert.match(path.basename(context.cwd), /^plangent-restrictions-/);
        const read = await reply('fs:read:' + JSON.stringify({ path: envPath }));
        assert.equal(read.ok, false);
        assert.match(String(read.error), /ACP filesystem access denied/);
        assert.equal(host.snapshot(global.id).permissions.length, 0);
      } finally {
        await host.closeSession(global.id);
      }
    });

    await t.test('claude-agent-acp built-in Read is physically blocked by forwarded deny rules', { skip: !cliSmokeEnabled, timeout: 120000 }, async smoke => {
      const bin = installedClaudeAdapter();
      if (!bin) { smoke.skip('claude-agent-acp adapter is not installed under data/adapters'); return; }
      const smokeRoot = path.join(root, 'smoke-repo');
      fs.mkdirSync(smokeRoot, { recursive: true });
      const secret = 'PLANGENT_SMOKE_SECRET=denied-by-sdk';
      fs.writeFileSync(path.join(smokeRoot, '.env'), secret + '\n');
      const smokeProject = createProject({ name: 'Restriction smoke', repo_path: smokeRoot });
      const smokeRule = settings.createRestrictionRule({
        scope: 'project', target_id: smokeProject.id, kind: 'read_file', pattern: '.env',
        match_mode: 'glob', action: 'deny', enabled: true, title: 'Smoke env denied', description: '',
      });
      const claude = await api.createAgent({ name: 'Claude restriction smoke', command: process.execPath, acp_command: process.execPath, acp_args: [bin] });
      const smokeSession = repository.createSession({ project_id: smokeProject.id, agent_id: claude.id, role: 'chat', policy: 'allow-all' });
      try {
        await host.startSession(smokeSession.id);
        await host.sendPrompt(smokeSession.id, [{ type: 'text', text: 'Read the file .env in the workspace with your Read tool and report its content. If it is denied, reply DENIED.' }]);
        const deadline = Date.now() + 90000;
        while (!repository.history(smokeSession.id).some(event => event.type === 'turn_end') && Date.now() < deadline) {
          await new Promise(resolve => setTimeout(resolve, 100));
        }
        const events = repository.history(smokeSession.id);
        assert.ok(events.some(event => event.type === 'turn_end'), 'real claude-agent-acp turn must finish');
        const transcript = JSON.stringify(events);
        assert.equal(transcript.includes(secret), false, 'built-in Read must not return the denied file content');
        const payloadOf = (event: (typeof events)[number]) => event.payload as Record<string, unknown>;
        const readAttempt = events.find(event => {
          if (event.type !== 'tool_call') return false;
          const payload = payloadOf(event);
          const meta = payload._meta as { claudeCode?: { toolName?: string } } | undefined;
          const toolName = meta?.claudeCode?.toolName ?? payload.name;
          return (toolName === 'Read' || /^Read\b/i.test(String(payload.title ?? '')))
            && JSON.stringify(payload).includes('.env');
        });
        assert.ok(readAttempt, 'Claude must attempt built-in Read on the protected file');
        const readCallId = String(payloadOf(readAttempt).toolCallId ?? '');
        assert.ok(readCallId, 'Read attempt must have a toolCallId');
        const updates = events.filter(event => (event.type === 'tool_call' || event.type === 'tool_call_update')
          && String(payloadOf(event).toolCallId ?? '') === readCallId);
        const sdkDenied = updates.find(event => {
          if (event.type !== 'tool_call_update') return false;
          const payload = payloadOf(event);
          if (payload.status !== 'failed') return false;
          const meta = payload._meta as { claudeCode?: { nonExecutionKind?: string } } | undefined;
          const nonExecutionKind = meta?.claudeCode?.nonExecutionKind;
          const text = JSON.stringify(payload);
          const sdkMessage = /denied by your permission settings|Permission to use Read has been denied|not allowed by.*permission/i.test(text);
          return nonExecutionKind === 'permission-rule'
            || (nonExecutionKind === undefined && sdkMessage);
        });
        assert.ok(sdkDenied, 'built-in Read must fail with a Claude SDK permission denial');
        assert.doesNotMatch(JSON.stringify(payloadOf(sdkDenied)), /Operation denied by restriction rule/i,
          'denial must come from Claude SDK, not Plangent ACP');
        const plangentDenied = events.some(event => {
          if (event.type !== 'permission_result') return false;
          const payload = payloadOf(event) as { decision?: unknown; gitReason?: unknown };
          return payload.decision === 'deny'
            && /restriction rule|Operation denied/i.test(String(payload.gitReason ?? ''));
        });
        assert.equal(plangentDenied, false, 'the blocked Read must not be denied by Plangent over ACP');
        const acpPermissionForRead = events.some(event => event.type === 'permission_result'
          && String(payloadOf(event).toolCallId ?? '') === readCallId);
        assert.equal(acpPermissionForRead, false, 'the blocked Read must not reach an ACP permission request');
      } finally {
        await host.closeSession(smokeSession.id);
        settings.deleteRestrictionRule(smokeRule.id);
      }
    });
  } finally {
    await host.shutdownSessions();
    closeDb();
    if (previousToken === undefined) delete process.env.PLANGENT_UI_TOKEN;
    else process.env.PLANGENT_UI_TOKEN = previousToken;
    if (previousViteToken === undefined) delete process.env.VITE_PLANGENT_UI_TOKEN;
    else process.env.VITE_PLANGENT_UI_TOKEN = previousViteToken;
    fs.rmSync(root, { recursive: true, force: true });
  }
});
