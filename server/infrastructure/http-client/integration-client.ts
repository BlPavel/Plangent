/**
 * Public error and diagnostics helpers of the former TypeScript HTTP client.
 *
 * The native `plangent-integrations` domain restores `IntegrationHttpError`
 * values with the same code, message, status, URL and remote headers.
 */
export { IntegrationHttpError } from '../integrations/adapter';
export { redact } from '../integrations/adapter';
