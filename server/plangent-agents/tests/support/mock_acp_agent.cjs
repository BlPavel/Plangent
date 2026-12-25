// Minimal stdio ACP mock adapter used by the Rust integration tests.
// It speaks NDJSON JSON-RPC 2.0 directly (no SDK dependency) and mirrors the
// scenarios exercised by the Node pool tests.
const readline = require('node:readline');

const sessions = new Map();
let sequence = 0;
let initialized = false;
let clientCapabilities = {};
let clientRequestId = 0;
const pendingClient = new Map();
const withCommands = process.argv.includes('--commands');

function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n');
}
function respond(id, result) {
  send({ jsonrpc: '2.0', id, result });
}
function fail(id, code, message) {
  send({ jsonrpc: '2.0', id, error: { code, message } });
}
function notify(sessionId, update) {
  send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId, update } });
}
function sendText(sessionId, text) {
  notify(sessionId, {
    sessionUpdate: 'agent_message_chunk',
    content: { type: 'text', text },
  });
}
function requestClient(method, params) {
  const id = 'client-' + (++clientRequestId);
  return new Promise((resolve, reject) => {
    pendingClient.set(id, { resolve, reject });
    send({ jsonrpc: '2.0', id, method, params });
  });
}

function onLine(line) {
  const trimmed = line.trim();
  if (!trimmed) return;
  let message;
  try {
    message = JSON.parse(trimmed);
  } catch {
    return;
  }
  if (message.method === undefined) {
    const pending = pendingClient.get(message.id);
    if (!pending) return;
    pendingClient.delete(message.id);
    if (message.error) pending.reject(new Error(message.error.message || 'request failed'));
    else pending.resolve(message.result);
    return;
  }
  if (message.id === undefined) {
    if (message.method === 'session/cancel') {
      const session = sessions.get(message.params && message.params.sessionId);
      if (session) session.cancelled = true;
    }
    return;
  }
  void handleRequest(message.id, message.method, message.params || {});
}

async function handleRequest(id, method, params) {
  if (method === 'initialize') {
    if (initialized) {
      fail(id, -32000, 'Initialized twice');
      return;
    }
    initialized = true;
    clientCapabilities = params.clientCapabilities || {};
    const capabilities = { loadSession: true, mcpCapabilities: { http: true } };
    if (!process.env.MOCK_NO_CLOSE) capabilities.sessionCapabilities = { close: {} };
    respond(id, {
      protocolVersion: 1,
      agentInfo: { name: 'mock', version: '1.0' },
      agentCapabilities: capabilities,
    });
    return;
  }
  if (method === '_codex/hooks/list') {
    respond(id, { hooks: [] });
    return;
  }
  if (method === '_codex/hooks/trust') {
    respond(id, { trusted: true });
    return;
  }
  if (method === 'session/new') {
    if (String(params.cwd || '').endsWith('fail')) {
      fail(id, -32000, 'Failed new session');
      return;
    }
    const sessionId = 'session-' + (++sequence);
    sessions.set(sessionId, { cwd: params.cwd, mode: 'default', cancelled: false });
    if (withCommands) {
      notify(sessionId, {
        sessionUpdate: 'available_commands_update',
        availableCommands: [{ name: 'help', description: 'Help' }],
      });
    }
    if (!process.argv.includes('--no-early')) sendText(sessionId, 'early:' + sessionId);
    respond(id, { sessionId });
    return;
  }
  if (method === 'session/load') {
    if (String(params.sessionId || '').startsWith('missing')) {
      fail(id, -32000, 'Error: Session not found: ' + params.sessionId);
      return;
    }
    sessions.set(params.sessionId, { cwd: params.cwd, mode: 'default', cancelled: false });
    sendText(params.sessionId, 'replay:' + params.sessionId);
    respond(id, {});
    return;
  }
  if (method === 'session/close') {
    if (process.env.MOCK_FAIL_CLOSE) {
      fail(id, -32000, 'Failed close');
      return;
    }
    sessions.delete(params.sessionId);
    respond(id, {});
    return;
  }
  if (method === 'session/set_mode') {
    const session = sessions.get(params.sessionId);
    if (session) session.mode = params.modeId;
    respond(id, {});
    return;
  }
  if (method === 'session/set_model' || method === 'session/set_config_option') {
    respond(id, {});
    return;
  }
  if (method === 'session/prompt') {
    await handlePrompt(id, params);
    return;
  }
  fail(id, -32601, 'Method not found: ' + method);
}

async function handlePrompt(id, params) {
  const sessionId = params.sessionId;
  const session = sessions.get(sessionId);
  if (!session) {
    fail(id, -32000, 'Session closed');
    return;
  }
  const blocks = Array.isArray(params.prompt) ? params.prompt : [];
  const text = blocks.map(block => (block && typeof block.text === 'string' ? block.text : '')).join('');
  if (text === 'crash') {
    process.exit(7);
    return;
  }
  session.cancelled = false;
  if (text === 'capabilities') {
    sendText(sessionId, JSON.stringify({ clientCapabilities }));
    respond(id, { stopReason: 'end_turn' });
    return;
  }
  if (text.startsWith('fs:read:') || text.startsWith('fs:write:')) {
    const write = text.startsWith('fs:write:');
    let payload = {};
    try {
      payload = JSON.parse(text.slice(write ? 'fs:write:'.length : 'fs:read:'.length));
    } catch {
      payload = {};
    }
    const method = write ? 'fs/write_text_file' : 'fs/read_text_file';
    const requestParams = Object.assign({}, payload, {
      sessionId: payload.sessionId !== undefined ? payload.sessionId : sessionId,
    });
    try {
      const result = await requestClient(method, requestParams);
      sendText(sessionId, JSON.stringify({ ok: true, result }));
    } catch (error) {
      sendText(sessionId, JSON.stringify({ ok: false, error: error && error.message ? error.message : String(error) }));
    }
    respond(id, { stopReason: 'end_turn' });
    return;
  }
  if (text.startsWith('permission')) {
    let override = sessionId;
    const colon = text.indexOf(':');
    if (colon >= 0) override = text.slice(colon + 1);
    let answer;
    try {
      answer = await requestClient('session/request_permission', {
        sessionId: override,
        toolCall: { toolCallId: override, kind: 'other', title: override },
        options: [
          { optionId: 'yes', name: 'Yes', kind: 'allow_once' },
          { optionId: 'no', name: 'No', kind: 'reject_once' },
        ],
      });
    } catch (error) {
      answer = { error: error && error.message ? error.message : String(error) };
    }
    sendText(sessionId, JSON.stringify(answer));
    respond(id, { stopReason: 'end_turn' });
    return;
  }
  if (text === 'hold') {
    while (!session.cancelled) await new Promise(resolve => setTimeout(resolve, 10));
    respond(id, { stopReason: 'cancelled' });
    return;
  }
  if (text.startsWith('echo:')) {
    sendText(sessionId, text.slice(5));
    respond(id, { stopReason: 'end_turn' });
    return;
  }
  sendText(sessionId, 'hello ');
  sendText(sessionId, 'world');
  respond(id, { stopReason: session.cancelled ? 'cancelled' : 'end_turn' });
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', onLine);
rl.on('close', () => process.exit(0));
