import { Router } from 'express';
import type { ErrorResponse } from '../typed-route';
import { typedRoutes } from '../typed-route';
import { getProject } from '../../../core/projects';
import {
  FEEDBACK_SETTING_KEYS,
  cancelFeedbackRun,
  closeCycle,
  getDashboard,
  getFeedbackSettings,
  listCards,
  listRuns,
  saveFeedbackSettings,
  startFeedbackRun,
  updateCyclePassport,
} from '../../../core/feedback';
import type { FeedbackSettingsScope } from '../../../core/feedback';
import { DomainError } from '../../../models/domain-error';
import type {
  CyclePassportEntry,
  FeedbackAgentSelection,
  FeedbackRunKind,
  FeedbackScope,
  FeedbackSettings,
  FeedbackStage,
} from '../../../models/feedback';

export const feedbackRouter = Router();
const feedbackRoutes = typedRoutes(feedbackRouter, '/api/feedback');

const FEEDBACK_STAGES: readonly FeedbackStage[] = ['architecture', 'planning', 'implementation', 'review', 'qa'];
const RUN_KINDS: readonly FeedbackRunKind[] = ['extract', 'analyze', 'extract_and_analyze'];

function nonEmptyString(value: unknown, label: string): string {
  if (typeof value !== 'string' || !value.trim()) {
    throw new DomainError(`${label} must be a non-empty string`, 400);
  }
  return value.trim();
}

function optionalString(value: unknown, label: string): string | undefined {
  if (value === undefined) return undefined;
  if (typeof value !== 'string') throw new DomainError(`${label} must be a string`, 400);
  const trimmed = value.trim();
  return trimmed || undefined;
}

function requireObject(value: unknown, label = 'body'): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new DomainError(`Invalid ${label}`, 400);
  }
  return value as Record<string, unknown>;
}

function parseScope(scopeValue: unknown, scopeIdValue: unknown): { scope: FeedbackScope; scopeId: string } {
  if (scopeValue !== 'project' && scopeValue !== 'group') {
    throw new DomainError('Invalid feedback scope', 400);
  }
  const scopeId = nonEmptyString(scopeIdValue, 'scopeId');
  const target = getProject(scopeId);
  if (!target) throw new DomainError('Project not found', 404);
  if (target.kind !== scopeValue) {
    throw new DomainError(
      scopeValue === 'project' ? 'Feedback scope target must be a project' : 'Feedback scope target must be a group',
      400,
    );
  }
  return { scope: scopeValue, scopeId };
}

function parseSettingsScope(
  scopeValue: unknown,
  scopeIdValue: unknown,
): { scope: FeedbackSettingsScope; scopeId?: string } {
  if (scopeValue === 'global') {
    if (scopeIdValue !== undefined && typeof scopeIdValue !== 'string') {
      throw new DomainError('scopeId must be a string', 400);
    }
    return { scope: 'global' };
  }
  return parseScope(scopeValue, scopeIdValue);
}

function parseStage(value: unknown): FeedbackStage | undefined {
  if (value === undefined) return undefined;
  if (typeof value !== 'string' || !(FEEDBACK_STAGES as readonly string[]).includes(value)) {
    throw new DomainError('Invalid feedback stage', 400);
  }
  return value as FeedbackStage;
}

function handleRouteError(error: unknown, res: ErrorResponse): void {
  if (error instanceof DomainError) {
    res.status(error.status).json({ error: error.message });
    return;
  }
  res.status(500).json({ error: error instanceof Error ? error.message : String(error) });
}

feedbackRoutes.json('GET /api/feedback/dashboard', (req, res) => {
  try {
    const { scope, scopeId } = parseScope(req.query.scope, req.query.scopeId);
    const baselineCycleId = optionalString(req.query.baselineCycleId, 'baselineCycleId');
    res.json(getDashboard(scope, scopeId, baselineCycleId));
  } catch (error) { handleRouteError(error, res); }
});

