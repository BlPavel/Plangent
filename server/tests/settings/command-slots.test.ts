import assert from 'node:assert/strict';
import { once } from 'node:events';
import type { AddressInfo } from 'node:net';
import test from 'node:test';
import express from 'express';
import { settingsRouter } from '../../api/http/routes/settings';
import { autoSlotLimit } from '../../infrastructure/terminal/command-slots';

test('command slots settings can be loaded, updated and reset to automatic', async () => {
  const app = express();
  app.use(express.json());
  app.use('/api/settings', settingsRouter);
  const server = app.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const url = `http://127.0.0.1:${(server.address() as AddressInfo).port}/api/settings/command_slots`;

  async function save(value: unknown, expectedStatus: number) {
    const response = await fetch(url, {
      method: 'PUT',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ value }),
    });
    assert.equal(response.status, expectedStatus);
    await response.json();
  }

  async function checkSetting(value: string) {
    const response = await fetch(url);
    assert.equal(response.status, 200);
    const setting = await response.json();
    assert.ok(setting && typeof setting === 'object' && 'value' in setting && 'autoLimit' in setting);
    assert.equal(setting.value, value);
    assert.equal(setting.autoLimit, autoSlotLimit());
  }

  try {
    await checkSetting('');
    await save('1', 200);
    await save('999', 200);
    for (const value of ['0', '-1', '1.5', '1000', 'abc', 2]) await save(value, 400);
    await checkSetting('999');
    await save('', 200);
    await checkSetting('');
  } finally {
    await new Promise<void>((resolve, reject) => {
      server.close(error => error ? reject(error) : resolve());
    });
  }
});
