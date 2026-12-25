import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import http from 'node:http';
import { once } from 'node:events';
import type { AddressInfo } from 'node:net';

test('the installed Codex adapter checks a native file read before execution', { skip: !process.env.PLANGENT_CODEX_ACP_TEST, timeout: 30_000 }, async () => {
  const entry = path.resolve(process.env.PLANGENT_CODEX_ACP_TEST!);
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-codex-hook-'));
  const fixture = 'UNREADABLE_CODEX_HOOK_FIXTURE';
  fs.writeFileSync(path.join(cwd, 'README.md'), fixture);
  const hookCalls: string[] = [];
  const prompts: string[] = [];
  let responseCount = 0;
  const server = http.createServer(async (request, response) => {
    let body = '';
    for await (const chunk of request) body += chunk;
    if (request.url === '/mcp/native-tool') {
      hookCalls.push(body);
      response.setHeader('Content-Type', 'application/json');
      response.end(JSON.stringify({ allowed: false, reason: 'Read denied by the test policy.' }));
      return;
    }
    if (!request.url?.endsWith('/responses')) {
      response.setHeader('Content-Type', 'application/json');
      response.end(JSON.stringify({ data: [], models: [] }));
      return;
    }
    const tools = (JSON.parse(body).tools ?? []) as { name?: string }[];
    const shell = tools.find(tool => tool.name === 'shell_command' || tool.name === 'exec_command');
    if (shell) prompts.push(body);
    const item = shell && prompts.length === 1
      ? { id: 'fc_read', type: 'function_call', call_id: 'call_read', name: shell.name, status: 'completed',
        arguments: JSON.stringify(shell.name === 'shell_command' ? { command: 'Get-Content README.md -TotalCount 5' } : { cmd: 'Get-Content README.md -TotalCount 5' }) }
      : { id: 'msg_done', type: 'message', role: 'assistant', status: 'completed', content: [{ type: 'output_text', text: 'Blocked', annotations: [] }] };
    const metadata = { id: 'resp_' + ++responseCount, object: 'response', model: 'gpt-5.2-codex', output: [item], status: 'completed' };
    response.writeHead(200, { 'Content-Type': 'text/event-stream' });
    for (const data of [
      { type: 'response.created', response: { ...metadata, status: 'in_progress', output: [] } },
      { type: 'response.output_item.added', output_index: 0, item },
      { type: 'response.output_item.done', output_index: 0, item },
      { type: 'response.completed', response: metadata },
    ]) response.write(`data: ${JSON.stringify(data)}\n\n`);
    response.end();
  }).listen(0, '127.0.0.1');
  await once(server, 'listening');
  const url = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  const env = { HOME: cwd, USERPROFILE: cwd, APPDATA: cwd, LOCALAPPDATA: cwd, CODEX_HOME: cwd, SMOKE_CODEX_KEY: 'fake-local-key', CODEX_CONFIG: JSON.stringify({
    model: 'gpt-5.2-codex', model_provider: 'plangent_smoke', features: { responses_websockets: false },
    model_providers: { plangent_smoke: { name: 'Plangent smoke', base_url: url + '/v1', env_key: 'SMOKE_CODEX_KEY',
      wire_api: 'responses', request_max_retries: 0, stream_max_retries: 0 } },
  }) };
  const previousUrl = process.env.PLANGENT_URL;
  process.env.PLANGENT_URL = url;
  await import('../../../core-services');
  const api = await import('../../../core/agents');
  const host = await import('../../../core/agents/sessions/host');
  const { createProject } = await import('../../../core/projects');
  const { closeDb } = await import('../../../infrastructure/db/schema');
  try {
    host.configureSessionHost({ mcp: () => [] });
    const project = createProject({ name: 'Codex hook smoke', repo_path: cwd });
    const agent = await api.createAgent({
      name: 'Codex hook smoke', command: 'codex',
      acp_command: process.execPath, acp_args: [entry], env,
    });
    const session = api.createAgentSession({
      project_id: project.id, agent_id: agent.id, role: 'chat', policy: 'allow-all',
    });
    await host.sendPrompt(session.id, [{ type: 'text', text: 'Read README.md using the shell.' }]);
    await host.waitForSessionTurnEnd(session.id);
    assert.ok(api.history(session.id).some(event => event.type === 'turn_end'));
    assert.match(hookCalls.join('\n'), /Get-Content README\.md/);
    assert.match(prompts.at(-1) ?? '', /Read denied by the test policy/);
    assert.doesNotMatch(prompts.join('\n'), new RegExp(fixture));
  } finally {
    await host.shutdownSessions();
    closeDb();
    if (previousUrl === undefined) delete process.env.PLANGENT_URL;
    else process.env.PLANGENT_URL = previousUrl;
    server.closeAllConnections();
    await new Promise<void>(resolve => server.close(() => resolve()));
    fs.rmSync(cwd, { recursive: true, force: true });
  }
});
