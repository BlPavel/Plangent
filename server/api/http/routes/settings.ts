import { typedRoutes } from '../typed-route';
import { Router } from 'express';
import {
  automaticCommandSlotLimit,
  readSetting,
  writeSetting,
  listRestrictionRules,
  createRestrictionRule,
  updateRestrictionRule,
  deleteRestrictionRule,
  setRestrictionRuleExcluded,
  detachRestrictionRule,
} from '../../../core/settings';
import type { RestrictionRuleOverrides } from '../../../core/settings';
import { agentProxySettings, saveAgentProxy, checkAgentProxy } from '../../../core/settings';
import { localOrigin } from '../local-origin';
import { developerAuth } from '../developer-auth';
import { resolveRestrictionProposal } from '../../../core/settings';
import { DomainError } from '../../../models/domain-error';

export const settingsRouter = Router();
const settingsRouterRoutes = typedRoutes(settingsRouter, '/api/settings');

settingsRouter.use('/agent-proxy', localOrigin);
settingsRouter.use('/restrictions', developerAuth);
settingsRouterRoutes.json('GET /api/settings/agent-proxy', (_req, res) => {
  res.json(agentProxySettings());
});
settingsRouterRoutes.json('PUT /api/settings/agent-proxy', (req, res) => {
  try { res.json(saveAgentProxy(req.body)); }
  catch (error) { res.status(400).json({ error: (error as Error).message }); }
});
settingsRouterRoutes.json('POST /api/settings/agent-proxy/check', async (_req, res) => {
  try { res.json(await checkAgentProxy()); }
  catch (error) { res.status(400).json({ error: (error as Error).message }); }
});

// App-level settings stored as text. Key and value validation live in `plangent-settings`.
const COMMAND_SLOTS_KEY = 'command_slots';

function sendSettingsError(
  res: { status(code: number): { json(body: unknown): unknown } },
  error: unknown,
): void {
  const code = (error as { code?: string }).code;
  const status = code === 'not_found' ? 404 : code === 'validation' ? 400 : 500;
  res.status(status).json({ error: error instanceof Error ? error.message : 'Settings operation failed' });
}

settingsRouterRoutes.json('GET /api/settings/restrictions', (req, res) => {
  const { scope, targetId } = req.query;
  if (typeof scope !== 'string') {
    res.status(400).json({ error: 'scope must be a string' });
    return;
  }
  if (targetId !== undefined && typeof targetId !== 'string') {
    res.status(400).json({ error: 'targetId must be a string' });
    return;
  }
  try {
    res.json(listRestrictionRules(scope, targetId));
  } catch (error) {
    sendSettingsError(res, error);
  }
});

settingsRouterRoutes.json('POST /api/settings/restrictions', (req, res) => {
  try {
    res.json(createRestrictionRule(req.body));
  } catch (error) {
    sendSettingsError(res, error);
  }
});
settingsRouterRoutes.json('POST /api/settings/restrictions/proposals/:sessionId/:seq', (req, res) => {
  try {
    res.json(resolveRestrictionProposal(req.params.sessionId, Number(req.params.seq), req.body));
  } catch (error) {
    if (error instanceof DomainError) { res.status(error.status).json({ error: error.message }); return; }
    sendSettingsError(res, error);
  }
});

settingsRouterRoutes.json('PUT /api/settings/restrictions/:id', (req, res) => {
  try {
    res.json(updateRestrictionRule(req.params.id, req.body));
  } catch (error) {
    sendSettingsError(res, error);
  }
});

settingsRouterRoutes.json('DELETE /api/settings/restrictions/:id', (req, res) => {
  try {
    deleteRestrictionRule(req.params.id);
    res.json({ ok: true });
  } catch (error) {
    sendSettingsError(res, error);
  }
});

settingsRouterRoutes.json('POST /api/settings/restrictions/:id/exclude', (req, res) => {
  const body = req.body as { projectId?: unknown; excluded?: unknown } | undefined;
  if (!body || typeof body.projectId !== 'string' || typeof body.excluded !== 'boolean') {
    res.status(400).json({ error: 'projectId must be a string and excluded must be a boolean' });
    return;
  }
  try {
    res.json(setRestrictionRuleExcluded(req.params.id, body.projectId, body.excluded));
  } catch (error) {
    sendSettingsError(res, error);
  }
});

settingsRouterRoutes.json('POST /api/settings/restrictions/:id/detach', (req, res) => {
  const body = req.body as { projectId?: unknown; overrides?: RestrictionRuleOverrides } | undefined;
  if (!body || typeof body.projectId !== 'string') {
    res.status(400).json({ error: 'projectId must be a string' });
    return;
  }
  try {
    res.json(detachRestrictionRule(req.params.id, body.projectId, body.overrides));
  } catch (error) {
    sendSettingsError(res, error);
  }
});

settingsRouterRoutes.json('GET /api/settings/:key', (req, res) => {
  const { key } = req.params;
  try {
    const setting = readSetting(key);
    res.json(key === COMMAND_SLOTS_KEY ? { ...setting, autoLimit: automaticCommandSlotLimit() } : setting);
  } catch (error) {
    sendSettingsError(res, error);
  }
});

settingsRouterRoutes.json('PUT /api/settings/:key', (req, res) => {
  const value = req.body?.value;
  if (typeof value !== 'string') return res.status(400).json({ error: 'value must be a string' });
  try {
    writeSetting(req.params.key, value);
    res.json({ ok: true });
  } catch (error) {
    sendSettingsError(res, error);
  }
});
