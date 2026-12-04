/**
 * Thin facade of the integrations domain.
 *
 * All organizations, accounts, connections, secrets and sessions live in the
 * Rust `plangent-integrations` crate and are reached through the native
 * adapter. This module keeps the public functions the routes, projects,
 * documentation sources and code hosts already call; it contains no business
 * rules and no SQL.
 */
import * as adapter from '../../infrastructure/integrations/adapter';
import type { AuthStrategy, IntegrationConnection } from '../../models/integrations';
import type { AuthConfig } from '../../models/http-client';

export { IntegrationError, object, normalizeBaseUrl, relativePath, requestUrl } from '../../infrastructure/http-client/config';
export type { AuthConfig, ResponseRule } from '../../models/http-client';
export type { IntegrationConnection, IntegrationCredential, IntegrationOrganization } from '../../models/integrations';

export function validateAuthConfig(strategy: AuthStrategy, value: unknown): AuthConfig {
  return adapter.validateAuthConfig(strategy, value);
}

// Organizations -------------------------------------------------------------

export function listOrganizations() {
  return adapter.listOrganizations();
}
export function getOrganization(id: string) {
  return adapter.getOrganization(id);
}
export function saveOrganization(input: unknown, id?: string) {
  return adapter.saveOrganization(input, id);
}
export function deleteOrganization(id: string): void {
  adapter.deleteOrganization(id);
}

// Accounts ------------------------------------------------------------------

export function listCredentials() {
  return adapter.listCredentials();
}
export function getCredential(id: string) {
  return adapter.getCredential(id);
}
export function saveCredential(input: unknown, id?: string) {
  return adapter.saveCredential(input, id);
}
export function setPassword(id: string, password: unknown) {
  return adapter.setPassword(id, password);
}
export function deleteCredential(id: string): void {
  adapter.deleteCredential(id);
}

// Connections ---------------------------------------------------------------

export function listConnections() {
  return adapter.listConnections();
}
export function getConnection(id: string) {
  return adapter.getConnection(id);
}
export function requireConnection(id: string) {
  return adapter.requireConnection(id);
}
export function effectiveCredential(connection: IntegrationConnection) {
  return adapter.effectiveCredential(connection);
}
export function saveConnection(input: unknown, id?: string) {
  return adapter.saveConnection(input, id);
}
export function deleteConnection(id: string): void {
  adapter.deleteConnection(id);
}

export { getSecretVault, SecretVaultError } from '../../infrastructure/secrets';

export { authenticatedRequest } from './http-client';
