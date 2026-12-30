import { Router } from 'express';
import { typedRoutes } from '../typed-route';
import { localOrigin } from '../local-origin';
import { developerAuth } from '../developer-auth';
import {
  applyProposal,
  createSession,
  listAssistantAgents,
  listProposals,
  listSessions,
  rejectProposal,
} from '../../../core/assistant';
import type { AssistantSessionCreateBody } from '@contracts';

export const assistantRouter = Router();
const routes = typedRoutes(assistantRouter, '/api/assistant');

assistantRouter.use(localOrigin);

function sendAssistantError(
  res: { status(code: number): { json(body: unknown): unknown } },
  error: unknown,
): void {
  const status = (error as { status?: unknown } | null)?.status;
  const code = typeof status === 'number' && status >= 400 && status < 600 ? status : 400;
  res.status(code).json({ error: error instanceof Error ? error.message : String(error) });
}

routes.json('GET /api/assistant/agents', (_req, res) => {
  res.json(listAssistantAgents());
});

routes.json('GET /api/assistant/sessions', (_req, res) => {
  res.json(listSessions());
});

routes.json('POST /api/assistant/sessions', (req, res) => {
  try {
    const body = (req.body ?? {}) as AssistantSessionCreateBody;
    res.status(201).json(createSession(body));
  } catch (error) {
    sendAssistantError(res, error);
  }
});

routes.json('GET /api/assistant/proposals', (req, res) => {
  try {
    const sessionId = typeof req.query.sessionId === 'string' ? req.query.sessionId : undefined;
    res.json(listProposals(sessionId));
  } catch (error) {
    sendAssistantError(res, error);
  }
});

routes.json('POST /api/assistant/proposals/:id/apply', developerAuth, async (req, res) => {
  try {
    res.json(await applyProposal(req.params.id));
  } catch (error) {
    sendAssistantError(res, error);
  }
});

routes.json('POST /api/assistant/proposals/:id/reject', developerAuth, (req, res) => {
  try {
    res.json(rejectProposal(req.params.id));
  } catch (error) {
    sendAssistantError(res, error);
  }
});
