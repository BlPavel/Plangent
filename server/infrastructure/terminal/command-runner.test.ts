import test from 'node:test';
import assert from 'node:assert/strict';
import { readCommandLog, runCommand, slotStatus } from '../commands/adapter';

const node = (code: string) => `"${process.execPath}" -e "${code.replace(/"/g, '\\"')}"`;

test('native command runner reports output and frees its slot', async () => {
  const result = await runCommand({
    owner: 'runner-test', command: node('console.log(1+1)'), cwd: process.cwd(), heavy: true, timeoutMs: 20000, slotLimit: 1,
  });
  assert.equal(result.exitCode, 0);
  assert.equal(result.output.trim(), '2');
  assert.equal(slotStatus(1).running.length, 0);
  assert.ok(readCommandLog('runner-test', result.id).totalLines >= 1);
});
