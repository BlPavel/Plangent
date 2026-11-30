import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { once, EventEmitter } from 'node:events';
import type { WebSocket } from 'ws';

test('terminal output chunks are not stored or broadcast while the final tool state is', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'plangent-terminal-deltas-'));
  process.env.PLANGENT_DATA_DIR = path.join(root, 'data');
  const { getDb } = await import('../../../infrastructure/db/schema');
  const sessions = await import('../../../core-services').then(() => import('../../../core/agents/sessions/sessions'));
  const host = await import('../../../core-services').then(() => import('../../../core/agents/sessions/acp-host'));
  const { createAgent } = await import('../../../core-services').then(() => import('../../../core/agents/catalog'));
  const { createProject } = await import('../../../core-services').then(() => import('../../../core/projects'));
  const { killProcessTree } = await import('../../../infrastructure/terminal/process-tree');
  const { addEventsClient } = await import('../../../core-services').then(() => import('../../../core/shared/events'));
  sessions.initSessions();
  host.configureSessionHost({ mcp: () => [], terminate: killProcessTree });
  const events: Record<string, any>[] = [];
  const ws = Object.assign(new EventEmitter(), { readyState: 1, send: (data: string) => events.push(JSON.parse(data)) });
  addEventsClient(ws as unknown as WebSocket);
  const agent = createAgent({ name: 'Mock terminal', command: process.execPath, acp_command: process.execPath,
    acp_args: [path.resolve('server/tests/support/mock-acp-agent.mjs')] });
  const project = createProject({ name: 'Terminal deltas', repo_path: root });
  const chat = sessions.createSession({ project_id: project.id, agent_id: agent.id, role: 'chat', policy: 'ask' });
  try {
    const done = once(host.sessionSignals, 'turn_end');
    await host.sendPrompt(chat.id, [{ type: 'text', text: 'terminal-deltas' }]);
    await done;
    const history = sessions.history(chat.id);
    const updates = history.filter(event => event.type === 'tool_call_update' && event.payload.toolCallId === 'exec-stream');
    assert.equal(updates.length, 2, 'only the update carrying state and the final state are kept');
    assert.deepEqual(updates[0].payload.rawInput, { keep: true });
    assert.equal(updates[1].payload.status, 'completed');
    assert.deepEqual(updates[1].payload.rawOutput, { kept: true });
    assert.ok(history.some(event => event.type === 'tool_call' && event.payload.toolCallId === 'exec-stream'));
    assert.ok(history.length < 10, `500 chunks must not become session events: ${history.length} stored`);

    const toolEvents = events.filter(event => event.type === 'agent_event')
      .map(event => event.event as { type: string; payload: Record<string, unknown> })
      .filter(event => event.type === 'tool_call_update' && event.payload.toolCallId === 'exec-stream');
    assert.equal(toolEvents.length, 2, 'only the update carrying state and the final state are broadcast');
    assert.ok(!toolEvents.some(event => {
      const meta = event.payload._meta as Record<string, unknown> | undefined;
      return !!meta && 'terminal_output_delta' in meta;
    }), 'chunk-only updates are not broadcast');
  } finally {
    await host.closeSession(chat.id);
    ws.emit('close');
    getDb().close();
  }
});
