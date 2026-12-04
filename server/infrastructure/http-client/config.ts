/**
 * Remaining helpers of the former TypeScript HTTP client.
 *
 * URL and path rules, presets and redaction now live in
 * `plangent-integrations`; this module keeps the public names the server
 * still imports and delegates the work to the native adapter.
 */
import { IntegrationError } from '../../models/integration-error';
import {
  normalizeBaseUrl as nativeNormalizeBaseUrl,
  relativePath as nativeRelativePath,
  requestUrl as nativeRequestUrl,
} from '../integrations/adapter';

export { IntegrationError } from '../../models/integration-error';
export type { AuthConfig, ResponseRule } from '../../models/http-client';

/** Guards a JSON request body of the management routes. */
export function object(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new IntegrationError('Expected an object');
  }
  return value as Record<string, unknown>;
}

/** Requires a non-empty trimmed string. */
export function text(value: unknown, field: string): string {
  if (typeof value !== 'string' || !value.trim()) throw new IntegrationError(`${field} is required`);
  return value.trim();
}

export function normalizeBaseUrl(value: unknown): { base_url: string; normalized: boolean } {
  return nativeNormalizeBaseUrl(value);
}

export function relativePath(value: unknown): string {
  return nativeRelativePath(value);
}

export function requestUrl(base: string, path: string): string {
  return nativeRequestUrl(base, path);
}
