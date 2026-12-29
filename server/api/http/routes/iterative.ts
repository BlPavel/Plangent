import { Router } from 'express';
import type { IterativeRun } from '@contracts';
import { typedRoutes, type ErrorResponse } from '../typed-route';
import { DomainError } from '../../../models/domain-error';
import { getProject } from '../../../core/projects';
import { getTask } from '../../../core/tasks';
import { activeWorkspace, rootForTask } from '../../../core/workspaces';
import { createIterativeTask, createTasksFromFindings } from '../../../core/work/iterative-tasks';
import {
  AuditReportStore,
  CheckpointManager,
  getIterativeEngine,
  type IterativeEngine,
} from '../../../core/execution';

function routeError(error: unknown, res: ErrorResponse): void {
  if (res.headersSent) return;
  const status = error instanceof DomainError ? error.status : 400;
  res.status(status).json({ error: error instanceof Error ? error.message : String(error) });
}

function requireTask(projectId: string, taskId: string) {
  const project = getProject(projectId);
  if (!project || project.kind !== 'project') throw new DomainError('Project not found', 404);
  const task = getTask(taskId);
  if (!task || task.project_id !== projectId) throw new DomainError('Task not found', 404);
  return task;
}

function requireRun(engine: IterativeEngine, projectId: string, taskId: string): IterativeRun {
  requireTask(projectId, taskId);
  const run = engine.getRun(taskId);
  if (!run || run.taskId !== taskId || run.projectId !== projectId) {
    throw new DomainError('Итеративный прогон не найден', 404);
  }
  return run;
}

function requireBodyObject(value: unknown, message = 'Некорректные параметры запроса'): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new DomainError(message, 400);
  return value as Record<string, unknown>;
}

function repoPath(run: IterativeRun): string {
  return activeWorkspace(run.taskId)?.path ?? rootForTask(run.taskId);
}

