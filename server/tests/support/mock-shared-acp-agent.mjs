import { connectMockAgent, PROTOCOL_VERSION } from './mock-acp-protocol.mjs';

const sessions = new Map();
let sequence = 0;
let initialized = false;
let clientCapabilities = {};

const update = (client, sessionId, text) => client.notify('session/update', {
  sessionId,
  update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text } },
});

connectMockAgent({
  onNotification(method, params) {
    if (method === 'session/cancel') {
      const session = sessions.get(params.sessionId);
      if (session) session.cancelled = true;
    }
  },
  async onRequest(method, params, client) {
    switch (method) {
      case 'initialize':
        if (initialized) throw new Error('Initialized twice');
        initialized = true;
        clientCapabilities = params.clientCapabilities ?? {};
        return {
          protocolVersion: PROTOCOL_VERSION,
          agentCapabilities: {
            loadSession: true,
            mcpCapabilities: { http: true },
            ...(process.env.MOCK_NO_CLOSE ? {} : { sessionCapabilities: { close: {} } }),
          },
        };
      case '_codex/hooks/list': {
        let command = '';
        let matcher = '.*';
        try {
          const config = JSON.parse(process.env.CODEX_CONFIG ?? '{}');
          const entry = config.hooks?.PreToolUse?.[0];
          matcher = entry?.matcher ?? matcher;
          command = entry?.hooks?.[0]?.command ?? '';
        } catch { /* no Codex hook config */ }
        return {
          hooks: command ? [{
            key: 'mock-session-hook', currentHash: 'mock-hash', eventName: 'preToolUse', source: 'sessionFlags',
            command, matcher, enabled: true, trustStatus: 'trusted',
          }] : [],
        };
      }
      case '_codex/hooks/trust':
        return { trusted: true };
      case 'session/new': {
        if (String(params.cwd ?? '').endsWith('fail')) throw new Error('Failed new session');
        const sessionId = `session-${++sequence}`;
        sessions.set(sessionId, { ...params, mode: 'default', cancelled: false });
        await update(client, sessionId, 'early:' + sessionId);
        return { sessionId };
      }
      case 'session/load':
        sessions.set(params.sessionId, { ...params, mode: 'default', cancelled: false });
        await update(client, params.sessionId, 'replay:' + params.sessionId);
        return {};
      case 'session/close': {
        if (process.env.MOCK_FAIL_CLOSE) throw new Error('Failed close');
        const session = sessions.get(params.sessionId);
        if (session) session.cancelled = true;
        sessions.delete(params.sessionId);
        return {};
      }
      case 'session/set_mode': {
        const session = sessions.get(params.sessionId);
        if (session) session.mode = params.modeId;
        return {};
      }
      case 'session/set_config_option': {
        const session = sessions.get(params.sessionId);
        if (session) session.mode = params.value;
        return {};
      }
      case 'session/set_model':
        return {};
      case 'session/prompt': {
        const sessionId = params.sessionId;
        const session = sessions.get(sessionId);
        if (!session) throw new Error('Session closed');
        const text = (params.prompt ?? [])
          .map(block => block.text ?? '')
          .filter(block => !block.startsWith('Use native file tools or a single plain shell command for file reads')
            && !block.startsWith('Draft global rules using the conversation only.')
            && !block.startsWith('Help the developer draft agent restrictions.'))
          .join('');
        if (text === 'crash') process.exit(7);
        session.cancelled = false;
        if (text === 'capabilities') {
          await update(client, sessionId, JSON.stringify({ clientCapabilities }));
          return { stopReason: 'end_turn' };
        }
        if (text.startsWith('fs:read:') || text.startsWith('fs:write:')) {
          const write = text.startsWith('fs:write:');
          const payload = JSON.parse(text.slice(write ? 'fs:write:'.length : 'fs:read:'.length));
          const method = write ? 'fs/write_text_file' : 'fs/read_text_file';
          try {
            const result = await client.request(method, { ...payload, sessionId: payload.sessionId ?? sessionId });
            await update(client, sessionId, JSON.stringify({ ok: true, result }));
          } catch (error) {
            await update(client, sessionId, JSON.stringify({ ok: false, error: error?.message ?? String(error) }));
          }
          return { stopReason: 'end_turn' };
        }
        if (text === 'hold') while (!session.cancelled) await new Promise(resolve => setTimeout(resolve, 10));
        if (text === 'permission') {
          const answer = await client.request('session/request_permission', {
            sessionId,
            toolCall: { toolCallId: sessionId, kind: 'other', title: sessionId },
            options: [{ optionId: 'yes', name: 'Yes', kind: 'allow_once' }, { optionId: 'no', name: 'No', kind: 'reject_once' }],
          });
          await update(client, sessionId, JSON.stringify(answer));
        }
        await update(client, sessionId, JSON.stringify({ text, cwd: session.cwd, mode: session.mode, mcpServers: session.mcpServers }));
        return { stopReason: session.cancelled ? 'cancelled' : 'end_turn' };
      }
      default:
        throw Object.assign(new Error(`Method not found: ${method}`), { code: -32601 });
    }
  },
});
