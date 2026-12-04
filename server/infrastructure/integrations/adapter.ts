/**
 * Connection of the native integrations addon to the Node server.
 *
 * The addon exports one `Integrations` class per process. It owns the native
 * SQLite connection, the configured secret vault and the assembled
 * `plangent-integrations` facade, so the Node side keeps only thin facades and
 * the existing public contracts:
 *
 * - the native database is opened lazily after `getDb()` has created the file
 *   and run the Node-owned migrations (`D2`);
 * - `onDbClose` releases the native file handle before `better-sqlite3`, so
 *   the data directory can be removed on Windows (`D3`);
 * - the active `SecretVault` is mirrored into the addon: `dev-file` and
 *   `in-memory` run natively with a shared key, `SafeStorageVault` runs through
 *   synchronous or threadsafe JS callbacks (`D4`);
 * - HTTP calls register a cancellation token through the operation registry
 *   and restore the caller's `AbortError` on cancellation (`D7`);
 * - native failures are restored as `IntegrationError`, `IntegrationHttpError`
 *   and `SecretVaultError` with the unchanged public shapes (`D8`).
 *
 * The addon is packed as an Electron `extraResources` file and copied next to
 * the compiled server for ordinary Node runs.
 */
import type {
  ConnectionCheck,
  IntegrationConnection,
  IntegrationCredential,
  IntegrationOrganization,
  IntegrationPreset,
  SecretStorage,
} from '../../models/integrations';
import type { AuthConfig, ResponseRule } from '../../models/http-client';
import { IntegrationError } from '../../models/integration-error';
import { DB_PATH, getDb, onDbClose } from '../db/schema';
import { loadNativeAddon } from '../native/addon';
import type {
  NativeCallResult,
  NativeError,
  NativeExternalVaultCallbacks,
  NativeIntegrations,
  NativeVaultConfig,
} from '../native/addon';
import {
  DevFileVault,
  InMemoryVault,
  getSecretVault,
  SecretVaultError,
  type SecretVault,
} from '../secrets';

// ---------------------------------------------------------------------------
// Public shapes kept for the remaining Node consumers

/** An HTTP reply as the server already consumes it, with a `Headers` object. */
export interface HttpReply {
  status: number;
  headers: Headers;
  body: string;
  url: string;
  redirects: string[];
}

export interface IntegrationRequestOptions {
  method?: string;
  headers?: Record<string, string>;
  body?: string;
  signal?: AbortSignal;
}

/**
 * An `IntegrationError` with the remote response context.
 *
 * The native side keeps the wrapped error's code and status and passes the
 * URL, remote status and raw headers separately; the class restores the shape
 * existing consumers (`docs-sources`, `gitlab`, `github`) already handle.
 */
export class IntegrationHttpError extends IntegrationError {
  constructor(
    error: IntegrationError,
    public readonly url: string,
    public readonly remote_status?: number,
    public readonly headers?: Headers,
  ) {
    super(error.message, error.code, error.status);
  }
}

// ---------------------------------------------------------------------------
// Native instance and database lifecycle

let instance: NativeIntegrations | undefined;
let opened = false;
let configuredVault: SecretVault | undefined;

function native(): NativeIntegrations {
  instance ??= new (loadNativeAddon().Integrations)();
  return instance;
}

// Release the native descriptor first: `closeDb()` then closes `better-sqlite3`
// and the tests remove the data directory in the same process on Windows.
onDbClose(() => {
  opened = false;
  if (!instance) return;
  try {
    instance.close();
  } catch {
    // The JS database is closed anyway; an idle addon owns no other resource.
  }
});

