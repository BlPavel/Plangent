/**
 * Response-rule matching kept for the remaining Node consumers.
 *
 * Login strategies and the HTTP transport moved into `plangent-integrations`;
 * the native domain evaluates the same rules against the reply the server
 * already receives.
 */
import type { ResponseRule } from '../../models/http-client';
import { matches as nativeMatches } from '../integrations/adapter';
import type { HttpReply } from '../integrations/adapter';

export type { HttpReply } from '../integrations/adapter';

/** Whether `reply` matches a configured `ResponseRule`. */
export function matches(reply: HttpReply, rule: ResponseRule | undefined): boolean {
  return nativeMatches(reply, rule);
}
