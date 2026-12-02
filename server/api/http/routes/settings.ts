import { typedRoutes } from '../typed-route';
import { Router, Request, Response } from 'express';
import { automaticCommandSlotLimit, readSetting, writeSetting } from '../../../core/settings';
import { agentProxySettings, saveAgentProxy, checkAgentProxy } from '../../../core/settings';
import { localOrigin } from '../local-origin';

export const settingsRouter = Router();
const settingsRouterRoutes = typedRoutes(settingsRouter, '/api/settings');

settingsRouter.use('/agent-proxy', localOrigin);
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

// App-level settings stored as text.
const COMMAND_SLOTS_KEY = 'command_slots';
const KEYS = new Set(['improvement-notes', 'agent_cli_install', COMMAND_SLOTS_KEY]);
const INSTALL_MODES = new Set(['ask', 'auto', 'never']);

settingsRouterRoutes.json('GET /api/settings/:key', (req, res) => {
  const { key } = req.params;
  if (!KEYS.has(key)) return res.status(404).json({ error: 'Unknown setting' });
  const setting = readSetting(key);
  res.json(key === COMMAND_SLOTS_KEY ? { ...setting, autoLimit: automaticCommandSlotLimit() } : setting);
});

settingsRouterRoutes.json('PUT /api/settings/:key', (req, res) => {
  if (!KEYS.has(req.params.key)) return res.status(404).json({ error: 'Unknown setting' });
  const value = req.body?.value;
  if (typeof value !== 'string') return res.status(400).json({ error: 'value must be a string' });
  if (req.params.key === 'agent_cli_install' && !INSTALL_MODES.has(value)) return res.status(400).json({ error: 'Unknown install mode' });
  if (req.params.key === COMMAND_SLOTS_KEY && value !== '' && !/^[1-9]\d{0,2}$/.test(value)) {
    return res.status(400).json({ error: 'command_slots must be empty or an integer from 1 to 999' });
  }
  writeSetting(req.params.key, value);
  res.json({ ok: true });
});