feedbackRoutes.json('GET /api/feedback/cards', (req, res) => {
  try {
    const { scope, scopeId } = parseScope(req.query.scope, req.query.scopeId);
    const cycleId = optionalString(req.query.cycleId, 'cycleId');
    const category = optionalString(req.query.category, 'category');
    const stage = parseStage(req.query.stage);
    res.json(listCards({ scope, scopeId, cycleId, category, stage }));
  } catch (error) { handleRouteError(error, res); }
});

feedbackRoutes.json('POST /api/feedback/runs', async (req, res) => {
  try {
    const body = requireObject(req.body);
    const { scope, scopeId } = parseScope(body.scope, body.scopeId);
    const kind = body.kind;
    if (typeof kind !== 'string' || !(RUN_KINDS as readonly string[]).includes(kind)) {
      throw new DomainError('Invalid feedback run kind', 400);
    }
    const run = await startFeedbackRun({
      scope,
      scopeId,
      kind: kind as FeedbackRunKind,
      extractor: body.extractor as FeedbackAgentSelection | undefined,
      analyzer: body.analyzer as FeedbackAgentSelection | undefined,
    });
    res.json(run);
  } catch (error) { handleRouteError(error, res); }
});

feedbackRoutes.json('GET /api/feedback/runs', (req, res) => {
  try {
    const { scope, scopeId } = parseScope(req.query.scope, req.query.scopeId);
    const cycleId = optionalString(req.query.cycleId, 'cycleId');
    res.json(listRuns(scope, scopeId, cycleId));
  } catch (error) { handleRouteError(error, res); }
});

feedbackRoutes.json('POST /api/feedback/runs/:runId/cancel', async (req, res) => {
  try {
    res.json(await cancelFeedbackRun(req.params.runId));
  } catch (error) { handleRouteError(error, res); }
});

feedbackRoutes.json('PUT /api/feedback/cycles/:cycleId/passport', (req, res) => {
  try {
    const body = requireObject(req.body);
    if (!Array.isArray(body.passport)) throw new DomainError('passport must be an array', 400);
    res.json(updateCyclePassport(
      req.params.cycleId,
      body.passport as Omit<CyclePassportEntry, 'id' | 'created_at'>[],
    ));
  } catch (error) { handleRouteError(error, res); }
});

feedbackRoutes.json('POST /api/feedback/cycles/:cycleId/close', (req, res) => {
  try {
    const body = req.body === undefined ? {} : requireObject(req.body);
    if (body.passport !== undefined && !Array.isArray(body.passport)) {
      throw new DomainError('passport must be an array', 400);
    }
    res.json(closeCycle(
      req.params.cycleId,
      body.passport as Omit<CyclePassportEntry, 'id' | 'created_at'>[] | undefined,
    ));
  } catch (error) { handleRouteError(error, res); }
});

feedbackRoutes.json('GET /api/feedback/settings', (req, res) => {
  try {
    const { scope, scopeId } = parseSettingsScope(req.query.scope, req.query.scopeId);
    res.json(getFeedbackSettings(scope, scopeId));
  } catch (error) { handleRouteError(error, res); }
});

feedbackRoutes.json('PUT /api/feedback/settings', (req, res) => {
  try {
    const body = requireObject(req.body);
    const { scope, scopeId } = parseSettingsScope(body.scope, body.scopeId);
    if (body.settings !== undefined && (!body.settings || typeof body.settings !== 'object' || Array.isArray(body.settings))) {
      throw new DomainError('settings must be an object', 400);
    }
    if (body.reset !== undefined) {
      if (!Array.isArray(body.reset)) throw new DomainError('reset must be an array', 400);
      for (const key of body.reset) {
        if (typeof key !== 'string' || !(FEEDBACK_SETTING_KEYS as readonly string[]).includes(key)) {
          throw new DomainError(`Unknown feedback setting: ${String(key)}`, 400);
        }
      }
    }
    res.json(saveFeedbackSettings(scope, scopeId, {
      settings: body.settings as Partial<FeedbackSettings> | undefined,
      reset: body.reset as (keyof FeedbackSettings)[] | undefined,
    }));
  } catch (error) { handleRouteError(error, res); }
});
