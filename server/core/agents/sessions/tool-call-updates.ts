/**
 * ACP adapters stream the output of a running command as `tool_call_update`
 * notifications carrying `_meta.terminal_output_delta` — one event per output
 * chunk. The chat renders a tool call from its `tool_call` and the final
 * `tool_call_update` (status, output, exit), and never reads these chunks.
 * Persisting and broadcasting every chunk turns one command into thousands of
 * session events, so only the exact chunk-only shape is treated as disposable.
 *
 * The check is intentionally fail-open: anything that carries state the client
 * can use, or any field this code does not know, keeps the update. A future
 * adapter field therefore costs an optimization, never data.
 */
const UPDATE_KEYS = new Set(['sessionUpdate', 'toolCallId', '_meta']);
const META_KEYS = new Set(['terminal_output_delta', 'terminal_exit']);
const DELTA_KEYS = new Set(['data', 'terminal_id']);
const EXIT_KEYS = new Set(['exit_code', 'signal', 'terminal_id']);

export function isTerminalOutputDelta(event: unknown): boolean {
  if (!isRecord(event) || event.sessionUpdate !== 'tool_call_update') return false;
  if (typeof event.toolCallId !== 'string' || !event.toolCallId) return false;
  if (!onlyKeys(event, UPDATE_KEYS)) return false;
  if (!isRecord(event._meta) || !onlyKeys(event._meta, META_KEYS)) return false;
  const delta = event._meta.terminal_output_delta;
  if (!isRecord(delta) || !onlyKeys(delta, DELTA_KEYS)) return false;
  if (typeof delta.data !== 'string') return false;
  if ('terminal_id' in delta && typeof delta.terminal_id !== 'string') return false;
  const exit = event._meta.terminal_exit;
  if (exit !== undefined && (!isRecord(exit) || !onlyKeys(exit, EXIT_KEYS))) return false;
  return true;
}

function onlyKeys(record: Record<string, unknown>, allowed: Set<string>): boolean {
  return Object.keys(record).every(key => allowed.has(key));
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}
