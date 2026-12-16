import '../../core-services';
import test from 'node:test';
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { closeDb } from '../../infrastructure/db/schema';
import { configureSecretVault, InMemoryVault, SafeStorageVault } from '../../infrastructure/secrets';
import { saveConnection, setPassword } from '../../core/integrations';
import { authenticatedRequest } from '../../core/integrations/http-client';

test('external vault receives strings and buffers for synchronous writes and asynchronous requests', { timeout: 10_000 }, async t => {
  const encryption = new InMemoryVault();
  let encryptions = 0;
  let decryptions = 0;
  configureSecretVault(new SafeStorageVault({
    isEncryptionAvailable: () => true,
    encryptString: plain => {
      assert.equal(typeof plain, 'string');
      encryptions++;
      return encryption.encrypt(plain);
    },
    decryptString: blob => {
      assert.ok(Buffer.isBuffer(blob));
      decryptions++;
      return encryption.decrypt(blob);
    },
  }));
  const server = createServer((request, response) => {
    if (request.headers.authorization !== 'Basic ' + Buffer.from('alice:desktop-password').toString('base64')) {
      response.writeHead(401);
      response.end();
      return;
    }
    response.setHeader('Content-Type', 'application/json');
    response.end('{"ok":true}');
  });
  t.after(async () => {
    server.closeAllConnections();
    await new Promise<void>(resolve => server.close(() => resolve()));
    closeDb();
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const connection = saveConnection({
    name: 'Desktop vault',
    base_url: 'http://127.0.0.1:' + (server.address() as { port: number }).port,
    credential_mode: 'own',
    own_credential: { username: 'alice' },
    auth_strategy: 'basic',
    auth_config: { check_path: '/', expect_json: true },
  });
  setPassword(connection.credential_id!, 'desktop-password');
  const beforeRequest = decryptions;
  const reply = await authenticatedRequest(connection.id, '/');
  assert.equal(reply.status, 200);
  assert.deepEqual(JSON.parse(reply.body), { ok: true });
  assert.ok(encryptions > 0);
  assert.ok(decryptions > beforeRequest, 'asynchronous requests decrypt through the desktop vault');
});