export function createIterativeRouters(engine: IterativeEngine = getIterativeEngine()) {
  const iterativeRouter = Router({ mergeParams: true });
  const projectRoutes = typedRoutes(iterativeRouter, '/api/projects/:projectId');
  const iterativeTasksRouter = Router({ mergeParams: true });
  const taskRoutes = typedRoutes(iterativeTasksRouter, '/api/projects/:projectId/tasks/:taskId');

  projectRoutes.json('POST /api/projects/:projectId/iterative-tasks', async (req, res) => {
    try {
      const created = await createIterativeTask(req.params.projectId, req.body, engine);
      res.status(201).json(created);
    } catch (error) {
      routeError(error, res);
    }
  });

  taskRoutes.json('GET /api/projects/:projectId/tasks/:taskId/iterative', (req, res) => {
    try {
      res.json(requireRun(engine, req.params.projectId, req.params.taskId));
    } catch (error) {
      routeError(error, res);
    }
  });

  taskRoutes.json('POST /api/projects/:projectId/tasks/:taskId/iterative/start', async (req, res) => {
    try {
      const run = requireRun(engine, req.params.projectId, req.params.taskId);
      res.json(await engine.start(run.id));
    } catch (error) {
      routeError(error, res);
    }
  });

  taskRoutes.json('POST /api/projects/:projectId/tasks/:taskId/iterative/pause', async (req, res) => {
    try {
      const run = requireRun(engine, req.params.projectId, req.params.taskId);
      res.json(await engine.pause(run.id));
    } catch (error) {
      routeError(error, res);
    }
  });

  taskRoutes.json('POST /api/projects/:projectId/tasks/:taskId/iterative/resume', async (req, res) => {
    try {
      const run = requireRun(engine, req.params.projectId, req.params.taskId);
      res.json(await engine.resume(run.id));
    } catch (error) {
      routeError(error, res);
    }
  });

  taskRoutes.json('POST /api/projects/:projectId/tasks/:taskId/iterative/stop', async (req, res) => {
    try {
      const run = requireRun(engine, req.params.projectId, req.params.taskId);
      const body = req.body === undefined || req.body === null ? {} : requireBodyObject(req.body);
      if (body.finalize !== undefined && typeof body.finalize !== 'boolean') {
        throw new DomainError('Поле finalize должно быть логическим', 400);
      }
      res.json(await engine.stop(run.id, { finalize: body.finalize !== false }));
    } catch (error) {
      routeError(error, res);
    }
  });

  taskRoutes.json('POST /api/projects/:projectId/tasks/:taskId/iterative/orchestrator-chat', async (req, res) => {
    try {
      const run = requireRun(engine, req.params.projectId, req.params.taskId);
      res.json({ sessionId: await engine.ensureOrchestratorChat(run.id) });
    } catch (error) {
      routeError(error, res);
    }
  });

  taskRoutes.json('GET /api/projects/:projectId/tasks/:taskId/iterative/alternatives/:iterationId/diff', async (req, res) => {
    try {
      const run = requireRun(engine, req.params.projectId, req.params.taskId);
      if (run.outputMode !== 'code') throw new DomainError('Альтернативы доступны только для задач с кодом', 409);
      const iteration = run.iterations.find(item => item.id === req.params.iterationId);
      if (!iteration) throw new DomainError('Итерация не найдена', 404);
      if (!iteration.altRef) throw new DomainError('У итерации нет сохранённой альтернативы', 409);
      if (!run.baseCommit) throw new DomainError('Не определён базовый коммит задачи', 409);
      const files = await CheckpointManager.diffAlternative(repoPath(run), run.baseCommit, iteration.altRef);
      res.json({ files });
    } catch (error) {
      routeError(error, res);
    }
  });

  taskRoutes.json('POST /api/projects/:projectId/tasks/:taskId/iterative/alternatives/:iterationId/switch', async (req, res) => {
    try {
      const run = requireRun(engine, req.params.projectId, req.params.taskId);
      res.json(await engine.switchAlternative(run.id, req.params.iterationId));
    } catch (error) {
      routeError(error, res);
    }
  });

  taskRoutes.json('POST /api/projects/:projectId/tasks/:taskId/iterative/report/create-task', async (req, res) => {
    try {
      const run = requireRun(engine, req.params.projectId, req.params.taskId);
      if (run.outputMode !== 'report') throw new DomainError('Создание задач доступно только по отчёту', 409);
      res.status(201).json(await createTasksFromFindings(req.params.projectId, req.params.taskId, req.body, engine));
    } catch (error) {
      routeError(error, res);
    }
  });

  taskRoutes.json('POST /api/projects/:projectId/tasks/:taskId/iterative/report/export', (req, res) => {
    try {
      const run = requireRun(engine, req.params.projectId, req.params.taskId);
      if (run.outputMode !== 'report') throw new DomainError('Экспорт доступен только для отчёта', 409);
      const body = req.body === undefined || req.body === null ? {} : requireBodyObject(req.body);
      let findingIds: string[] | undefined;
      if (body.findingIds !== undefined) {
        if (!Array.isArray(body.findingIds) || body.findingIds.some(id => typeof id !== 'string')) {
          throw new DomainError('Список находок должен быть массивом строк', 400);
        }
        findingIds = body.findingIds;
      }
      let targetPath: string | undefined;
      if (body.targetPath !== undefined) {
        if (typeof body.targetPath !== 'string') throw new DomainError('Путь сохранения отчёта должен быть строкой', 400);
        targetPath = body.targetPath;
      }
      const exported = AuditReportStore.exportReport(run.id, {
        ...(findingIds !== undefined ? { findingIds } : {}),
        ...(targetPath !== undefined ? { targetPath } : {}),
      });
      res.json(exported);
    } catch (error) {
      routeError(error, res);
    }
  });

  return { iterativeRouter, iterativeTasksRouter };
}

export const { iterativeRouter, iterativeTasksRouter } = createIterativeRouters();
