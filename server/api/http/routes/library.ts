import { typedRoutes } from '../typed-route';
import { Router } from 'express';
import { getProject } from '../../../core/projects';
import {
  ARCHITECTURE_PROTOCOL,
  QA_PROTOCOL,
  PLAN_PROTOCOL_LOCKED,
  LibraryOperationError,
  defaultInstructionText,
  detachLibraryItem,
  excludeLibraryItem,
  getLibraryItem,
  getLibraryItemOverride,
  instructionTextState,
  libraryItemsFor,
  listLibraryItems,
  removeLibraryItem,
  removeLibraryOverride,
  saveLibraryItem,
  saveLibraryOverride,
  syncAllInstructions,
} from '../../../core/settings';
import {
  ProposalConflict,
  applyProposal,
  listProposals,
  rejectProposal,
} from '../../../core/work';
import { LibraryItemType, LibraryScope } from '../../../models';

export const libraryRouter = Router();
const libraryRouterRoutes = typedRoutes(libraryRouter, '/api/library');

libraryRouterRoutes.json('GET /api/library/proposals', (req, res) => {
  res.json(listProposals({
    projectId: typeof req.query.projectId === 'string' ? req.query.projectId : undefined,
    sessionId: typeof req.query.sessionId === 'string' ? req.query.sessionId : undefined,
  }));
});
libraryRouterRoutes.json('POST /api/library/proposals/:proposalId/apply', async (req, res) => {
  try {
    const item = await applyProposal(req.params.proposalId, req.body.availability);
    res.json(item);
  } catch (e) {
    res.status(e instanceof ProposalConflict ? 409 : 400).json({ error: e instanceof Error ? e.message : String(e) });
  }
});
libraryRouterRoutes.json('POST /api/library/proposals/:proposalId/reject', (req, res) => {
  try { res.json(rejectProposal(req.params.proposalId)); }
  catch (e) { res.status(e instanceof ProposalConflict ? 409 : 400).json({ error: e instanceof Error ? e.message : String(e) }); }
});

libraryRouterRoutes.json('GET /api/library/interview-instruction/defaults', (_req, res) =>
  res.json({ content: defaultInstructionText('interview-instruction') }));

libraryRouterRoutes.json('GET /api/library/code-fixer-instruction/defaults', (_req, res) => {
  res.json({ content: defaultInstructionText('code-fixer-instruction') });
});

libraryRouterRoutes.json('GET /api/library/commit-rules/defaults', (_req, res) => {
  res.json({ content: defaultInstructionText('commit-rules') });
});

libraryRouterRoutes.json('GET /api/library/mr-rules/defaults', (_req, res) => {
  res.json({ content: defaultInstructionText('mr-rules') });
});

libraryRouterRoutes.json('GET /api/library/mr-review-instruction/defaults', (_req, res) => {
  res.json({ content: defaultInstructionText('mr-review-instruction') });
});

libraryRouterRoutes.json('GET /api/library/plan-review-instruction/defaults', (_req, res) => {
  res.json({ content: defaultInstructionText('plan-review-instruction') });
});

libraryRouterRoutes.json('GET /api/library/architecture-review-instruction/defaults', (_req, res) => {
  res.json({ content: defaultInstructionText('architecture-review-instruction') });
});
libraryRouterRoutes.json('GET /api/library/architecture-template/defaults', (_req, res) => {
  res.json({
    content: defaultInstructionText('architecture-template'),
    lockedProtocol: ARCHITECTURE_PROTOCOL,
  });
});
libraryRouterRoutes.json('GET /api/library/qa-review-instruction/defaults', (_req, res) => {
  res.json({ content: defaultInstructionText('qa-review-instruction') });
});
libraryRouterRoutes.json('GET /api/library/qa-template/defaults', (_req, res) => {
  res.json({
    content: defaultInstructionText('qa-template'),
    lockedProtocol: QA_PROTOCOL,
  });
});

libraryRouterRoutes.json('GET /api/library/instruction-guide/defaults', (_req, res) => {
  res.json({ content: defaultInstructionText('instruction-guide') });
});

