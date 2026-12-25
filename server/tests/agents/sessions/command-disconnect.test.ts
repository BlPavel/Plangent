import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { AddressInfo } from 'node:net';

type ToolResponse = { result: { isError?: boolean; content: { text: string }[] } };

test('MCP run_command waits for approval and cancels when the request closes', async (t) => {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-command-cancel-'));
  process.env.PLANGENT_DATA_DIR = temp;
  const repository = await import('../../../core-services').then(() => import('../../../core/agents/sessions/sessions'));
  const host = await import('../../../core-services').then(() => import('../../../core/agents/sessions/host'));
  const { createAgent } = await import('../../../core-services').then(() => import('../../../core/agents'));
  const { createProject } = await import('../../../core-services').then(() => import('../../../core/projects'));
  const { slotStatus } = await import('../../../infrastructure/commands/adapter');
  const { createRestrictionRule, writeSetting } = await import('../../../core/settings');
  const { closeDb } = await import('../../../infrastructure/db/schema');
  const { sessionMcpConfig, callTool, mcpRouter } = await import('../../../api/mcp/server');
  const express = (await import('express')).default;

  repository.initSessions();
  host.configureSessionHost({ mcp: () => [] });
  writeSetting('command_slots', '1');
  const agent = await createAgent({ name: 'Mock', command: process.execPath, acp_command: process.execPath,
    acp_args: [path.resolve('server/tests/support/mock-shared-acp-agent.mjs')] });
  const project = createProject({ name: 'Test', repo_path: temp });
  const session = repository.createSession({ project_id: project.id, agent_id: agent.id, role: 'chat', policy: 'allow-all' });
  const app = express();
  app.use(express.json({ limit: '25mb' }));
  app.use('/mcp', mcpRouter);
  const server = app.listen(0, '127.0.0.1');
  await new Promise<void>(resolve => server.once('listening', resolve));
  process.env.PLANGENT_URL = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  async function until(check: () => boolean, message: string) {
    const deadline = Date.now() + 10_000;
    while (!check()) {
      if (Date.now() > deadline) throw new Error('Timed out: ' + message);
      await new Promise(resolve => setTimeout(resolve, 25));
    }
  }
  try {
    await host.sendPrompt(session.id, [{ type: 'text', text: 'hold' }]);
    await until(() => repository.getSession(session.id).status === 'thinking', 'active turn');
    const rejected = await callTool(session.id, 'run_command', { command: 'echo hi', timeout_seconds: 7200 });
    assert.equal(rejected.isError, true);
    assert.match(rejected.content[0].text, /at most 3600/);

    const mcp = sessionMcpConfig(session, true)[0] as { url: string; headers: { name: string; value: string }[] };
    const headers = { 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream',
      ...Object.fromEntries(mcp.headers.map(header => [header.name, header.value])) };
    let requestId = 0;
    function callCommand(command: string, signal?: AbortSignal) {
      return fetch(mcp.url, { method: 'POST', headers, signal,
        body: JSON.stringify({ jsonrpc: '2.0', id: ++requestId, method: 'tools/call', params: { name: 'run_command', arguments: { command } } }) });
    }
    const rule = createRestrictionRule({
      scope: 'project', target_id: project.id, kind: 'command', match_mode: 'substring', pattern: 'restricted-command',
      action: 'ask', enabled: true, title: 'Ask about this command', description: '',
    });
    async function waitForApproval() {
      await until(() => host.snapshot(session.id).permissions.length === 1, 'developer approval');
      const pending = host.snapshot(session.id).permissions[0];
      assert.deepEqual(pending.restrictionRule, { id: rule.id, title: rule.title, kind: rule.kind, action: rule.action });
      assert.equal(repository.getSession(session.id).status, 'waiting');
      return pending.permissionId;
    }

    await t.test('matching commands ask and respect the developer response over MCP HTTP', async () => {
      const pending = callCommand('echo restricted-command');
      host.answerPermission(session.id, await waitForApproval(), 'allow');
      const response = await (await pending).json() as ToolResponse;
      const result = JSON.parse(response.result.content[0].text);
      assert.equal(result.status, 'ok');
      assert.equal(result.output.trim(), 'restricted-command');

      const refused = callCommand('echo restricted-command');
      host.answerPermission(session.id, await waitForApproval(), 'reject');
      const refusal = await (await refused).json() as ToolResponse;
      assert.equal(refusal.result.isError, true);
      assert.match(refusal.result.content[0].text, /did not allow/);
      assert.equal(host.snapshot(session.id).permissions.length, 0);
    });

    await t.test('disconnecting while awaiting approval clears the card without running the command', async () => {
      await host.cancelSession(session.id);
      await until(() => repository.getSession(session.id).status === 'ready', 'previous turn end');
      await host.sendPrompt(session.id, [{ type: 'text', text: 'hold' }]);
      await until(() => repository.getSession(session.id).status === 'thinking', 'fresh active turn');
      const controller = new AbortController();
      const pending = callCommand('echo restricted-command', controller.signal);
      const permissionId = await waitForApproval();
      const aborted = assert.rejects(pending, { name: 'AbortError' });
      controller.abort();
      await aborted;
      await until(() => host.snapshot(session.id).permissions.length === 0, 'approval cleanup');
      assert.equal(repository.getSession(session.id).status, 'thinking');
      assert.ok(repository.history(session.id).some(event => event.type === 'permission_result'
        && event.payload.permissionId === permissionId && event.payload.cancelled === true));
      assert.throws(() => host.answerPermission(session.id, permissionId, 'allow'), /устарел/);
    });

    await t.test('disconnecting during execution frees the command slot', async () => {
      const controller = new AbortController();
      const pending = callCommand(`"${process.execPath}" -e "setInterval(() => {}, 1000)"`, controller.signal);
      await until(() => slotStatus(1).running.some(holder => holder.owner === session.id), 'command start');
      const aborted = assert.rejects(pending, { name: 'AbortError' });
      controller.abort();
      await aborted;
      await until(() => slotStatus(1).running.length === 0 && slotStatus(1).waiting.length === 0, 'slot release');
    });

    await t.test('matching commands ask and remember a rejection for the rest of the turn', async () => {
      const pending = callCommand('echo restricted-command');
      host.answerPermission(session.id, await waitForApproval(), 'allow');
      const response = await (await pending).json() as ToolResponse;
      const result = JSON.parse(response.result.content[0].text);
      assert.equal(result.status, 'ok');
      assert.equal(result.output.trim(), 'restricted-command');

      const refused = callCommand('echo restricted-command');
      host.answerPermission(session.id, await waitForApproval(), 'reject');
      const refusal = await (await refused).json() as ToolResponse;
      assert.equal(refusal.result.isError, true);
      assert.match(refusal.result.content[0].text, /The developer did not allow this operation for the current turn/);

      const repeated = await (await callCommand('echo restricted-command', AbortSignal.timeout(3000))).json() as ToolResponse;
      assert.equal(repeated.result.isError, true);
      assert.equal(repeated.result.content[0].text, refusal.result.content[0].text);
      assert.equal(host.snapshot(session.id).permissions.length, 0);
    });
  } finally {
    await host.cancelSession(session.id).catch(() => {});
    await host.shutdownSessions();
    server.closeAllConnections();
    await new Promise<void>(resolve => server.close(() => resolve()));
    closeDb();
  }
});
