/** Thin facade of authenticated requests and connection checks. */
export { authenticatedRequest, checkConnection } from '../../infrastructure/integrations/adapter';
export type { HttpReply } from '../../infrastructure/integrations/adapter';
export type { ConnectionCheck } from '../../models/integrations';