libraryRouterRoutes.json('GET /api/library/plan-template/defaults', (_req, res) => {
  res.json({
    lockedProtocol: PLAN_PROTOCOL_LOCKED,
  });
});

libraryRouterRoutes.json('GET /api/library', (req, res) => {
  const { type, scope, projectId, forProject } = req.query;
  // Everything that applies to a project or group, with its origin (global / group / direct).
  if (typeof forProject === 'string') {
    const project = getProject(forProject);
    if (!project) return res.status(404).json({ error: 'Project not found' });
    return res.json(libraryItemsFor(project, type as LibraryItemType | undefined));
  }
  const items = listLibraryItems({
    type: type as LibraryItemType | undefined,
    scope: scope as LibraryScope | undefined,
    projectId: projectId as string | undefined,
  });
  res.json(items);
});

libraryRouterRoutes.json('GET /api/library/instruction-text', (req, res) => {
  try {
    res.json(instructionTextState(
      req.query.type as string,
      req.query.scope as string,
      req.query.projectId as string | undefined,
    ));
  } catch (error) { operationError(res, error); }
});

libraryRouterRoutes.json('GET /api/library/:id', (req, res) => {
  const item = getLibraryItem(req.params.id);
  if (!item) return res.status(404).json({ error: 'Not found' });
  res.json(item);
});

function operationError(res: { status(code: number): { json(body: { error: string }): unknown } }, error: unknown) {
  return res.status(operationStatus(error)).json({ error: error instanceof Error ? error.message : String(error) });
}

function operationStatus(error: unknown): number {
  if (error instanceof LibraryOperationError) return error.status;
  const status = (error as { status?: unknown } | null)?.status;
  return typeof status === 'number' && status >= 400 ? status : 400;
}

libraryRouterRoutes.json('POST /api/library', async (req, res) => {
  try {
    const body = req.body;
    res.status(201).json(await saveLibraryItem({
      ...body,
      targets: body.targets ?? (body.project_id ? [body.project_id] : []),
    }));
  } catch (error) { operationError(res, error); }
});
libraryRouterRoutes.json('PUT /api/library/:id', async (req, res) => {
  try { res.json(await saveLibraryItem(req.body, { id: req.params.id })); }
  catch (error) { operationError(res, error); }
});
libraryRouterRoutes.json('POST /api/library/:id/detach', async (req, res) => {
  try {
    res.status(201).json(await detachLibraryItem(req.params.id, req.body.projectId, req.body.changes));
  } catch (error) { operationError(res, error); }
});
libraryRouterRoutes.json('POST /api/library/:id/exclude', async (req, res) => {
  try { await excludeLibraryItem(req.params.id, req.body.projectId); res.json({ ok: true }); }
  catch (error) { operationError(res, error); }
});
libraryRouterRoutes.json('DELETE /api/library/:id', async (req, res) => {
  try { await removeLibraryItem(req.params.id); res.json({ ok: true }); }
  catch (error) { operationError(res, error); }
});

// Override content for specific agent type
libraryRouterRoutes.json('GET /api/library/:id/overrides/:agentType', (req, res) => {
  const item = getLibraryItem(req.params.id);
  if (!item) return res.status(404).json({ error: 'Not found' });
  res.json({ content: getLibraryItemOverride(req.params.id, req.params.agentType) });
});

libraryRouterRoutes.json('PUT /api/library/:id/overrides/:agentType', async (req, res) => {
  try { await saveLibraryOverride(req.params.id, req.params.agentType, req.body.content); res.json({ ok: true }); }
  catch (error) { operationError(res, error); }
});
libraryRouterRoutes.json('DELETE /api/library/:id/overrides/:agentType', async (req, res) => {
  try { await removeLibraryOverride(req.params.id, req.params.agentType); res.json({ ok: true }); }
  catch (error) { operationError(res, error); }
});

// Manual full re-sync
libraryRouterRoutes.json('POST /api/library/sync', async (_req, res) => {
  try {
    await syncAllInstructions();
    res.json({ ok: true });
  } catch (e) {
    res.status(500).json({ error: String(e) });
  }
});
