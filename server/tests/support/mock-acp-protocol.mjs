import { createInterface } from 'node:readline';

export const PROTOCOL_VERSION = 1;

/**
 * Minimal NDJSON JSON-RPC 2.0 peer for the stdio ACP mock agents.
 * Keeps the test fixtures independent of the removed Node ACP SDK.
 */
export function connectMockAgent({ onRequest, onNotification }) {
  const pending = new Map();
  let nextId = 1;
  const send = message => process.stdout.write(JSON.stringify(message) + '\n');
  const client = {
    request(method, params = {}) {
      return new Promise((resolve, reject) => {
        const id = nextId++;
        pending.set(id, { resolve, reject });
        send({ jsonrpc: '2.0', id, method, params });
      });
    },
    notify(method, params = {}) {
      send({ jsonrpc: '2.0', method, params });
    },
  };
  const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
  input.on('line', line => {
    if (!line.trim()) return;
    let message;
    try { message = JSON.parse(line); } catch { return; }
    if (message.id !== undefined && message.method === undefined) {
      const entry = pending.get(message.id);
      if (!entry) return;
      pending.delete(message.id);
      if (message.error) {
        const error = new Error(message.error.message ?? 'JSON-RPC error');
        error.code = message.error.code;
        if (message.error.data !== undefined) error.data = message.error.data;
        entry.reject(error);
      } else {
        entry.resolve(message.result);
      }
      return;
    }
    if (typeof message.method !== 'string') return;
    if (message.id !== undefined) {
      Promise.resolve()
        .then(() => onRequest(message.method, message.params ?? {}, client))
        .then(result => send({ jsonrpc: '2.0', id: message.id, result: result ?? null }))
        .catch(error => {
          const code = typeof error?.code === 'number' ? error.code : -32000;
          const failure = { code, message: error instanceof Error ? error.message : String(error) };
          if (error && typeof error === 'object' && 'data' in error && error.data !== undefined) failure.data = error.data;
          send({ jsonrpc: '2.0', id: message.id, error: failure });
        });
    } else {
      try { onNotification?.(message.method, message.params ?? {}, client); } catch { /* ignore malformed notification */ }
    }
  });
}
