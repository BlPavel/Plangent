import { Router } from 'express';
import type { ApiError } from '@contracts';
import { typedRoutes } from '../typed-route';
import { DomainError } from '../../../models/domain-error';
import {
  clearTerminalBuffer, closeTerminal, createTerminal, listShells, listTerminals,
  renameTerminal, restartTerminal, runningTerminals,
} from '../../../core/terminals';

export const terminalsRouter = Router();
const terminalsRouterRoutes = typedRoutes(terminalsRouter, '/api/terminals');

/** Domain failures keep their status; anything unexpected is a server error. */
function fail(res: { status(code: number): { json(body: ApiError): unknown } }, error: unknown): void {
  res.status(error instanceof DomainError ? error.status : 500)
    .json({ error: error instanceof Error ? error.message : String(error) });
}

terminalsRouterRoutes.json('GET /api/terminals/shells', (_req, res) => {
  try { res.json(listShells()); }
  catch (error) { fail(res, error); }
});

terminalsRouterRoutes.json('GET /api/terminals', (req, res) => {
  try { res.json(listTerminals({ projectId: req.query.projectId, workspace: req.query.workspace })); }
  catch (error) { fail(res, error); }
});

// Terminals of a project in which something runs (an app, a watcher): the bottom panel shows where.
terminalsRouterRoutes.json('GET /api/terminals/running', async (req, res) => {
  try { res.json(await runningTerminals(String(req.query.projectId ?? ''))); }
  catch (error) { fail(res, error); }
});

terminalsRouterRoutes.json('POST /api/terminals', async (req, res) => {
  try { res.status(201).json(await createTerminal(req.body)); }
  catch (error) { fail(res, error); }
});

terminalsRouterRoutes.json('PATCH /api/terminals/:id', (req, res) => {
  try { res.json(renameTerminal(req.params.id, typeof req.body.title === 'string' ? req.body.title : undefined)); }
  catch (error) { fail(res, error); }
});

terminalsRouterRoutes.json('POST /api/terminals/:id/:action', async (req, res) => {
  try {
    if (req.params.action === 'restart') res.json(await restartTerminal(req.params.id));
    else if (req.params.action === 'clear') res.json(clearTerminalBuffer(req.params.id));
    else res.status(404).end();
  } catch (error) { fail(res, error); }
});

terminalsRouterRoutes.empty('DELETE /api/terminals/:id', async (req, res) => {
  try { await closeTerminal(req.params.id); res.status(204).end(); }
  catch (error) { fail(res, error); }
});