function syncVault(target: NativeIntegrations): void {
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

function vaultConfig(vault: SecretVault): NativeVaultConfig {
  if (vault instanceof DevFileVault) return { kind: 'dev-file', dataDir: vault.dataDir };
  if (vault instanceof InMemoryVault) return { kind: 'in-memory', key: vault.secretKey };
  return { kind: 'external', callbacks: externalCallbacks(vault) };
}

function externalCallbacks(vault: SecretVault): NativeExternalVaultCallbacks {
  return {
    kind: vault.kind,
    isAvailable: () => vault.isAvailable(),
    encrypt: plain => vault.encrypt(plain),
    decrypt: blob => vault.decrypt(blob),
  };
}

/** Synchronous callbacks for an external vault or `undefined` for native ones. */
function syncCallbacks(vault: SecretVault): NativeExternalVaultCallbacks | undefined {
  return vault instanceof DevFileVault || vault instanceof InMemoryVault
    ? undefined
    : externalCallbacks(vault);
}

/**
 * Ensures the Node-owned migrations ran, opens the native database and mirrors
 * the active vault. Reopening after `closeDb()` is lazy.
 */
function ensureReady(): NativeIntegrations {
  getDb();
  const target = native();
  if (!opened) {
    decode(target.open(DB_PATH));
    opened = true;
  }
  syncVault(target);
  return target;
}

// ---------------------------------------------------------------------------
// Result decoding and error restoration

interface NativeHttpDetails {
  http?: boolean;
  url?: string;
  remote_status?: number | null;
  headers?: [string, string][] | null;
}

function parseDetails(details: string | null | undefined): NativeHttpDetails | null {
  if (!details) return null;
  try {
    return JSON.parse(details) as NativeHttpDetails;
  } catch {
    return null;
  }
}

function restoreError(error: NativeError | null | undefined): Error {
  const failure: NativeError = error ?? {
    code: 'internal',
    message: 'Integration operation failed',
    status: 500,
  };
  if (failure.code === 'vault_unavailable') return new SecretVaultError();
  const inner = new IntegrationError(failure.message, failure.code, failure.status);
  const details = parseDetails(failure.details);
  if (details?.http) {
    return new IntegrationHttpError(
      inner,
      details.url ?? '',
      details.remote_status ?? undefined,
      new Headers(details.headers ?? []),
    );
  }
  return inner;
}

function decode<T>(result: NativeCallResult): T {
  if (!result.ok) throw restoreError(result.error);
  return (result.json ? JSON.parse(result.json) : null) as T;
}

// ---------------------------------------------------------------------------
// Organizations

export function listOrganizations(): IntegrationOrganization[] {
  return decode(ensureReady().listOrganizations());
}

export function getOrganization(id: string): IntegrationOrganization | null {
  return decode(ensureReady().getOrganization(id)) ?? null;
}

export function saveOrganization(
  input: unknown,
  id?: string,
): IntegrationOrganization {
  const target = ensureReady();
  return decode(target.saveOrganization(payload(input), id ?? null));
}

export function deleteOrganization(id: string): void {
  decode(ensureReady().deleteOrganization(id));
}

// ---------------------------------------------------------------------------
// Credentials

export function listCredentials(): IntegrationCredential[] {
  return decode(ensureReady().listCredentials());
}

export function getCredential(id: string): IntegrationCredential | null {
  return decode(ensureReady().getCredential(id)) ?? null;
}

export function saveCredential(
  input: unknown,
  id?: string,
): IntegrationCredential {
  const target = ensureReady();
  return decode(target.saveCredential(payload(input), id ?? null));
}

/**
 * Replaces a credential secret.
 *
 * The non-string guard keeps the old validation order: an unknown credential
 * is a 404 first, then an empty password is a 400.
 */
export function setPassword(id: string, password: unknown): IntegrationCredential {
  const vault = getSecretVault();
  const target = ensureReady();
  const text = typeof password === 'string' ? password : '';
  return decode(target.setPassword(id, text, syncCallbacks(vault)));
}

export function deleteCredential(id: string): void {
  decode(ensureReady().deleteCredential(id));
}

// ---------------------------------------------------------------------------
// Connections

export function listConnections(): IntegrationConnection[] {
  return decode(ensureReady().listConnections());
}

export function getConnection(id: string): IntegrationConnection | null {
  return decode(ensureReady().getConnection(id)) ?? null;
}

export function requireConnection(id: string): IntegrationConnection {
  return decode(ensureReady().requireConnection(id));
}

export function effectiveCredential(
  connection: IntegrationConnection,
): IntegrationCredential | null {
  return decode(ensureReady().effectiveCredential(JSON.stringify(connection))) ?? null;
}

export function saveConnection(input: unknown, id?: string): IntegrationConnection {
  const target = ensureReady();
  return decode(target.saveConnection(payload(input), id ?? null));
}

export function deleteConnection(id: string): void {
  decode(ensureReady().deleteConnection(id));
}

// ---------------------------------------------------------------------------
// HTTP requests and connection checks

export async function authenticatedRequest(
  connectionId: string,
  path: string,
  options: IntegrationRequestOptions = {},
): Promise<HttpReply> {
  // An already aborted signal must throw the original `AbortError` before any
  // native operation starts.
  options.signal?.throwIfAborted();
  const target = ensureReady();
  const operation = target.beginOperation();
  const onAbort = () => target.cancelOperation(operation);
  options.signal?.addEventListener('abort', onAbort, { once: true });
  try {
    const result = await target.authenticatedRequest(
      operation,
      connectionId,
      path,
      requestOptions(options),
    );
    return decodeHttpReply(result);
  } catch (error) {
    // Consumers such as docs sources expect their own `AbortError`, not a
    // domain error, and a cancelled request never invalidates the account.
    options.signal?.throwIfAborted();
    throw error;
  } finally {
    options.signal?.removeEventListener('abort', onAbort);
    target.finishOperation(operation);
  }
}

export async function checkConnection(connectionId: string): Promise<ConnectionCheck> {
  const target = ensureReady();
  const operation = target.beginOperation();
  try {
    return decode(await target.checkConnection(operation, connectionId));
  } finally {
    target.finishOperation(operation);
  }
}

function requestOptions(options: IntegrationRequestOptions): string | null {
  if (options.method === undefined && options.headers === undefined && options.body === undefined) {
    return null;
  }
  return JSON.stringify({
    method: options.method,
    headers: options.headers ?? {},
    body: options.body,
  });
}

interface NativeHttpReply {
  status: number;
  headers: [string, string][];
  body: string;
  url: string;
  redirects: string[];
}

function decodeHttpReply(result: NativeCallResult): HttpReply {
  const reply = decode<NativeHttpReply>(result);
  return {
    status: reply.status,
    headers: new Headers(reply.headers),
    body: reply.body,
    url: reply.url,
    redirects: reply.redirects,
  };
}

// ---------------------------------------------------------------------------
// Secret storage

export function storageStatus(): SecretStorage {
  const vault = getSecretVault();
  const target = ensureReady();
  return decode(target.storageStatus(syncCallbacks(vault)));
}

// ---------------------------------------------------------------------------
// Presets and pure helpers (no database required)

export function listPresets(): IntegrationPreset[] {
  return decode(native().listPresets());
}

export function normalizeBaseUrl(value: unknown): { base_url: string; normalized: boolean } {
  return decode(native().normalizeBaseUrl(payload(value)));
}

export function relativePath(value: unknown): string {
  return decode(native().relativePath(payload(value)));
}

export function requestUrl(base: string, path: string): string {
  return decode(native().requestUrl(base, path));
}

export function validateAuthConfig(strategy: string, value: unknown): AuthConfig {
  return decode(native().validateAuthConfig(strategy, payload(value)));
}

export function matches(reply: HttpReply, rule?: ResponseRule): boolean {
  const nativeReply = {
    status: reply.status,
    headers: headerPairs(reply.headers),
    body: reply.body,
    url: reply.url,
    redirects: reply.redirects,
  };
  return decode(native().matches(JSON.stringify(nativeReply), rule ? JSON.stringify(rule) : null));
}

export function redact(value: unknown, secretHeaders: readonly string[] = []): unknown {
  return decode(native().redact(payload(value), JSON.stringify([...secretHeaders])));
}

function headerPairs(headers: Headers): [string, string][] {
  const pairs: [string, string][] = [];
  headers.forEach((value, name) => pairs.push([name, value]));
  return pairs;
}

/** JSON payload of a native call; `undefined` stays a valid JSON `null`. */
function payload(value: unknown): string {
  return JSON.stringify(value === undefined ? null : value);
}
