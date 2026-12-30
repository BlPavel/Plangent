/**
 * Shared native runtime of the database-backed Rust modules.
 *
 * `Integrations`, `Settings` and `Projects` all delegate to the same
 * `NativeRuntime` of the addon, which owns the single native SQLite
 * connection, the configured secret vault and the managed data directory.
 *
 * - The Node-owned migrations run first through `getDb()`, then the runtime
 *   opens the already migrated database once.
 * - The active `SecretVault` is mirrored into the addon: `dev-file` and
 *   `in-memory` run natively with a shared key, while `SafeStorageVault`
 *   passes synchronous callbacks per call and threadsafe callbacks through
 *   `configureVault`.
 * - `onDbClose` releases the native SQLite file handle before `better-sqlite3`,
 *   so the data directory can be removed on Windows.
 *
 * The database schema is loaded lazily: importing this module must not capture
 * `PLANGENT_DATA_DIR` before a test or the composition root configures it.
 */
import fs from 'node:fs';
import path from 'node:path';
import type { NativeCallResult, NativeExternalVaultCallbacks, NativeRuntime, NativeVaultConfig } from './addon';
import { loadNativeAddon } from './addon';
import { DevFileVault, InMemoryVault, getSecretVault, type SecretVault } from '../secrets';

let instance: NativeRuntime | undefined;
let opened = false;
let configuredVault: SecretVault | undefined;
let closeHandlerRegistered = false;
const hookedDatabases = new WeakSet<object>();

function native(): NativeRuntime {
  instance ??= new (loadNativeAddon().NativeRuntime)();
  return instance;
}

function schema(): typeof import('../db/schema') {
  return require('../db/schema') as typeof import('../db/schema');
}

function runtimeError(result: NativeCallResult): never {
  const failure = result.error;
  const error = new Error(failure?.message ?? 'Native runtime operation failed');
  throw Object.assign(error, { code: failure?.code ?? 'internal', status: failure?.status ?? 500 });
}

function decode(result: NativeCallResult): void {
  if (!result.ok) runtimeError(result);
}

function externalCallbacks(vault: SecretVault): NativeExternalVaultCallbacks {
  return {
    kind: vault.kind,
    isAvailable: () => vault.isAvailable(),
    encrypt: plain => vault.encrypt(plain),
    decrypt: blob => vault.decrypt(blob),
  };
}

/** Synchronous callbacks for an external vault; `undefined` for native ones. */
export function nativeVaultSyncCallbacks(vault: SecretVault): NativeExternalVaultCallbacks | undefined {
  return vault instanceof DevFileVault || vault instanceof InMemoryVault
    ? undefined
    : externalCallbacks(vault);
}

function vaultConfig(vault: SecretVault): NativeVaultConfig {
  if (vault instanceof DevFileVault) return { kind: 'dev-file', dataDir: vault.dataDir };
  if (vault instanceof InMemoryVault) return { kind: 'in-memory', key: vault.secretKey };
  return { kind: 'external', callbacks: externalCallbacks(vault) };
}

function closeRuntime(target: NativeRuntime): void {
  opened = false;
  try {
    target.close();
  } catch {
    // The JS database is closed anyway; an idle addon owns no other resource.
  }
}

/**
 * Releases the shared native handle when a caller closes the `better-sqlite3`
 * object directly instead of going through `closeDb()`. Both `closeDb()` and
 * direct `getDb().close()` run the handlers; the native close is idempotent.
 */
function hookDirectClose(handle: ReturnType<ReturnType<typeof schema>['getDb']>, target: NativeRuntime): void {
  if (hookedDatabases.has(handle)) return;
  hookedDatabases.add(handle);
  const close = handle.close.bind(handle);
  handle.close = () => {
    closeRuntime(target);
    return close();
  };
}

function syncVault(target: NativeRuntime): void {
  let vault: SecretVault;
  try {
    vault = getSecretVault();
  } catch {
    // Reads work without a configured vault; secret-writing calls check it
    // explicitly and report `SecretVaultError`.
    return;
  }
  if (vault === configuredVault) return;
  decode(target.configureVault(vaultConfig(vault)));
  configuredVault = vault;
}

/** Locates the bundled `help/` assistant knowledge base. */
function resolveHelpDir(): string | null {
  const configured = process.env.PLANGENT_HELP_DIR?.trim();
  if (configured) return configured;
  const resources = (process as NodeJS.Process & { resourcesPath?: string }).resourcesPath;
  if (resources) {
    const packaged = path.join(resources, 'help');
    if (fs.existsSync(path.join(packaged, 'index.json'))) return packaged;
  }
  let directory = __dirname;
  for (let depth = 0; depth < 10; depth += 1) {
    const candidate = path.join(directory, 'help');
    if (fs.existsSync(path.join(candidate, 'index.json'))) return candidate;
    const parent = path.dirname(directory);
    if (parent === directory) break;
    directory = parent;
  }
  const fromCwd = path.resolve(process.cwd(), 'help');
  return fs.existsSync(path.join(fromCwd, 'index.json')) ? fromCwd : null;
}

/**
 * Ensures the migrations ran, opens the shared native runtime once and mirrors
 * the active vault. Reopening after `closeDb()` is lazy.
 */
export function ensureNativeRuntime(): NativeRuntime {
  const database = schema();
  const handle = database.getDb();
  const target = native();
  if (!closeHandlerRegistered) {
    closeHandlerRegistered = true;
    database.onDbClose(() => closeRuntime(target));
  }
  if (!opened) {
    decode(target.open(database.DB_PATH, database.DATA_DIR, resolveHelpDir()));
    opened = true;
    hookDirectClose(handle, target);
  }
  syncVault(target);
  return target;
}
