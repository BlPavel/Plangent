import { GitOperationError } from '../../../core/git/repo/operations';
import { DomainError } from '../../../models/domain-error';
import type { ErrorResponse } from '../typed-route';
import { typedRoutes } from '../typed-route';
import { Router } from 'express';
import {
  abortConflicts, conflictState, continueConflicts, dismissConflictResult, resolveConflictAction,
  resolveConflicts, retryConflicts, setConflictMode, stopConflicts,
} from '../../../core/git/conflicts';
import { gitRoot } from './git';
import { localOrigin } from '../local-origin';

/** Conflicts of the developer's merge/rebase: cards, agent resolution and operation controls. */
export const conflictsRouter = Router({ mergeParams: true });
const conflictsRouterRoutes = typedRoutes(conflictsRouter, '/api/projects/:projectId/conflicts');
conflictsRouter.use(localOrigin);
const workspaceOf = (req: { query: Record<string, unknown> }) => req.query.workspace as string | undefined;

conflictsRouterRoutes.json('GET /api/projects/:projectId/conflicts', async (req, res) => { try { gitRoot(req); res.json(await conflictState(req.params.projectId, workspaceOf(req))); } catch (routeError) { return handleRouteError(routeError, res); } });
conflictsRouterRoutes.json('POST /api/projects/:projectId/conflicts/resolve', async (req, res) => { try { gitRoot(req); res.json(await resolveConflicts(req.params.projectId, req.body ?? {}, workspaceOf(req))); } catch (routeError) { return handleRouteError(routeError, res); } });
conflictsRouterRoutes.json('POST /api/projects/:projectId/conflicts/stop', async (req, res) => { try { gitRoot(req); res.json(await stopConflicts(req.params.projectId, workspaceOf(req))); } catch (routeError) { return handleRouteError(routeError, res); } });
conflictsRouterRoutes.json('POST /api/projects/:projectId/conflicts/mode', async (req, res) => { try { gitRoot(req); res.json(await setConflictMode(req.params.projectId, req.body?.mode, workspaceOf(req))); } catch (routeError) { return handleRouteError(routeError, res); } });
conflictsRouterRoutes.json('POST /api/projects/:projectId/conflicts/file', async (req, res) => { try { gitRoot(req); res.json(await resolveConflictAction(req.params.projectId, req.body ?? {}, workspaceOf(req))); } catch (routeError) { return handleRouteError(routeError, res); } });
conflictsRouterRoutes.json('POST /api/projects/:projectId/conflicts/continue', async (req, res) => { try { gitRoot(req); res.json(await continueConflicts(req.params.projectId, workspaceOf(req))); } catch (routeError) { return handleRouteError(routeError, res); } });
conflictsRouterRoutes.json('POST /api/projects/:projectId/conflicts/abort', async (req, res) => { try { gitRoot(req); res.json(await abortConflicts(req.params.projectId, workspaceOf(req))); } catch (routeError) { return handleRouteError(routeError, res); } });
conflictsRouterRoutes.json('POST /api/projects/:projectId/conflicts/retry', async (req, res) => { try { gitRoot(req); res.json(await retryConflicts(req.params.projectId, workspaceOf(req))); } catch (routeError) { return handleRouteError(routeError, res); } });
conflictsRouterRoutes.json('POST /api/projects/:projectId/conflicts/dismiss-result', async (req, res) => { try { gitRoot(req); res.json(await dismissConflictResult(req.params.projectId, workspaceOf(req))); } catch (routeError) { return handleRouteError(routeError, res); } });

function handleRouteError(error: unknown, res: ErrorResponse) {
  if (!res.headersSent) res.status(error instanceof DomainError ? error.status : 500).json({
    error: error instanceof DomainError ? (error as Error).message : 'Git operation failed',
    ...(error instanceof GitOperationError ? { output: error.output, code: (error as NodeJS.ErrnoException).code } : {}),
  });
}
