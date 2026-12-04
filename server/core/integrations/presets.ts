import { listPresets } from '../../infrastructure/integrations/adapter';
import type { AuthStrategy } from '../../models/integrations';
import type { AuthConfig } from '../../models/http-client';

export interface IntegrationPreset {
  id: string;
  name: string;
  description: string;
  auth_strategy: AuthStrategy;
  auth_config: AuthConfig;
  code_host?: string;
}

/**
 * Built-in templates shipped by the native domain. They are read-only data:
 * saving a connection copies the settings and never references the preset.
 */
export const integrationPresets: readonly IntegrationPreset[] =
  listPresets() as unknown as readonly IntegrationPreset[];
