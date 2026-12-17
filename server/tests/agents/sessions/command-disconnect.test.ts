import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { AddressInfo } from 'node:net';

test('closing the MCP request cancels run_command and frees its slot', async () => {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-command-cancel-'));
  process.env.PLANGENT_DATA_DIR = temp;
  const repository = await import('../../../core-services').then(() => import('../../../core/agents/sessions/sessions'));
  const host = await import('../../../core-services').then(() => import('../../../core/agents/sessions/acp-host'));
  const { createAgent } = await import('../../../core-services').then(() => import('../../../core/agents/catalog'));
  const { createProject } = await import('../../../core-services').then(() => import('../../../core/projects'));
  const { killProcessTree } = await import('../../../infrastructure/terminal/adapter');
  const { configureSlotLimit, slotStatus } = await import('../../../infrastructure/terminal/command-slots');
  const { getDb } = await import('../../../infrastructure/db/schema');
  const { sessionMcpConfig, callTool, mcpRouter } = await import('../../../api/mcp/server');
  const express = (await import('express')).default;

  repository.initSessions();
  host.configureSessionHost({ mcp: () => [], terminate: killProcessTree });
  configureSlotLimit(() => 1);
  const agent = createAgent({ name: 'Mock', command: process.execPath, acp_command: process.execPath,
    acp_args: [path.resolve('server/tests/support/mock-acp-agent.mjs')] });
  const project = createProject({ name: 'Test', repo_path: temp });
  const session = repository.createSession({ project_id: project.id, agent_id: agent.id, role: 'chat', policy: 'ask' });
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
    // Keep the mock agent's turn open with an unanswered permission request.
    await host.sendPrompt(session.id, [{ type: 'text', text: 'permission-other' }]);
    await until(() => host.snapshot(session.id).permissions.length === 1, 'pending permission');
    repository.updateSession(session.id, { policy: 'allow-all' });
    const rejected = await callTool(session.id, 'run_command', { command: 'echo hi', timeout_seconds: 7200 });
    assert.equal(rejected.isError, true);
    assert.match(rejected.content[0].text, /at most 3600/);

    const mcp = sessionMcpConfig(session, true)[0] as { url: string; headers: { name: string; value: string }[] };
    const headers = { 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream',
      ...Object.fromEntries(mcp.headers.map(header => [header.name, header.value])) };
    const command = `"${process.execPath}" -e "setInterval(() => {}, 1000)"`;
    const controller = new AbortController();
    const pending = fetch(mcp.url, { method: 'POST', headers, signal: controller.signal,
      body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'run_command', arguments: { command } } }) });
    await until(() => slotStatus().running.some(holder => holder.owner === session.id), 'command start');
    controller.abort();
    await pending.catch(() => {});
    await until(() => slotStatus().running.length === 0 && slotStatus().waiting.length === 0, 'slot release');
  } finally {
    await host.cancelSession(session.id).catch(() => {});
    await host.shutdownSessions();
    server.closeAllConnections();
    await new Promise<void>(resolve => server.close(() => resolve()));
    getDb().close();
  }
});
