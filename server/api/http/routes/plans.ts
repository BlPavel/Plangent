import { typedRoutes } from '../typed-route';
import { Router, Request, Response, NextFunction } from 'express';
import { getLatestPlan, listPlans, createPlan, updatePlan, parsePlanSteps, markStepDone, setStepDone, getPlan } from '../../../core/preparation/plans';
import { getTask } from '../../../core/tasks';
import { reconcileDeviationsWithPlan } from '../../../core/execution';
import { DomainError } from '../../../models/domain-error';

export const plansRouter = Router({ mergeParams: true });
const plansRouterRoutes = typedRoutes(plansRouter, '/api/projects/:projectId/tasks/:taskId/plans');
plansRouter.use((req, res, next) => {
  const task = getTask(req.params.taskId);
  if (!task || task.project_id !== req.params.projectId) return res.status(404).json({ error: 'Task not found' });
  if (!['GET', 'HEAD'].includes(req.method) && task.status === 'done')
    return res.status(409).json({ error: 'Завершённая задача доступна только для чтения' });
  next();
});

plansRouterRoutes.json('GET /api/projects/:projectId/tasks/:taskId/plans', (req, res) => {
  const t = getTask(req.params.taskId);
  if (!t) return res.status(404).json({ error: 'Task not found' });
  res.json(listPlans(t.id));
});

plansRouterRoutes.json('GET /api/projects/:projectId/tasks/:taskId/plans/latest', (req, res) => {
  const t = getTask(req.params.taskId);
  if (!t) return res.status(404).json({ error: 'Task not found' });
  const plan = getLatestPlan(t.id);
  if (!plan) return res.status(404).json({ error: 'No plan yet' });
  res.json({ ...plan, steps: parsePlanSteps(plan.content) });
});

function planChanges(before: string, after: string): { changed: string[]; removed: string[] } {
  const signature = (step: { text: string; parallelGroup?: string; analysisLinks?: string[] }) =>
    JSON.stringify([step.text.trim(), step.parallelGroup ?? '', step.analysisLinks ?? []]);
  const previous = new Map(parsePlanSteps(before).filter(step => step.id).map(step => [step.id!.toLowerCase(), step]));
  const current = parsePlanSteps(after);
  const present = new Set(current.map(step => step.id?.toLowerCase()).filter(Boolean));
  const changed = current.filter(step => {
    if (!step.id) return false;
    const old = previous.get(step.id.toLowerCase());
    return old !== undefined && signature(old) !== signature(step);
  }).map(step => step.id!.toLowerCase());
  const removed = [...previous.keys()].filter(id => !present.has(id));
  return { changed, removed };
}

plansRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/plans', (req, res) => {
  const t = getTask(req.params.taskId);
  if (!t) return res.status(404).json({ error: 'Task not found' });
  const { content } = req.body;
  if (typeof content !== 'string') return res.status(400).json({ error: 'content required' });
  const previous = getLatestPlan(t.id);
  const plan = createPlan({ task_id: t.id, content });
  if (previous) reconcileDeviationsWithPlan(t.id, planChanges(previous.content, plan.content));
  res.status(201).json({ ...plan, steps: parsePlanSteps(plan.content) });
});

plansRouterRoutes.json('PATCH /api/projects/:projectId/tasks/:taskId/plans/:planId', (req, res) => {
  const { content } = req.body;
  if (typeof content !== 'string') return res.status(400).json({ error: 'content required' });
  const previous = getPlan(req.params.planId);
  const plan = updatePlan(req.params.planId, content);
  if (!plan) return res.status(404).json({ error: 'Not found' });
  if (previous) reconcileDeviationsWithPlan(plan.task_id, planChanges(previous.content, plan.content));
  res.json({ ...plan, steps: parsePlanSteps(plan.content) });
});

plansRouterRoutes.json('POST /api/projects/:projectId/tasks/:taskId/plans/:planId/step/:stepIndex/done', (req, res) => {
  const { planId, stepIndex } = req.params;
  const idx = parseInt(stepIndex, 10);
  if (isNaN(idx)) return res.status(400).json({ error: 'Invalid step index' });

  const plan = getPlan(planId);
  if (!plan) return res.status(404).json({ error: 'Not found' });

  const newContent = markStepDone(plan.content, idx);
  const updated = updatePlan(planId, newContent);
  res.json({ ...updated!, steps: parsePlanSteps(updated!.content) });
});

plansRouterRoutes.json('PATCH /api/projects/:projectId/tasks/:taskId/plans/:planId/step/:stepIndex', (req, res) => {
  const { planId, stepIndex } = req.params;
  const idx = parseInt(stepIndex, 10);
  if (isNaN(idx)) return res.status(400).json({ error: 'Invalid step index' });
  if (typeof req.body.done !== 'boolean') return res.status(400).json({ error: 'done boolean required' });

  const plan = getPlan(planId);
  if (!plan) return res.status(404).json({ error: 'Not found' });

  const newContent = setStepDone(plan.content, idx, req.body.done);
  const updated = updatePlan(planId, newContent);
  res.json({ ...updated!, steps: parsePlanSteps(updated!.content) });
});

plansRouter.use((error: unknown, _req: Request, res: Response, _next: NextFunction) => {
  if (res.headersSent) return;
  const status = error instanceof DomainError ? error.status : 400;
  res.status(status).json({ error: error instanceof Error ? error.message : String(error) });
});
