import type { ErrorResponse } from '../typed-route';
import { typedRoutes } from '../typed-route';
import { Router } from 'express';
import { DomainError } from '../../../models/domain-error';
import { ProjectError } from '../../../models/project-error';
import {
  createGroupRepoLink,
  deleteGroupRepoLink,
  getProject,
  listGroupRepoLinks,
  updateGroupRepoLink,
} from '../../../core/projects';
import { getTask } from '../../../core/tasks';
import {
  approveMultitaskRepo,
  syncMultitaskRepo,
  listMultitaskRepos,
} from '../../../core/work/multitask-sync';
import { closeMultitaskRepo } from '../../../core/work/actions';
import {
  cancelMultitaskFinish,
  continueMultitaskFinish,
  getActiveMultitaskFinish,
  startMultitaskFinish,
} from '../../../core/git/finish/multitask';
import { WorkspaceRemovalError } from '../../../core/workspaces';
import { localOrigin } from '../local-origin';

export const multitasksRouter = Router({ mergeParams: true });
const multitasksRouterRoutes = typedRoutes(multitasksRouter, '/api/projects/:groupId');
multitasksRouter.use(localOrigin);

function handleRouteError(error: unknown, res: ErrorResponse) {
  if (error instanceof DomainError) return res.status(error.status).json({
    error: error.message,
    ...(error instanceof WorkspaceRemovalError ? { blockers: error.blockers } : {}),
  });
  if (error instanceof ProjectError) return res.status(400).json({ error: error.message });
  return res.status(500).json({ error: 'Multitask operation failed' });
}

function requireGroupTask(groupId: string, taskId: string) {
  const group = getProject(groupId);
  if (!group || group.kind !== 'group') throw new DomainError('Group not found', 404);
  const task = getTask(taskId);
  if (!task || task.project_id !== groupId) throw new DomainError('Task not found', 404);
  return task;
}

multitasksRouterRoutes.json('GET /api/projects/:groupId/repo-links', (req, res) => {
  try {
    res.json(listGroupRepoLinks(req.params.groupId));
  } catch (error) {
    handleRouteError(error, res);
  }
});

multitasksRouterRoutes.json('POST /api/projects/:groupId/repo-links', (req, res) => {
  try {
    res.status(201).json(createGroupRepoLink(req.params.groupId, req.body));
  } catch (error) {
    handleRouteError(error, res);
  }
});

multitasksRouterRoutes.json('PATCH /api/projects/:groupId/repo-links/:linkId', (req, res) => {
  try {
    res.json(updateGroupRepoLink(req.params.groupId, req.params.linkId, req.body));
  } catch (error) {
    handleRouteError(error, res);
  }
});

multitasksRouterRoutes.empty('DELETE /api/projects/:groupId/repo-links/:linkId', (req, res) => {
  try {
    deleteGroupRepoLink(req.params.groupId, req.params.linkId);
    res.status(204).end();
  } catch (error) {
    handleRouteError(error, res);
  }
});

multitasksRouterRoutes.json('GET /api/projects/:groupId/tasks/:taskId/multitask/repos', async (req, res) => {
  try {
    requireGroupTask(req.params.groupId, req.params.taskId);
    res.json(await listMultitaskRepos(req.params.taskId));
  } catch (error) {
    handleRouteError(error, res);
  }
});

multitasksRouterRoutes.json('POST /api/projects/:groupId/tasks/:taskId/multitask/repos/:childTaskId/approve', async (req, res) => {
  try {
    requireGroupTask(req.params.groupId, req.params.taskId);
    res.json(await approveMultitaskRepo(req.params.taskId, req.params.childTaskId, req.body ?? {}));
  } catch (error) {
    handleRouteError(error, res);
  }
});

multitasksRouterRoutes.json('POST /api/projects/:groupId/tasks/:taskId/multitask/repos/:childTaskId/sync', async (req, res) => {
  try {
    requireGroupTask(req.params.groupId, req.params.taskId);
    res.json(await syncMultitaskRepo(req.params.taskId, req.params.childTaskId, req.body ?? {}));
  } catch (error) {
    handleRouteError(error, res);
  }
});

multitasksRouterRoutes.json('POST /api/projects/:groupId/tasks/:taskId/multitask/repos/:childTaskId/close', async (req, res) => {
  try {
    requireGroupTask(req.params.groupId, req.params.taskId);
    res.json(await closeMultitaskRepo(req.params.taskId, req.params.childTaskId, req.body ?? {}));
  } catch (error) {
    handleRouteError(error, res);
  }
});

multitasksRouterRoutes.json('GET /api/projects/:groupId/tasks/:taskId/multitask/finish', (req, res) => {
  try {
    requireGroupTask(req.params.groupId, req.params.taskId);
    res.json(getActiveMultitaskFinish(req.params.taskId));
  } catch (error) {
    handleRouteError(error, res);
  }
});

multitasksRouterRoutes.json('POST /api/projects/:groupId/tasks/:taskId/multitask/finish', async (req, res) => {
  try {
    requireGroupTask(req.params.groupId, req.params.taskId);
    const body = req.body ?? {};
    if (typeof body !== 'object' || body === null || Array.isArray(body)) throw new DomainError('Invalid finish input', 400);
    res.json(await startMultitaskFinish(req.params.taskId, {
      cross_link_mrs: body.cross_link_mrs,
      repos: body.repos,
    }));
  } catch (error) {
    handleRouteError(error, res);
  }
});

multitasksRouterRoutes.json('POST /api/projects/:groupId/tasks/:taskId/multitask/finish/:runId/continue', async (req, res) => {
  try {
    requireGroupTask(req.params.groupId, req.params.taskId);
    res.json(await continueMultitaskFinish(req.params.taskId, req.params.runId));
  } catch (error) {
    handleRouteError(error, res);
  }
});

multitasksRouterRoutes.json('POST /api/projects/:groupId/tasks/:taskId/multitask/finish/:runId/cancel', async (req, res) => {
  try {
    requireGroupTask(req.params.groupId, req.params.taskId);
    res.json(await cancelMultitaskFinish(req.params.taskId, req.params.runId, req.body ?? {}));
  } catch (error) {
    handleRouteError(error, res);
  }
});
