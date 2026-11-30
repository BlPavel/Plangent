import test from 'node:test';
import assert from 'node:assert/strict';
import { isTerminalOutputDelta } from './tool-call-updates';

const chunk = { sessionUpdate: 'tool_call_update', toolCallId: 'exec-1',
  _meta: { terminal_output_delta: { data: 'line\n', terminal_id: 'exec-1' } } };

test('only chunk-only terminal output updates are disposable', () => {
  assert.equal(isTerminalOutputDelta(chunk), true);
  // The adapters also report the exit in the same chunk; the chat ignores `_meta`.
  assert.equal(isTerminalOutputDelta({ ...chunk, _meta: { ...chunk._meta,
    terminal_exit: { exit_code: 0, signal: null, terminal_id: 'exec-1' } } }), true);
  // Older chunks may omit the terminal id; the payload is still only output.
  assert.equal(isTerminalOutputDelta({ ...chunk, _meta: { terminal_output_delta: { data: 'x' } } }), true);
});

test('any state the chat renders keeps the update', () => {
  for (const field of ['status', 'rawOutput', 'content', 'title', 'locations']) {
    assert.equal(isTerminalOutputDelta({ ...chunk, [field]: field === 'status' ? 'completed' : [] }), false, field);
  }
});

test('unknown fields keep the update instead of losing data', () => {
  assert.equal(isTerminalOutputDelta({ ...chunk, futureState: true }), false);
  assert.equal(isTerminalOutputDelta({ ...chunk, _meta: { ...chunk._meta, future_meta: true } }), false);
  assert.equal(isTerminalOutputDelta({ ...chunk, _meta: { terminal_output_delta: { data: 'x', future_delta: true } } }), false);
  assert.equal(isTerminalOutputDelta({ ...chunk, _meta: { ...chunk._meta,
    terminal_exit: { exit_code: 0, signal: null, terminal_id: 'exec-1', future_exit: true } } }), false);
});

test('a differently shaped update is never treated as a terminal chunk', () => {
  for (const value of [
    null,
    undefined,
    'tool_call_update',
    [],
    { ...chunk, sessionUpdate: 'tool_call' },
    { ...chunk, sessionUpdate: 'agent_message_chunk' },
    { ...chunk, toolCallId: '' },
    { ...chunk, toolCallId: 7 },
    { ...chunk, _meta: null },
    { ...chunk, _meta: { terminal_exit: { exit_code: 0, signal: null, terminal_id: 'exec-1' } } },
    { ...chunk, _meta: { terminal_output_delta: 'text' } },
    { ...chunk, _meta: { terminal_output_delta: { data: 7 } } },
    { ...chunk, _meta: { terminal_output_delta: { data: 'x', terminal_id: 7 } } },
    { ...chunk, _meta: { ...chunk._meta, terminal_exit: 'done' } },
    { ...chunk, _meta: {} },
    { sessionUpdate: 'tool_call_update', toolCallId: 'exec-1' },
  ]) assert.equal(isTerminalOutputDelta(value), false, JSON.stringify(value));
});
