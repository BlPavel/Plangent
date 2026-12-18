import { agent, ndJsonStream, PROTOCOL_VERSION } from '@agentclientprotocol/sdk';
import { z } from 'zod';
import { Readable, Writable } from 'node:stream';
const sessions = new Map();
let sequence = 0;
let initialized = false;
let clientCapabilities = {};
const update = (ctx, sessionId, text) => ctx.client.notify('session/update', {
  sessionId, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text } },
});
agent({ name: 'mock-shared' })
  .onRequest('initialize', ctx => {
    if (initialized) throw new Error('Initialized twice');
    initialized = true;
    clientCapabilities = ctx.params.clientCapabilities ?? {};
    return { protocolVersion: PROTOCOL_VERSION, agentCapabilities: {
      loadSession: true, mcpCapabilities: { http: true },
      ...(process.env.MOCK_NO_CLOSE ? {} : { sessionCapabilities: { close: {} } }),
    } };
  })
  .onRequest('_codex/hooks/list', z.object({ cwd: z.string() }), () => {
    let command = '';
    let matcher = '.*';
    try {
      const config = JSON.parse(process.env.CODEX_CONFIG ?? '{}');
      const entry = config.hooks?.PreToolUse?.[0];
      matcher = entry?.matcher ?? matcher;
      command = entry?.hooks?.[0]?.command ?? '';
    } catch { /* no Codex hook config */ }
    return { hooks: command ? [{
      key: 'mock-session-hook', currentHash: 'mock-hash', eventName: 'preToolUse', source: 'sessionFlags',
      command, matcher, enabled: true, trustStatus: 'trusted',
    }] : [] };
  })
  .onRequest('_codex/hooks/trust', z.object({ cwd: z.string(), hooks: z.array(z.unknown()) }), () => ({ trusted: true }))
  .onRequest('session/new', async ctx => {
    if (ctx.params.cwd.endsWith('fail')) throw new Error('Failed new session');
    const sessionId = `session-${++sequence}`;
    sessions.set(sessionId, { ...ctx.params, mode: 'default', cancelled: false });
    await update(ctx, sessionId, 'early:' + sessionId);
    return { sessionId };
  })
  .onRequest('session/load', async ctx => {
    sessions.set(ctx.params.sessionId, { ...ctx.params, mode: 'default', cancelled: false });
    await update(ctx, ctx.params.sessionId, 'replay:' + ctx.params.sessionId);
    return {};
  })
  .onRequest('session/close', ctx => {
    if (process.env.MOCK_FAIL_CLOSE) throw new Error('Failed close');
    const session = sessions.get(ctx.params.sessionId);
    if (session) session.cancelled = true;
    sessions.delete(ctx.params.sessionId);
    return {};
  })
  .onRequest('session/set_mode', ctx => { sessions.get(ctx.params.sessionId).mode = ctx.params.modeId; return {}; })
  .onNotification('session/cancel', ctx => {
    const session = sessions.get(ctx.params.sessionId);
    if (session) session.cancelled = true;
  })
  .onRequest('session/prompt', async ctx => {
    const { sessionId } = ctx.params;
    const session = sessions.get(sessionId);
    if (!session) throw new Error('Session closed');
    const text = ctx.params.prompt
      .map(block => block.text ?? '')
      .filter(block => !block.startsWith('Use native file tools or a single plain shell command for file reads')
        && !block.startsWith('Draft global rules using the conversation only.')
        && !block.startsWith('Help the developer draft agent restrictions.'))
      .join('');
    if (text === 'crash') { process.exit(7); }
    session.cancelled = false;
    if (text === 'capabilities') {
      await update(ctx, sessionId, JSON.stringify({ clientCapabilities }));
      return { stopReason: 'end_turn' };
    }
    if (text.startsWith('fs:read:') || text.startsWith('fs:write:')) {
      const write = text.startsWith('fs:write:');
      const payload = JSON.parse(text.slice(write ? 'fs:write:'.length : 'fs:read:'.length));
      const method = write ? 'fs/write_text_file' : 'fs/read_text_file';
      try {
        const result = await ctx.client.request(method, { ...payload, sessionId: payload.sessionId ?? sessionId });
        await update(ctx, sessionId, JSON.stringify({ ok: true, result }));
      } catch (error) {
        await update(ctx, sessionId, JSON.stringify({ ok: false, error: error?.message ?? String(error) }));
      }
      return { stopReason: 'end_turn' };
    }
    if (text === 'hold') while (!session.cancelled) await new Promise(resolve => setTimeout(resolve, 10));
    if (text === 'permission') {
      const answer = await ctx.client.request('session/request_permission', {
        sessionId, toolCall: { toolCallId: sessionId, kind: 'other', title: sessionId },
        options: [{ optionId: 'yes', name: 'Yes', kind: 'allow_once' }, { optionId: 'no', name: 'No', kind: 'reject_once' }],
      });
      await update(ctx, sessionId, JSON.stringify(answer));
    }
    await update(ctx, sessionId, JSON.stringify({ text, cwd: session.cwd, mode: session.mode, mcpServers: session.mcpServers }));
    return { stopReason: session.cancelled ? 'cancelled' : 'end_turn' };
  })
  .connect(ndJsonStream(Writable.toWeb(process.stdout), Readable.toWeb(process.stdin)));
