import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import http from 'node:http';
import { once } from 'node:events';
import type { AddressInfo } from 'node:net';
import { spawn } from 'node:child_process';
import { agentSessionSettings } from '../../../core/agents/sessions/session-settings';
import { connectAdapter } from '../../../infrastructure/acp/client';

test('the installed Claude adapter asks the ACP client before a built-in Read', { skip: !process.env.PLANGENT_CLAUDE_ACP_TEST, timeout: 30_000 }, async () => {
  const entry = path.resolve(process.env.PLANGENT_CLAUDE_ACP_TEST!);
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-claude-read-'));
  const fixture = 'UNREADABLE_CLAUDE_ACP_FIXTURE';
  const file = path.join(cwd, 'README.md');
  fs.writeFileSync(file, fixture);
  const prompts: string[] = [];
  let sentRead = false;
  const server = http.createServer(async (request, response) => {
    let body = '';
    for await (const chunk of request) body += chunk;
    if (!request.url?.startsWith('/v1/messages')) {
      response.setHeader('Content-Type', 'application/json');
      response.end(JSON.stringify({ data: [] }));
      return;
    }
    const input = JSON.parse(body);
    prompts.push(body);
    const read = !sentRead && input.tools?.some((tool: { name: string }) => tool.name === 'Read');
    sentRead ||= Boolean(read);
    const block = read ? { type: 'tool_use', id: 'toolu_readme', name: 'Read', input: {} } : { type: 'text', text: '' };
    const delta = read ? { type: 'input_json_delta', partial_json: JSON.stringify({ file_path: file, limit: 5 }) }
      : { type: 'text_delta', text: 'Finished.' };
    const message = { id: 'msg_fixture', type: 'message', role: 'assistant', model: input.model, content: [],
      stop_reason: null, stop_sequence: null, usage: { input_tokens: 1, output_tokens: 0 } };
    response.writeHead(200, { 'Content-Type': 'text/event-stream' });
    for (const event of [
      { type: 'message_start', message },
      { type: 'content_block_start', index: 0, content_block: block },
      { type: 'content_block_delta', index: 0, delta },
      { type: 'content_block_stop', index: 0 },
      { type: 'message_delta', delta: { stop_reason: read ? 'tool_use' : 'end_turn', stop_sequence: null }, usage: { output_tokens: 1 } },
      { type: 'message_stop' },
    ]) response.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
    response.end();
  }).listen(0, '127.0.0.1');
  await once(server, 'listening');
  const inherited: NodeJS.ProcessEnv = {};
  for (const key of ['PATH', 'Path', 'SystemRoot', 'WINDIR', 'ComSpec', 'PATHEXT', 'TEMP', 'TMP']) inherited[key] = process.env[key];
  const env = { ...inherited, HOME: cwd, USERPROFILE: cwd, APPDATA: cwd, LOCALAPPDATA: cwd, CLAUDE_CONFIG_DIR: cwd,
    ANTHROPIC_BASE_URL: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, ANTHROPIC_API_KEY: 'fake-local-key',
    DISABLE_AUTOUPDATER: '1', CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL: '1' };
  const child = spawn(process.execPath, [entry], { cwd, env, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true });
  const stderr: string[] = [];
  child.stderr.on('data', chunk => stderr.push(String(chunk)));
  const exit = once(child, 'exit');
  let readPermission = false;
  try {
    const conn = await connectAdapter(child, {
      update() {},
      async permission(request) {
        if (JSON.stringify(request.toolCall).includes('README.md')) readPermission = true;
        const reject = request.options.find(option => option.kind === 'reject_once');
        return reject ? { outcome: { outcome: 'selected', optionId: reject.optionId } } : { outcome: { outcome: 'cancelled' } };
      },
    });
    await conn.initialize('0.0.0');
    const settings = agentSessionSettings({ id: 'agent-claude', command: 'claude', acp_command: '', acp_args: [] });
    const session = await conn.newSession({ cwd, mcpServers: [], ...settings });
    const turn = await conn.prompt({ sessionId: session.sessionId, prompt: [{ type: 'text', text: 'Read README.md' }] });
    assert.equal(turn.stopReason, 'end_turn');
    assert.ok(sentRead);
    assert.equal(readPermission, true);
    assert.doesNotMatch(prompts.join('\n'), new RegExp(fixture));
    await conn.close();
  } catch (cause) {
    throw new Error([String(cause), ...stderr].join('\n'), { cause });
  } finally {
    child.stdin.end();
    await exit;
    server.closeAllConnections();
    await new Promise<void>(resolve => server.close(() => resolve()));
  }
});
