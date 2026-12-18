import { Router } from 'express';
import { typedRoutes } from '../typed-route';
import { listProjectLaunchCommands } from '../../../core/commands';
import { DomainError } from '../../../models/domain-error';

export const commandsRouter = Router({ mergeParams: true });
const routes = typedRoutes(commandsRouter, '/api/projects/:projectId/commands');

routes.json('GET /api/projects/:projectId/commands', async (req, res) => {
  try {
    if (req.query.workspace !== undefined && typeof req.query.workspace !== 'string') {
      throw new DomainError('Invalid workspace', 400);
    }
    const workspace = req.query.workspace?.trim() || null;
    res.json(await listProjectLaunchCommands(req.params.projectId, workspace));
  } catch (error) {
    const status = error instanceof DomainError ? error.status : 500;
    res.status(status).json({ error: error instanceof Error ? error.message : String(error) });
  }
});
