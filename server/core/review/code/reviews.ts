import { createCodeReviewRepository } from '../../../infrastructure/db/repositories/review/code/service-repository';
import { parseReply, reviewBrief, sendReviewBatch } from '../kernel';
import { runAgentWork, updateSession } from '../../agents';
import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
import path from 'node:path';
import { codePath, readCodeFile } from '../../files';
import { DomainError } from '../../../models/domain-error';
import { repositoryInfo, localBranches, localBranchHead, reviewCommitCount, oldFile, diffFile, treeChanges, snapshot, remoteMergeBase } from '../../../infrastructure/git/operations';
import type { RepositoryInfo } from '../../../infrastructure/git/operations';
import type { CodeReview, CodeReviewItem, CodeReviewMessageKind, CreateCodeReviewItem, UpdateCodeReviewItem } from '../../../models/code-review';
import { moduleDependencies } from '../dependencies';

import { cancelReviewerQueue } from '../kernel/reviewer-queue';
import { cancelAutoFix, getAutoFixState } from './auto-fix';
import { stopReviewTurns } from '../kernel/stop';
import { captureRound } from './rounds';
import type { AgentSession } from '../../agents';
import { broadcast } from '../../shared';
import { CODE_FIXER_PROTOCOL, resolveMrReplyInstruction } from '../../settings';
import {
  externalColleagueText, externalThreadText, newExternalNotes, shouldImportThread, toThread,
  type ExternalNote, type ExternalThread,
} from './external';
import { resolveCodeHost } from '../../git';
import { IntegrationError } from '../../integrations';
import type { CodeHost, HostNote } from '../../../models/code-host';

type Draft = { comparison_ref?: string } & Omit<CreateCodeReviewItem, 'review_id' | 'round_id' | 'author' | 'status' | 'answer' | 'carried_from_item_id' | 'outdated'>;
type AgentRound = { reviewId: string; roundId: string; sessionId: string };
type CloseMode = 'require_resolved' | 'carry' | 'close';
const unresolved = (item: CodeReviewItem) => !item.closed;
/** The agent replied and the thread waits for the developer (no reply of theirs queued yet). */
const waiting = (item: CodeReviewItem) => !item.closed && ['done', 'answered', 'needs_decision'].includes(item.status);
const canReplyInGitLab = (item: CodeReviewItem) => !item.closed || item.status === 'rejected' || item.status === 'done';
const sameExternalNotes = (a: ExternalNote[], b: ExternalNote[]) => a.length === b.length
  && a.every((note, index) => note.id === b[index].id && note.author === b[index].author
    && note.body === b[index].body && note.mine === b[index].mine);
function captureHook(action: () => void): void {
  try {
    action();
  } catch (error) {
    console.error('[feedback] capture hook failed:', error);
  }
}
function reviewTaskId(origin: string | undefined | null, originId: string | null | undefined): string | null {
  return origin === 'task' && typeof originId === 'string' && originId ? originId : null;
}
function codeReviewContext(item: Pick<CodeReviewItem, 'scope' | 'file' | 'line_start' | 'line_end' | 'code_snippet'>): string {
  return JSON.stringify({
    scope: item.scope,
    file: item.file,
    line_start: item.line_start,
    line_end: item.line_end,
    code_snippet: item.code_snippet,
  });
}
function gitlabThreadContext(item: Pick<CodeReviewItem,
  'external_discussion_id' | 'external_mr_iid' | 'external_mr_url' | 'external_path' | 'external_line' | 'external_notes'>): string {
  return JSON.stringify({
    discussion_id: item.external_discussion_id,
    mr_iid: item.external_mr_iid,
    mr_url: item.external_mr_url,
    path: item.external_path,
    line: item.external_line,
    notes: (item.external_notes ?? []).map(note => ({ author: note.author, body: note.body })),
  });
}
function gitlabThreadText(item: Pick<CodeReviewItem, 'external_notes' | 'text'>): string {
  const colleagueText = (item.external_notes ?? [])
    .filter(note => !note.mine)
    .map(note => note.body.trim())
    .filter(Boolean)
    .join('\n\n');
  return colleagueText || item.text;
}
function appendSentNote(notes: ExternalNote[], sent: HostNote | undefined, body: string): ExternalNote[] {
  if (sent && notes.some(note => note.id === sent.id)) return notes;
  if (!sent && notes.some(note => note.mine && note.body === body)) return notes;
  if (!sent && notes.some(note => note.body === body)) return notes;
  const maxId = notes.reduce((max, note) => Math.max(max, Number.isFinite(note.id) ? note.id : 0), 0);
  return [...notes, {
    id: sent?.id ?? maxId + 1,
    author: sent?.author?.name || sent?.author?.username || 'Вы',
    body: sent?.body ?? body,
    mine: true,
  }];
}
const projectLocks = new WeakMap<object, Map<string, Promise<unknown>>>();
const noGitHead = ''; // Non-null identity reserved for projects without Git; never a Git revision.
const missingHash = 'missing'; // Viewed mark of a file that is absent from the worktree (a deletion).

export function createReviewService(records = createCodeReviewRepository(), dependencies: {
  repository?: typeof repositoryInfo;
  branches?: typeof localBranches;
  closeSession?: (id: string) => Promise<void>;
  cancelSession?: (id: string) => Promise<void>;
  startSession?: (id: string) => Promise<unknown>;
  sendPrompt?: (id: string, content: { type: 'text'; text: string }[]) => Promise<void>;
  resolveHost?: (projectId: string) => Promise<{ host: CodeHost }>;
} = {}, workspaceId?: string, taskId?: string) {
  const { store } = records;
  const queries = records;
  const repository = dependencies.repository ?? repositoryInfo;
  const branches = dependencies.branches ?? localBranches;
  const resolveHost = dependencies.resolveHost ?? resolveCodeHost;
  const locks = projectLocks.get(records.identity) ?? new Map<string, Promise<unknown>>();
  projectLocks.set(records.identity, locks);
  // All lifecycle mutations for a project share a queue, including first-draft creation.
  async function exclusive<T>(projectId: string, action: () => Promise<T>): Promise<T> {
    const previous = locks.get(projectId) ?? Promise.resolve();
    const work = previous.catch(() => {}).then(action);
    locks.set(projectId, work);
    try { return await work; } finally { if (locks.get(projectId) === work) locks.delete(projectId); }
  }
  function project(projectId: string) {
    const row = queries.rowSelectProjects(projectId) as
      { id: string; repo_path: string; kind: string } | undefined;
    if (!row || (row.kind !== 'project' && !(row.kind === 'group' && taskId && queries.projectSelectTasks(taskId, projectId)))) throw new DomainError('Project not found', 404);
    if (workspaceId) {
      const workspace = queries.findReadyWorkspaceForProject(workspaceId, projectId) as { path: string } | undefined;
      if (!workspace) throw new DomainError('Workspace not found', 404);
      return { ...row, repo_path: workspace.path };
    }
    return row;
  }
  function reviewFor(projectId: string, id: string) {
    project(projectId);
    const review = store.getReview(id);
    if (!review || review.project_id !== projectId) throw new DomainError('Review not found', 404);
    return review;
  }
  function matches(review: CodeReview, info: RepositoryInfo | null) {
    if (review.workspace_id !== (workspaceId ?? null)) return false;
    return info ? review.branch === info.branch && (info.branch !== null || review.head_commit === info.head)
      : review.branch === null && review.head_commit === noGitHead;
  }
  async function context(projectId: string) {
    const root = project(projectId).repo_path;
    const info = await repository(root);
    if (info) {
      const open = store.listOpenReviewsInReadyCheckouts(projectId);
      if (open.length) {
        const existing = new Set(await branches(root));
        for (const review of open) {
          if (matches(review, info)) {
            queries.contextUpdateCodeReview(info.head ?? noGitHead, review.id);
          } else if (review.branch !== null && !existing.has(review.branch) && review.branch !== info.branch) {
            store.updateReview(review.id, { status: 'abandoned', head_end: review.head_last || review.head_start });
            // Abandoned means a missing branch, not a completed review.
            queries.contextUpdateCodeReview2(review.id);
          }
        }
      }
    }
    return { root, info };
  }
  function editable(review: CodeReview, info: RepositoryInfo | null) {
    if (review.status !== 'open' || !matches(review, info)) throw new DomainError('Review is read-only', 409);
  }
  function filePath(root: string, file: string) {
    return path.relative(codePath(root, '', true), codePath(root, file)).replace(/\\/g, '/');
  }
  function validateDraft(root: string, info: RepositoryInfo | null, data: Draft): Draft {
    if (!data || typeof data !== 'object' || !['line', 'file', 'general'].includes(data.scope)
      || !['fix', 'question'].includes(data.kind) || typeof data.text !== 'string' || !data.text.trim())
      throw new DomainError('Invalid review item');
    if (data.refs !== undefined && (!Array.isArray(data.refs) || data.refs.some(ref => typeof ref !== 'string')))
      throw new DomainError('Invalid refs');
    if (data.side !== undefined && data.side !== 'new' && data.side !== 'old') throw new DomainError('Invalid side');
    if (data.code_snippet !== undefined && typeof data.code_snippet !== 'string') throw new DomainError('Invalid snippet');
    if (!info && data.scope !== 'file' && data.scope !== 'general') throw new DomainError('Line items require Git');
    if (!info && data.side === 'old') throw new DomainError('Old-side items require Git');
    if (data.scope === 'general') {
      if (data.file != null || data.line_start != null || data.line_end != null) throw new DomainError('Invalid general item');
    } else {
      if (typeof data.file !== 'string') throw new DomainError('File required');
      data = { ...data, file: filePath(root, data.file) };
      if (data.scope === 'file' && (data.line_start != null || data.line_end != null)) throw new DomainError('Invalid file item');
      if (data.scope === 'line' && (!Number.isSafeInteger(data.line_start) || data.line_start! < 1
        || (data.line_end != null && (!Number.isSafeInteger(data.line_end) || data.line_end < data.line_start!))))
        throw new DomainError('Invalid line range');
    }
    return data;
  }
  async function snippet(root: string, info: RepositoryInfo | null, data: Draft): Promise<string> {
    if (data.scope !== 'line') return data.code_snippet ?? '';
    // The server captures the original selection rather than trusting a client-provided snippet.
    const comparison = data.comparison_ref ? await remoteMergeBase(root, data.comparison_ref, info?.head ?? 'HEAD') : data.comparison_base ?? null;
    const change = comparison ? (await treeChanges(root, comparison, info?.head ?? 'HEAD')).changes.find(c => c.path === data.file) : undefined;
    const content = comparison
      ? await oldFile(root, data.side === 'old' ? change?.originalPath ?? data.file! : data.file!, data.side === 'old' ? comparison : info?.head ?? 'HEAD')
      : data.side === 'old'
      ? await oldFile(root, data.file!, info?.head ?? 'HEAD')
      : (await readCodeFile(root, data.file!)).content;
    if (content === undefined) throw new DomainError('Line items require a text file');
    const lines = content.replace(/\r\n/g, '\n').split('\n');
    const end = data.line_end ?? data.line_start!;
    if (end > lines.length) throw new DomainError('Line range outside file');
    const result = lines.slice(data.line_start! - 1, end).join('\n');
    if (!result) throw new DomainError('Empty line snippet');
    return result;
  }
  async function bindExternalThread(root: string, info: RepositoryInfo | null, thread: ExternalThread) {
    const empty = { scope: 'general' as const, file: null, line_start: null, line_end: null, side: thread.side, code_snippet: '' };
    if (!thread.path) return empty;
    let rel: string;
    try { rel = filePath(root, thread.path); } catch { return empty; }
    let exists = false, diskContent: string | null = null;
    try {
      const file = await readCodeFile(root, rel);
      exists = true;
      if (typeof file.content === 'string') diskContent = file.content;
    } catch { exists = false; }
    const line = Number.isSafeInteger(thread.line) && thread.line! >= 1 ? thread.line! : null;
    let snippet: string | null = null;
    if (line !== null) {
      let content: string | null = null;
      if (thread.side === 'new') content = diskContent;
      else {
        try { content = await oldFile(root, rel, info?.head ?? 'HEAD'); } catch { content = null; }
      }
      if (content !== null) {
        const lines = content.replace(/\r\n/g, '\n').split('\n');
        if (line <= lines.length) snippet = lines.slice(line - 1, line).join('\n');
      }
    }
    if (line !== null && snippet !== null)
      return { scope: 'line' as const, file: rel, line_start: line, line_end: line, side: thread.side, code_snippet: snippet };
    if (exists) return { scope: 'file' as const, file: rel, line_start: null, line_end: null, side: thread.side, code_snippet: '' };
    return empty;
  }
  async function ensureSame(root: string, info: RepositoryInfo | null) {
    if (JSON.stringify(await repository(root)) !== JSON.stringify(info)) throw new DomainError('Repository changed; retry', 409);
  }
  function createCurrent(projectId: string, info: RepositoryInfo | null, origin: 'project' | 'task', originId: string) {
    return store.createReview({ project_id: projectId, branch: info?.branch ?? null,
      workspace_id: workspaceId,
      head_commit: info?.branch ? null : info?.head ?? noGitHead,
      head_start: info?.head ?? noGitHead, origin, origin_id: originId });
  }
  function openCurrent(projectId: string, info: RepositoryInfo | null) {
    return store.getOpenReview(projectId, info?.branch ?? null, info?.head ?? noGitHead, workspaceId);
  }
  function checkOrigin(projectId: string, origin: string, originId: string) {
    if (origin !== 'project' && origin !== 'task') throw new DomainError('Invalid origin');
    if (origin === 'project' && originId !== projectId) throw new DomainError('Invalid project origin');
    if (origin === 'task' && !queries.checkOriginSelectTasks(originId, projectId))
      throw new DomainError('Task not found', 404);
  }
  async function addDraft(projectId: string, input: Draft, origin: 'project' | 'task' = 'project', originId = projectId, author: 'developer' | 'agent' = 'developer', agentRound?: AgentRound) {
    return exclusive(projectId, async () => {
      const { root, info } = await context(projectId);
      if (agentRound) {
        const review = reviewFor(projectId, agentRound.reviewId);
        editable(review, info);
        const session = sessionFor(agentRound.sessionId);
        if (!session.metadata.task_review_active || !store.listRounds(review.id).some(round => round.id === agentRound.roundId && round.session_id === session.id))
          throw new DomainError('No active code review round', 403);
      }
      const data = validateDraft(root, info, input);
      checkOrigin(projectId, origin, originId);
      if (data.comparison_ref !== undefined && (typeof data.comparison_ref !== 'string' || !data.comparison_ref.startsWith('origin/'))) throw new DomainError('Invalid remote comparison');
      if (data.comparison_base != null && (data.scope !== 'line' || data.side !== 'old' || data.comparison_ref !== undefined
        || typeof data.comparison_base !== 'string' || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(data.comparison_base))) throw new DomainError('Invalid comparison base');
      const taskBase = origin === 'task' && data.side === 'old'
        ? (queries.taskBaseSelectTasks(originId) as { base_commit: string | null } | undefined)?.base_commit : null;
      const comparison_base = data.comparison_ref && data.side === 'old' ? await remoteMergeBase(root, data.comparison_ref, info?.head ?? 'HEAD') : data.comparison_base ?? taskBase ?? null;
      const code_snippet = await snippet(root, info, comparison_base ? { ...data, comparison_base } : data);
      await ensureSame(root, info);
      const created = records.transaction(() => {
        const review = agentRound ? reviewFor(projectId, agentRound.reviewId) : openCurrent(projectId, info) ?? createCurrent(projectId, info, origin, originId);
        const item = store.createItem({ ...data, review_id: review.id, round_id: agentRound?.roundId ?? null, author, origin, origin_id: originId,
          task_key: origin === 'task' ? (queries.itemSelectTasks(originId) as { key: string }).key : null,
          status: 'draft', answer: null, outdated: false, carried_from_item_id: null, code_snippet, comparison_base });
        notify(review.id, item);
        return { review, item };
      });
      if (created.item.kind === 'fix') {
        let agentId = '', model = '';
        if (author === 'agent' && agentRound?.sessionId) {
          try {
            const session = sessionFor(agentRound.sessionId);
            agentId = session.agent_id;
            model = session.model;
          } catch { /* session may be unavailable after cleanup */ }
        }
        captureHook(() => moduleDependencies.feedback?.onCodeReviewItem({
          projectId,
          taskId: reviewTaskId(created.item.origin, created.item.origin_id),
          stage: 'review',
          source: author === 'agent' ? 'agent_reviewer' : 'developer',
          originRef: `code_review_item:${created.item.id}`,
          agentId,
          model,
          text: created.item.text,
          context: codeReviewContext(created.item),
        }));
      }
      return created;
    });
  }
  function itemFor(reviewId: string, itemId: string) {
    const item = store.getItem(itemId);
    if (!item || item.review_id !== reviewId) throw new DomainError('Item not found', 404);
    return item;
  }
  function notifyItemRejected(item: Pick<CodeReviewItem, 'id' | 'external_source'>): void {
    captureHook(() => moduleDependencies.feedback?.onCodeReviewItemRejected(`code_review_item:${item.id}`));
    if (item.external_source === 'gitlab') {
      captureHook(() => moduleDependencies.feedback?.onCodeReviewItemRejected(`gitlab_thread:${item.id}`));
    }
  }
  async function updateDraft(projectId: string, reviewId: string, itemId: string, patch: UpdateCodeReviewItem) {
    return exclusive(projectId, async () => {
      const review = reviewFor(projectId, reviewId);
      const { root, info } = await context(projectId);
      editable(review, info);
      const item = itemFor(reviewId, itemId);
      if (item.status !== 'draft') throw new DomainError('Only drafts can be edited', 409);
      const allowed = ['scope', 'file', 'line_start', 'line_end', 'side', 'kind', 'text', 'refs'];
      if (!patch || Object.keys(patch).some(key => !allowed.includes(key))) throw new DomainError('Invalid draft update');
      const data = validateDraft(root, info, { ...item, ...patch });
      const locationChanged = ['scope', 'file', 'line_start', 'line_end', 'side'].some(key => key in patch);
      const code_snippet = locationChanged ? await snippet(root, info, data) : item.code_snippet;
      await ensureSame(root, info);
      const updated = store.updateItem(itemId, { ...patch, file: data.file, code_snippet, outdated: locationChanged ? false : item.outdated });
      if (updated) {
        if (updated.kind === 'fix') {
          let agentId = '', model = '';
          if (updated.author === 'agent' && updated.round_id) {
            const sessionId = store.getRound(updated.round_id)?.session_id;
            if (sessionId) {
              try {
                const session = sessionFor(sessionId);
                agentId = session.agent_id;
                model = session.model;
              } catch { /* session may be unavailable after cleanup */ }
            }
          }
          captureHook(() => moduleDependencies.feedback?.onCodeReviewItem({
            projectId,
            taskId: reviewTaskId(updated.origin, updated.origin_id),
            stage: 'review',
            source: updated.author === 'agent' ? 'agent_reviewer' : 'developer',
            originRef: `code_review_item:${updated.id}`,
            agentId,
            model,
            text: updated.text,
            context: codeReviewContext(updated),
          }));
        } else {
          captureHook(() => moduleDependencies.feedback?.onCodeReviewItemRejected(`code_review_item:${updated.id}`));
        }
      }
      return updated;
    });
  }
  async function removeItem(projectId: string, reviewId: string, itemId: string) {
    return exclusive(projectId, async () => {
      const { info } = await context(projectId);
      editable(reviewFor(projectId, reviewId), info);
      const item = itemFor(reviewId, itemId);
      const removed = store.deleteItem(itemId);
      if (removed) notifyItemRejected(item);
      return removed;
    });
  }
  async function makeGeneral(projectId: string, reviewId: string, itemId: string) {
    return exclusive(projectId, async () => {
      const { info } = await context(projectId);
      editable(reviewFor(projectId, reviewId), info);
      const item = itemFor(reviewId, itemId);
      if (!item.outdated) throw new DomainError('Item is not outdated', 409);
      return store.updateItem(itemId, { scope: 'general', file: null, line_start: null, line_end: null, outdated: false });
    });
  }
  function activeSessions(reviewId: string) {
    if (!queries.activeSessionsSelectSqliteMaster()) return [];
    return store.listRounds(reviewId).flatMap(round => round.session_id
      ? queries.findActiveSession(round.session_id)
      : []) as { id: string; status: string }[];
  }
  /**
   * Threads the agent left without a reply once its turn is over (stopped, crashed, restarted or just
   * skipped): each goes back to where it was before the round, so the developer can send it again.
   */
  function releaseUnanswered(reviewId: string) {
    if (activeSessions(reviewId).length) return false;
    const stuck = store.listItems(reviewId).filter(item => item.status === 'sent' && !item.closed);
    if (!stuck.length) return false;
    records.transaction(() => {
      for (const item of stuck) {
        queries.releaseDeveloperMessagesForRound(item.id, item.round_id);
        const lastAgent = store.listMessages(reviewId, item.id).filter(m => m.author === 'agent').pop();
        const reviewerRound = item.round_id && store.getRound(item.round_id)?.session_id;
        const reviewer = reviewerRound && (queries.rowSelectAgentSessions(reviewerRound) as { role: string } | undefined)?.role === 'task-reviewer';
        store.updateItem(item.id, lastAgent ? { status: REPLY_STATUS[lastAgent.kind] ?? 'answered' } : { status: 'draft', round_id: reviewer ? item.round_id : null });
      }
    });
    return true;
  }
  /** «Остановить»: interrupts the agent's turn; one that does not stop in a few seconds is shut down. */
  async function stop(projectId: string, reviewId: string) {
    reviewFor(projectId, reviewId);
    cancelAutoFix(reviewId);
    const host = dependencies.cancelSession && dependencies.closeSession ? null : await import('../../agents');
    const cancel = dependencies.cancelSession ?? host!.cancelSession;
    const close = dependencies.closeSession ?? host!.closeSession;
    for (const round of store.listRounds(reviewId)) if (round.session_id) cancelReviewerQueue(round.session_id);
    const sessions = await stopReviewTurns(() => activeSessions(reviewId), cancel, async id => {
      await close(id).catch(() => undefined);
      queries.stopUpdateAgentSessions(id);
    });
    return exclusive(projectId, async () => {
      if (releaseUnanswered(reviewId)) notify(reviewId);
      return { stopped: sessions.length };
    });
  }
  function sessionFor(id: string): AgentSession {
    const row = queries.rowSelectAgentSessions(id) as
      (Omit<AgentSession, 'metadata' | 'step_ids'> & { metadata: string; step_ids: string }) | undefined;
    if (!row) throw new DomainError('Session not found', 404);
    return { ...row, metadata: JSON.parse(row.metadata), step_ids: JSON.parse(row.step_ids) };
  }
  function boundReview(session: AgentSession) {
    if (!['code-fixer', 'task-chat', 'errand', 'task-reviewer'].includes(session.role)) throw new DomainError('Code review role required', 403);
    const row = queries.rowSelectCodeReviewRound(session.id) as { review_id: string } | undefined;
    if (!row) throw new DomainError('Chat is not bound to a review', 403);
    return reviewFor(session.project_id!, row.review_id);
  }
  function waitingItems(reviewId: string) {
    const queued = new Set(store.listMessages(reviewId).filter(message => message.author === 'developer' && !message.sent).map(message => message.item_id));
    return store.listItems(reviewId).filter(item => waiting(item) && !queued.has(item.id));
  }
  function notify(reviewId: string, item?: CodeReviewItem) {
    const review = store.getReview(reviewId)!;
    const items = store.listItems(reviewId);
    broadcast({ type: 'code_review_updated', projectId: review.project_id, reviewId, item,
      attention: waitingItems(reviewId).length, unresolved: items.filter(unresolved).length });
    if (item?.status === 'needs_decision' && !item.closed) broadcast({ type: 'code_review_needs_decision',
      projectId: review.project_id, reviewId, itemId: item.id, reason: item.answer });
  }
  function attention(projectId: string) {
    project(projectId);
    return store.listOpenReviewsInReadyCheckouts(projectId).flatMap(review => {
      const items = waitingItems(review.id);
      return items.length ? [{ project_id: projectId, review_id: review.id, origin: review.origin,
        origin_id: review.origin_id, count: items.length, items }] : [];
    });
  }
  async function sendRound(projectId: string, reviewId: string, sessionId: string, note = '', itemIds?: string[], options?: { cancelled?: () => boolean }) {
    const aborted = () => options?.cancelled?.() === true;
    const abortIfCancelled = () => {
      if (aborted()) throw new DomainError('Отправка раунда остановлена', 409);
    };
    return exclusive(projectId, async () => {
      abortIfCancelled();
      const { root, info } = await context(projectId);
      abortIfCancelled();
      const review = reviewFor(projectId, reviewId);
      editable(review, info);
      let session = sessionFor(sessionId);
      const reviewer = session.role === 'task-reviewer';
      const blocked = () => activeSessions(reviewId).some(active => !reviewer || active.id === sessionId || sessionFor(active.id).role !== 'task-reviewer');
      if (blocked()) throw new DomainError('Agent is working', 409);
      if (!['code-fixer', 'task-chat', 'errand', 'task-reviewer'].includes(session.role) || session.project_id !== projectId)
        throw new DomainError('Choose a code fixer chat in this project', 403);
      if (reviewer && (!itemIds?.length || boundReview(session).id !== review.id || itemIds.some(id => {
        const item = store.getItem(id);
        const original = session.metadata.task_review_items;
        return item?.kind !== 'question' || item.author !== 'agent' || item.review_id !== review.id ||
          !(Array.isArray(original) && original.includes(id) || item.round_id && store.getRound(item.round_id)?.session_id === sessionId);
      }))) throw new DomainError('Discussion belongs to another reviewer', 403);
      if (['task-chat', 'errand'].includes(session.role) && (!session.task_id || !itemIds?.length
        || itemIds.some(id => store.getItem(id)?.origin_id !== session.task_id)))
        throw new DomainError('Chat belongs to another task', 403);
      if (session.role === 'code-fixer' && queries.sendRoundSelectCodeReviewRound(sessionId, reviewId))
        throw new DomainError('Chat belongs to another review', 409);
      if (!(reviewer && session.task_id) && (session.metadata.workspace_id ?? null) !== (workspaceId ?? null)) {
        throw new DomainError('Choose a fixer chat for this workspace', 409);
      }
      if (session.status === 'starting') {
        await (dependencies.startSession ?? (await import('../../agents')).runAgentWork)(sessionId);
        abortIfCancelled();
        session = sessionFor(sessionId);
      }
      if (!['ready', 'complete', 'error'].includes(session.status)) throw new DomainError('Agent is working', 409);
      const sent = await captureRound(records, review, session, root, async () => {
        abortIfCancelled();
        await ensureSame(root, info);
        if (blocked() || !['ready', 'complete', 'error'].includes(sessionFor(sessionId).status))
          throw new DomainError('Agent is working', 409);
      }, itemIds);
      const rollback = () => {
        if (['task-chat', 'errand'].includes(session.role)) updateSession(sessionId, { metadata: { ...session.metadata, work_fix_pending: false } });
        records.transaction(() => {
          // Restore each item and put its replies back in the queue.
          store.unsendRound(sent.round.id);
          for (const item of sent.previous) store.updateItem(item.id, { status: item.status, round_id: item.round_id, closed: item.closed });
          store.deleteRound(sent.round.id);
        });
        notify(reviewId);
      };
      if (aborted()) {
        rollback();
        throw new DomainError('Отправка раунда остановлена', 409);
      }
      // Name a new chat after the review instead of the round announcement.
      queries.renameUntitledSession(`Доработка · ревью #${review.number}`, sessionId);
      if (['task-chat', 'errand'].includes(session.role)) updateSession(sessionId, { metadata: { ...session.metadata, work_fix_pending: true } });
      const deliver = dependencies.sendPrompt ?? runAgentWork;
      await sendReviewBatch(sessionId,
        note.trim() ? `${sent.text}\n\nDeveloper comment: ${note.trim().slice(0, 4000)}` : sent.text,
        rollback,
        options?.cancelled
          ? async (id, content) => { abortIfCancelled(); await deliver(id, content); }
          : dependencies.sendPrompt);
      notify(reviewId);
      return { round: sent.round, items: sent.items };
    });
  }
  /** What get_review gives the code fixer: the rules, the threads waiting for it, and the rest of the review as context. */
  async function getAgentReview(session: AgentSession) {
    const review = boundReview(session);
    const rounds = store.listRounds(review.id);
    const mine = new Set(rounds.filter(round => round.session_id === session.id).map(round => round.id));
    const roundOf = new Map(rounds.map(round => [round.id, round.n]));
    const messages = store.listMessages(review.id).filter(m => m.sent);
    const brief = (item: CodeReviewItem) => ({
      id: item.id, round: item.round_id ? roundOf.get(item.round_id) : null,
      kind: item.kind, scope: item.scope, file: item.file, line_start: item.line_start, line_end: item.line_end,
      side: item.side, text: item.text, refs: item.refs, code_snippet: item.code_snippet, status: item.status,
      closed: item.closed, outdated: item.outdated,
      ...(item.external_source === 'gitlab' ? {
        external_source: item.external_source,
        external_discussion_id: item.external_discussion_id,
        external_mr_iid: item.external_mr_iid,
        external_mr_url: item.external_mr_url,
        external_path: item.external_path,
        external_line: item.external_line,
        external_resolved: item.external_resolved,
        external_notes: item.external_notes,
        external_reply_draft: item.external_reply_draft,
        external: {
          source: 'gitlab', discussion_id: item.external_discussion_id,
          mr_iid: item.external_mr_iid, mr_url: item.external_mr_url,
          path: item.external_path, line: item.external_line,
          resolved: item.external_resolved, notes: item.external_notes,
          reply_draft: item.external_reply_draft,
        },
      } : {}),
      thread: messages.filter(m => m.item_id === item.id).map(m => ({ author: m.author, kind: m.kind, text: m.text,
        ...(m.options.length ? { options: m.options } : {}), ...(m.choice !== null ? { choice: m.choice } : {}),
        ...(m.files.length ? { files: m.files } : {}) })) });
    const sent = store.listItems(review.id).filter(item => item.round_id);
    const isAssigned = (item: CodeReviewItem) => mine.has(item.round_id!) && item.status === 'sent' && !item.closed;
    const assigned = sent.filter(isAssigned);
    const protocol = session.role === 'task-reviewer'
      ? ['Discuss the assigned findings with the developer. Use reply_review_item to answer in each thread. Read files only and keep the code unchanged.']
      : CODE_FIXER_PROTOCOL;
    const hasGitLab = assigned.some(item => item.external_source === 'gitlab');
    const mrReplyInstruction = hasGitLab
      ? resolveMrReplyInstruction(session.project_id!).trim()
      : '';
    return reviewBrief([
      ...protocol,
      ...(hasGitLab ? [
        'For GitLab items, assess or discuss the remark without editing code unless this round includes an implement message from the developer in that item. State your recommendation explicitly. Use answer when recommending a fix, disagree when recommending that the requested change be left unapplied, and answer for questions that only need an explanation.',
      ] : []),
      ...(mrReplyInstruction ? ['Apply the following instruction only when drafting external_reply for an assigned item with external_source=gitlab:\n' + mrReplyInstruction] : []),
    ], null, {
      review: { id: review.id, number: review.number, branch: review.branch },
      assigned: assigned.map(brief),
      history: sent.filter(item => !isAssigned(item)).map(brief) });
  }
  /** An item handed to this chat in its latest round. */
  function assignedItem(session: AgentSession, itemId: string) {
    const review = boundReview(session);
    const item = itemFor(review.id, itemId);
    const round = item.round_id ? store.getRound(item.round_id) : null;
    if (!round || round.session_id !== session.id) throw new DomainError('Item belongs to another chat', 403);
    notify(review.id, item);
        return { review, item };
  }
  /** start_review_item: the item the agent works on now, so its permission requests show in that card. */
  function focusItem(session: AgentSession, itemId: string) {
    const { item } = assignedItem(session, itemId);
    if (item.status !== 'sent' || item.closed) throw new DomainError('Item is not waiting for you', 409);
    return { id: item.id, text: item.text };
  }
  const REPLY_STATUS: Record<string, CodeReviewItem['status']> = { change: 'done', answer: 'answered', options: 'answered', questions: 'answered', disagree: 'needs_decision' };
  /** reply_review_item: the agent's message in the item's thread; the thread then waits for the developer. */
  async function replyItem(session: AgentSession, itemId: string, input: { kind?: unknown; text?: unknown; options?: unknown; files?: unknown; external_reply?: unknown }) {
    if (session.role === 'task-reviewer' && input.kind === 'change') throw new DomainError('Reviewers can only discuss findings', 403);
    return exclusive(session.project_id!, async () => {
      const { review, item } = assignedItem(session, itemId);
      const { info } = await context(session.project_id!);
      editable(review, info);
      const { kind, text } = parseReply(input);
      if (item.status !== 'sent') throw new DomainError('Item is not waiting for you', 409);
      const options = Array.isArray(input.options) ? input.options.flatMap(option => {
        const value = option as { label?: unknown; recommended?: unknown };
        return typeof value?.label === 'string' && value.label.trim() ? [{ label: value.label.trim(), ...(value.recommended === true ? { recommended: true } : {}) }] : [];
      }) : [];
      if (kind === 'options' && options.length > 0 && options.length < 2) throw new DomainError('options needs at least two options');
      const files = Array.isArray(input.files) ? input.files.filter((file): file is string => typeof file === 'string' && !!file.trim()) : [];
      let externalReply: string | null | undefined;
      if (input.external_reply !== undefined) {
        if (typeof input.external_reply !== 'string') throw new DomainError('Invalid external_reply');
        if (input.external_reply.length > 100000) throw new DomainError('external_reply is too long');
        externalReply = input.external_reply.trim() || null;
      }
      // A question changes code only after the developer has replied in its thread; the agent reads their request.
      if (kind === 'change' && item.external_source === 'gitlab' && !store.listMessages(review.id, item.id)
        .some(m => m.author === 'developer' && m.sent && m.round_id === item.round_id && m.kind === 'implement'))
        throw new DomainError('A GitLab remark needs an explicit implementation request in this round', 409);
      if (kind === 'change' && item.kind === 'question' && !store.listMessages(review.id, item.id).some(m => m.author === 'developer' && m.sent))
        throw new DomainError('Do not change code for a question until the developer asks for it in the thread; answer it or offer options', 409);
      const updated = records.transaction(() => {
        store.createMessage({ item_id: item.id, author: 'agent', kind: kind as CodeReviewMessageKind, text, options, files, round_id: item.round_id, sent: true });
        return store.updateItem(item.id, { status: REPLY_STATUS[kind], answer: text, closed: item.closed,
          ...(item.external_source === 'gitlab' && externalReply !== undefined ? { external_reply_draft: externalReply } : {}) })!;
      });
      notify(review.id, updated);
      return updated;
    });
  }
  /** A developer reply queued in an item's thread until the next batch; writing to a closed thread reopens it. */
  async function addMessage(projectId: string, reviewId: string, itemId: string, input: { kind?: unknown; text?: unknown; choice?: unknown }) {
    return exclusive(projectId, async () => {
      const { info } = await context(projectId);
      editable(reviewFor(projectId, reviewId), info);
      const item = itemFor(reviewId, itemId);
      // The developer's own draft is edited; a draft of the review agent can be talked over before it is sent.
      const discussed = item.status === 'draft' && item.author === 'agent' && !item.outdated;
      if (item.status === 'draft' && !discussed) throw new DomainError('Edit the draft instead', 409);
      const kind = input.kind === 'implement' && !discussed ? 'implement' : 'text';
      const text = typeof input.text === 'string' ? input.text.trim().slice(0, 8000) : '';
      if (!text) throw new DomainError('Message text required');
      const choice = Number.isInteger(input.choice) ? Number(input.choice) : null;
      const message = records.transaction(() => {
        const created = store.createMessage({ item_id: item.id, author: 'developer', kind, text, choice });
        if (kind === 'implement' && item.kind === 'question') store.updateItem(item.id, { kind: 'fix' });
        // A discussed remark is a question to the agent: it answers instead of changing the code.
        if (discussed && item.kind !== 'question') store.updateItem(item.id, { kind: 'question' });
        if (item.closed) store.updateItem(item.id, { closed: false, ...(item.status === 'rejected' ? { status: 'needs_decision' as const } : {}) });
        return { ...created, item: store.getItem(item.id)! };
      });
      if (kind === 'implement' && message.item.external_source === 'gitlab') {
        captureHook(() => moduleDependencies.feedback?.onGitLabConfirmed({
          projectId,
          taskId: reviewTaskId(message.item.origin, message.item.origin_id),
          stage: 'review',
          source: 'gitlab',
          originRef: `gitlab_thread:${message.item.id}`,
          text: gitlabThreadText(message.item),
          context: gitlabThreadContext(message.item),
        }));
      }
      notify(reviewId);
      return message;
    });
  }
  async function removeMessage(projectId: string, reviewId: string, itemId: string, messageId: string) {
    return exclusive(projectId, async () => {
      const { info } = await context(projectId);
      editable(reviewFor(projectId, reviewId), info);
      itemFor(reviewId, itemId);
      const message = store.getMessage(messageId);
      if (!message || message.item_id !== itemId) throw new DomainError('Message not found', 404);
      if (message.author !== 'developer' || message.sent) throw new DomainError('Only unsent replies can be removed', 409);
      store.deleteMessage(messageId);
      notify(reviewId);
    });
  }
  /**
   * The developer's verdict on a thread: accept (a change), answered (a reply is enough), reject
   * (agree with the agent / drop the item), reopen. Closing preserves queued replies as history; they are not dispatched while closed.
   */
  async function closeItem(projectId: string, reviewId: string, itemId: string, resolution: string) {
    return exclusive(projectId, async () => {
      const { info } = await context(projectId);
      editable(reviewFor(projectId, reviewId), info);
      const item = itemFor(reviewId, itemId);
      if (!['accept', 'answered', 'reject', 'reopen'].includes(resolution)) throw new DomainError('Invalid resolution');
      const updated = store.updateItem(itemId, resolution === 'reopen' ? { closed: false }
        : { closed: true, ...(resolution === 'reject' || item.status === 'draft' ? { status: 'rejected' as const } : {}) })!;
      if (resolution === 'reject') notifyItemRejected(updated);
      notify(reviewId, updated);
      return updated;
    });
  }
  /** Resolve linked GitLab discussions when a review is finished without carrying them forward. */
  async function resolveFinishedExternal(projectId: string, review: CodeReview, mode: CloseMode): Promise<string[]> {
    if (mode === 'carry' || review.status === 'abandoned') return [];
    const targets = store.listItems(review.id).filter(item =>
      item.external_source === 'gitlab' && !!item.external_discussion_id && item.external_mr_iid != null);
    if (!targets.length) return [];
    const { host } = await resolveHost(projectId);
    const byMr = new Map<number, CodeReviewItem[]>();
    for (const item of targets) {
      const items = byMr.get(item.external_mr_iid!) ?? [];
      items.push(item);
      byMr.set(item.external_mr_iid!, items);
    }
    const resolved: string[] = [];
    for (const [iid, items] of byMr) {
      const discussions = await host.listDiscussions(iid);
      const known = new Map(discussions.map(discussion => [discussion.id, discussion]));
      for (const item of items) {
        const discussionId = item.external_discussion_id!;
        const discussion = known.get(discussionId);
        if (!discussion) continue;
        if (!toThread(discussion)?.resolved) await host.resolveDiscussion(iid, discussionId, true);
        resolved.push(item.id);
      }
    }
    return resolved;
  }
  async function finish(projectId: string, reviewId: string, mode: CloseMode = 'require_resolved') {
    return exclusive(projectId, async () => {
      if (!['require_resolved', 'carry', 'close'].includes(mode)) throw new DomainError('Invalid close mode');
      const { root, info } = await context(projectId);
      const review = reviewFor(projectId, reviewId);
      if (review.status === 'closed') throw new DomainError('Review already closed', 409);
      if (review.status !== 'abandoned') editable(review, info);
      if (activeSessions(reviewId).length) throw new DomainError('Agent is working', 409);
      releaseUnanswered(reviewId);
      const pending = store.listItems(reviewId).filter(unresolved);
      if (pending.length && mode === 'require_resolved') throw new DomainError('Unresolved review items', 409);
      if (mode === 'carry' && review.status === 'abandoned') throw new DomainError('Cannot carry from a missing branch', 409);
      await ensureSame(root, info);
      const resolvedExternal = await resolveFinishedExternal(projectId, review, mode);
      if (resolvedExternal.length) await ensureSame(root, info);
      const result = records.transaction(() => {
        // A deleted branch cannot be resolved: retain the last known review endpoint.
        const closed = store.updateReview(reviewId, { status: 'closed',
          head_end: review.status === 'abandoned' ? review.head_last || review.head_start : info?.head ?? noGitHead })!;
        for (const id of resolvedExternal) store.updateItem(id, { external_resolved: true });
        let next: CodeReview | null = null;
        if (mode === 'carry' && pending.length) {
          next = createCurrent(projectId, info, review.origin, review.origin_id);
          for (const item of pending) store.createItem({ ...item, review_id: next.id, round_id: null,
            author: 'developer', status: 'draft', answer: null, closed: false, carried_from_item_id: item.id });
        } else if (mode === 'close') {
          for (const item of pending) store.updateItem(item.id, { status: 'rejected', closed: true });
        }
        return { review: closed, next_review: next };
      });
      const sessions = [...new Set(store.listRounds(reviewId).map(round => round.session_id).filter((id): id is string => !!id))];
      if (queries.sessionTableSelectSqliteMaster()) {
        for (const id of sessions) {
          if (!queries.removeReviewSelectAgentSessions(id)) continue;
          await (dependencies.closeSession ?? (await import('../../agents')).closeSession)(id);
        }
      }
      return result;
    });
  }
  async function contentHash(root: string, file: string): Promise<string | null> {
    // Hash all regular files, including binary/large files, without loading them in memory.
    let full: string;
    try { full = codePath(root, file); } catch (error) {
      if (error instanceof DomainError) return null; // A replaced external symlink invalidates a prior mark.
      throw error;
    }
    const handle = await fs.open(full, 'r').catch(error => {
      if (error.code === 'ENOENT') return null;
      throw error;
    });
    if (!handle) return null;
    try {
      if (!(await handle.stat()).isFile()) throw new DomainError('Not a regular file');
      const digest = createHash('sha256');
      for await (const chunk of handle.createReadStream({ autoClose: false })) digest.update(chunk);
      return digest.digest('hex');
    } finally { await handle.close(); }
  }
  async function viewedFiles(root: string, reviewId: string) {
    return Promise.all(store.listFileViews(reviewId).map(async view => {
      const current_hash = (await contentHash(root, view.path)) ?? missingHash;
      if (current_hash !== view.content_hash && !view.invalidated)
        queries.viewedFilesUpdateCodeReviewFileView(reviewId, view.path);
      const changed = view.invalidated || current_hash !== view.content_hash;
      return { ...view, invalidated: changed, current_hash, viewed: !changed, changed_after_view: changed };
    }));
  }
  /** Hash of the file to remember; a deleted file (still in HEAD) is viewable too. */
  async function viewedHash(root: string, info: RepositoryInfo, rel: string) {
    const hash = await contentHash(root, rel);
    if (hash !== null) return hash;
    try { await oldFile(root, rel, info.head ?? 'HEAD'); } catch { throw new DomainError('File not found', 404); }
    return missingHash;
  }
  async function markViewed(projectId: string, reviewId: string, file: string, viewed: boolean) {
    return exclusive(projectId, async () => {
      const { root, info } = await context(projectId);
      editable(reviewFor(projectId, reviewId), info);
      if (!info) throw new DomainError('Viewed files require Git');
      const rel = filePath(root, file);
      if (!viewed) { store.deleteFileView(reviewId, rel); return null; }
      const content_hash = await viewedHash(root, info, rel);
      await ensureSame(root, info);
      return store.markFileViewed(reviewId, rel, content_hash);
    });
  }
  /** «Просмотрено» before any remark: the first mark opens the branch's review, like the first draft does. */
  async function markViewedCurrent(projectId: string, file: string, viewed: boolean, origin: 'project' | 'task' = 'project', originId = projectId) {
    return exclusive(projectId, async () => {
      const { root, info } = await context(projectId);
      if (!info) throw new DomainError('Viewed files require Git');
      checkOrigin(projectId, origin, originId);
      const rel = filePath(root, file);
      const existing = openCurrent(projectId, info);
      if (!viewed) {
        if (existing) store.deleteFileView(existing.id, rel);
        return { review: existing ?? null, view: null };
      }
      const content_hash = await viewedHash(root, info, rel);
      await ensureSame(root, info);
      return records.transaction(() => {
        const review = existing ?? createCurrent(projectId, info, origin, originId);
        return { review, view: store.markFileViewed(review.id, rel, content_hash) };
      });
    });
  }
  async function relocate(review: CodeReview, file: string, content: string | null, side: 'new' | 'old') {
    const lines = content?.replace(/\r\n/g, '\n').split('\n') ?? [];
    for (const item of store.listItems(review.id).filter(item => item.scope === 'line' && item.file === file && item.side === side && !(side === 'old' && item.comparison_base))) {
      const selected = item.code_snippet.replace(/\r\n/g, '\n').split('\n');
      const matchesAt = (at: number) => item.code_snippet.length > 0
        && selected.every((line, offset) => lines[at + offset] === line);
      const original = item.line_start! - 1;
      const found = matchesAt(original) ? original : lines.findIndex((_, at) => matchesAt(at));
      if (found < 0) {
        // Only a draft goes stale: once sent, the thread lives on and the agent changing those lines is the point.
        if (item.status === 'draft' && !item.outdated) store.updateItem(item.id, { outdated: true });
        else if (item.status !== 'draft' && (item.outdated || item.line_end! > lines.length)) {
          const end = Math.max(1, Math.min(item.line_end ?? original + 1, lines.length));
          store.updateItem(item.id, { line_start: Math.min(original + 1, end), line_end: end, outdated: false });
        }
      } else if (item.outdated || found !== original) {
        store.updateItem(item.id, { line_start: found + 1, line_end: found + selected.length, outdated: false });
      }
    }
  }
  async function openFile(projectId: string, reviewId: string, file: string, side: 'new' | 'old' = 'new') {
    return exclusive(projectId, async () => {
      if (side !== 'new' && side !== 'old') throw new DomainError('Invalid side');
      const { root, info } = await context(projectId);
      const review = reviewFor(projectId, reviewId);
      const rel = filePath(root, file);
      // Historical/paused reviews retain their saved anchors and are never rewritten.
      if (review.status === 'open' && matches(review, info)) {
        let content: string | null = null;
        try { content = side === 'old' ? await oldFile(root, rel, info?.head ?? 'HEAD')
          : (await readCodeFile(root, rel)).content ?? null; }
        catch (error) {
          if (!(error instanceof DomainError && error.status === 404) && !(side === 'old' && (error as { code?: number }).code)) throw error;
        }
        await ensureSame(root, info);
        await relocate(review, rel, content, side);
        await viewedFiles(root, reviewId);
      }
      return store.listItems(reviewId).filter(item => item.file === rel && item.side === side);
    });
  }
  async function detail(projectId: string, reviewId: string) {
    const review = reviewFor(projectId, reviewId);
    const rounds = store.listRounds(reviewId);
    const chats = rounds.map(round => {
      const exists = queries.existsSelectSqliteMaster();
      const events = exists && round.session_id
        ? (queries.eventsSelectAgentSessionEvents(round.session_id) as { seq: number; type: string; payload: string; created_at: string }[]).map(event => ({ ...event, payload: JSON.parse(event.payload) }))
        : [];
      return { session_id: round.session_id, events };
    });
    const info = await repository(project(projectId).repo_path);
    return { review, read_only: review.status !== 'open' || !matches(review, info),
      items: store.listItems(reviewId), messages: store.listMessages(reviewId), rounds, chats, file_views: store.listFileViews(reviewId) };
  }
  async function current(projectId: string) {
    return exclusive(projectId, async () => {
      const { root, info } = await context(projectId);
      const review = openCurrent(projectId, info);
      const other = store.listOpenReviewsInReadyCheckouts(projectId).filter(row => row.id !== review?.id);
      const other_reviews = other.filter(row => row.workspace_id === (workspaceId ?? null));
      const running_other_reviews = other.filter(row => activeSessions(row.id).length > 0);
      if (review && releaseUnanswered(review.id)) notify(review.id);
      const items = review ? store.listItems(review.id) : [];
      const commits = review?.head_start && info?.head
        ? await reviewCommitCount(root, review.head_start, info.head).catch(() => null) : null;
      return { repository: info, review, auto_fix: review ? getAutoFixState(review.id) : null, items, messages: review ? store.listMessages(review.id) : [], rounds: review ? store.listRounds(review.id) : [],
        summary: review ? { head_start: review.head_start, head_current: info?.head ?? null, commits,
          rounds: store.listRounds(review.id).length, items: items.length, unresolved: items.filter(unresolved).length } : null,
        file_views: review && info ? await viewedFiles(root, review.id) : [], other_reviews, running_other_reviews,
        agent_working: review ? activeSessions(review.id).length > 0 : false,
        attention: review ? waitingItems(review.id).length : 0,
        head_changed: !!review && review.head_start !== (info?.head ?? noGitHead) };
    });
  }
  async function history(projectId: string) {
    return exclusive(projectId, async () => {
      const { root, info } = await context(projectId);
      return Promise.all(store.listReviews(projectId).map(async review => {
        const items = store.listItems(review.id);
        const end = review.head_end || review.head_last;
        const commits = review.head_start && end ? await reviewCommitCount(root, review.head_start, end).catch(() => null) : null;
        return { ...review, read_only: review.status !== 'open' || !matches(review, info), commits,
          rounds: store.listRounds(review.id).length, items: items.length,
          resolved: items.filter(item => !unresolved(item)).length, unresolved: items.filter(unresolved).length };
      }));
    });
  }
  async function reviewEnd(root: string, info: RepositoryInfo | null, review: CodeReview) {
    if (!review.head_start) throw new DomainError('Review has no Git base');
    const end = review.status === 'closed' || review.status === 'abandoned' ? review.head_end
      : matches(review, info) ? info?.head
      : review.workspace_id !== (workspaceId ?? null) ? review.head_last || review.head_start
      : review.branch ? await localBranchHead(root, review.branch) : review.head_commit;
    if (!end) throw new DomainError('Review endpoint unavailable', 409);
    return end;
  }
  async function reviewDiff(projectId: string, reviewId: string, file: string) {
    const { root, info } = await context(projectId);
    const review = reviewFor(projectId, reviewId);
    return diffFile(root, filePath(root, file), { base: review.head_start, end: await reviewEnd(root, info, review) });
  }
  /**
   * Files of a comparison base other than HEAD, as two endpoints the per-file diff accepts:
   * «review» is everything that entered the review (head_start → its end), «agent» is the worktree now
   * against the snapshot of a round (the last one by default), i.e. what the agent changed after it.
   */
  async function remoteComparison(projectId: string, ref: string) {
    return exclusive(projectId, async () => {
      const { root, info } = await context(projectId);
      if (!info?.head || !ref.startsWith('origin/')) throw new DomainError('Choose an origin branch');
      const base = await remoteMergeBase(root, ref, info.head), end = info.head;
      const result = { base, end, ...await treeChanges(root, base, end) };
      await ensureSame(root, info);
      return result;
    });
  }
  async function baseChanges(projectId: string, reviewId: string, base: 'review' | 'agent', roundId?: string) {
    return exclusive(projectId, async () => {
      const { root, info } = await context(projectId);
      const review = reviewFor(projectId, reviewId);
      if (base === 'review') {
        const end = await reviewEnd(root, info, review);
        return { base: review.head_start, end, ...await treeChanges(root, review.head_start, end) };
      }
      if (base !== 'agent') throw new DomainError('Invalid base');
      editable(review, info);
      const rounds = store.listRounds(reviewId).filter(round => round.snapshot_tree);
      const round = roundId ? rounds.find(candidate => candidate.id === roundId) : rounds[rounds.length - 1];
      if (!round) throw new DomainError('Round not found', 404);
      const end = await snapshot(root);
      if (!end) throw new DomainError('Review has no Git base');
      await ensureSame(root, info);
      return { base: round.snapshot_tree, end, ...await treeChanges(root, round.snapshot_tree, end) };
    });
  }
  async function removeReview(projectId: string, reviewId: string) {
    return exclusive(projectId, async () => {
      reviewFor(projectId, reviewId); // Explicit review deletion is allowed from history, including other branches.
      const sessions = [...new Set(store.listRounds(reviewId).map(round => round.session_id).filter((id): id is string => !!id))];
      const owned = sessions.filter(id => !queries.ownedSelectCodeReviewRound(id, reviewId));
      const sessionTable = queries.sessionTableSelectSqliteMaster();
      for (const id of owned) {
        if (sessionTable && queries.removeReviewSelectAgentSessions(id)) {
          if (dependencies.closeSession) await dependencies.closeSession(id);
          else await (await import('../../agents')).closeSession(id);
        }
      }
      return records.transaction(() => {
        store.deleteReview(reviewId);
        if (sessionTable) for (const id of owned) queries.removeReviewDeleteAgentSessions(id);
        return true;
      });
    });
  }
  async function startAgentRound(projectId: string, taskId: string | undefined, sessionId: string,
    captured?: { info: RepositoryInfo; tree: string }, expectedReviewId?: string) {
    return exclusive(projectId, async () => {
      const { root, info } = await context(projectId);
      checkOrigin(projectId, taskId ? 'task' : 'project', taskId ?? projectId);
      if (captured && JSON.stringify(captured.info) !== JSON.stringify(info)) throw new DomainError('Repository changed; restart the review', 409);
      const existing = openCurrent(projectId, info);
      if (expectedReviewId && existing?.id !== expectedReviewId) throw new DomainError('Область ревью изменилась', 409);
      if (existing && activeSessions(existing.id).length) throw new DomainError('Ревью уже выполняется', 409);
      const tree = captured?.tree ?? await snapshot(root);
      await ensureSame(root, info);
      const round = records.transaction(() => {
        const review = existing ?? createCurrent(projectId, info, taskId ? 'task' : 'project', taskId ?? projectId);
        return store.createRound({ review_id: review.id, session_id: sessionId, snapshot_tree: tree ?? '' });
      });
      notify(round.review_id);
      return round;
    });
  }
  async function addAgentDraft(projectId: string, taskId: string | undefined, input: Draft, agentRound?: AgentRound) {
    // Attach to current worktree lines, including committed changes.
    let data = { ...input, side: 'new' as const, comparison_ref: undefined, comparison_base: undefined };
    const root = project(projectId).repo_path;
    if (data.scope === 'line') {
      const file = await readCodeFile(root, filePath(root, data.file!)).catch(() => null);
      const lines = file?.content?.replace(/\r\n/g, '\n').split('\n');
      if (!lines || !Number.isSafeInteger(data.line_start) || data.line_start! < 1
        || !Number.isSafeInteger(data.line_end ?? data.line_start)
        || (data.line_end ?? data.line_start!) < data.line_start!
        || (data.line_end ?? data.line_start!) > lines.length
        || !lines.slice(data.line_start! - 1, data.line_end ?? data.line_start!).join('\n')) {
        data = { ...data, scope: 'file', line_start: undefined, line_end: undefined };
      }
    }
    return addDraft(projectId, data, taskId ? 'task' : 'project', taskId ?? projectId, 'agent', agentRound);
  }
  /** Pull open colleague discussions of the current branch's MR into the current review as regular cards. */
  async function importExternal(projectId: string) {
    return exclusive(projectId, async () => {
      const { root, info } = await context(projectId);
      const branch = info?.branch ?? null;
      if (!branch) throw new DomainError('Выберите локальную рабочую ветку');
      const { host } = await resolveHost(projectId);
      const mr = await host.findMergeRequestForBranch(branch);
      if (!mr) {
        const review = openCurrent(projectId, info);
        return { mr: null, review, stats: { added: 0, updated: 0, closed: 0 }, added: 0, updated: 0, closed: 0 };
      }
      const [discussions, me] = await Promise.all([
        host.listDiscussions(mr.iid),
        host.currentUser().then(user => user.id, () => undefined),
      ]);
      const threads = discussions.map(discussion => toThread(discussion, me)).filter((thread): thread is ExternalThread => !!thread);
      const existingReview = openCurrent(projectId, info);
      const existingItems = existingReview ? store.listItems(existingReview.id) : [];
      const externalItems = new Map(existingItems
        .filter(item => item.external_source === 'gitlab' && !!item.external_discussion_id)
        .map(item => [item.external_discussion_id!, item]));
      const additions: { thread: ExternalThread; binding: Awaited<ReturnType<typeof bindExternalThread>>; text: string }[] = [];
      for (const thread of threads) {
        if (externalItems.has(thread.id) || !shouldImportThread(thread)) continue;
        additions.push({ thread, binding: await bindExternalThread(root, info, thread), text: externalThreadText(thread) });
      }
      if (!existingReview && !additions.length)
        return { mr: { iid: mr.iid, title: mr.title, url: mr.web_url, state: mr.state }, review: null,
          stats: { added: 0, updated: 0, closed: 0 }, added: 0, updated: 0, closed: 0 };
      await ensureSame(root, info);
      const stats = { added: 0, updated: 0, closed: 0 };
      const addedCaptures: { item: CodeReviewItem; thread: ExternalThread; text: string }[] = [];
      const noteCaptures: { item: CodeReviewItem; note: ExternalNote }[] = [];
      const review = records.transaction(() => {
        const currentReview = existingReview ?? createCurrent(projectId, info, 'project', projectId);
        for (const { thread, binding, text } of additions) {
          const created = store.createItem({
            review_id: currentReview.id, author: 'developer', scope: binding.scope, file: binding.file,
            line_start: binding.line_start, line_end: binding.line_end, side: binding.side,
            kind: 'question', text, refs: [], code_snippet: binding.code_snippet,
            status: 'draft', answer: null, outdated: false, closed: false,
            origin: currentReview.origin, origin_id: currentReview.origin_id,
            external_source: 'gitlab', external_discussion_id: thread.id,
            external_mr_iid: mr.iid, external_mr_url: mr.web_url,
            external_path: thread.path, external_line: thread.line,
            external_notes: thread.notes, external_resolved: thread.resolved, external_reply_draft: null,
          });
          addedCaptures.push({ item: created, thread, text });
          stats.added++;
        }
        for (const thread of threads) {
          const item = externalItems.get(thread.id);
          if (!item) continue;
          const patch: UpdateCodeReviewItem = {};
          let changed = false;
          const previousNotes = item.external_notes ?? [];
          if (!sameExternalNotes(previousNotes, thread.notes)) { patch.external_notes = thread.notes; changed = true; }
          if (item.external_resolved !== thread.resolved) { patch.external_resolved = thread.resolved; changed = true; }
          if (item.external_mr_iid !== mr.iid || item.external_mr_url !== mr.web_url
            || item.external_path !== thread.path || item.external_line !== thread.line) {
            patch.external_mr_iid = mr.iid; patch.external_mr_url = mr.web_url;
            patch.external_path = thread.path; patch.external_line = thread.line; changed = true;
          }
          const last = thread.notes.at(-1);
          const closes = thread.resolved || last?.mine === true;
          let newlyClosed = false;
          if (closes && !item.closed && !waiting(item)) { patch.closed = true; newlyClosed = true; changed = true; }
          const colleagueNotes = newExternalNotes(previousNotes, thread).filter(note => !note.mine);
          for (const note of colleagueNotes) noteCaptures.push({ item, note });
          if (!closes && colleagueNotes.length > 0 && last?.mine !== true) {
            store.createMessage({ item_id: item.id, author: 'developer', kind: 'text', text: externalColleagueText(colleagueNotes) });
            if (item.closed) {
              patch.closed = false;
              if (item.status === 'rejected') patch.status = 'answered';
            }
            changed = true;
          }
          if (changed) {
            store.updateItem(item.id, patch);
            stats.updated++;
            if (newlyClosed) stats.closed++;
          }
        }
        return currentReview;
      });
      const taskId = reviewTaskId(review.origin, review.origin_id);
      for (const { item, text } of addedCaptures) {
        captureHook(() => moduleDependencies.feedback?.onGitLabNote({
          projectId,
          taskId,
          stage: 'review',
          source: 'gitlab',
          originRef: `gitlab_thread:${item.id}`,
          text,
          context: gitlabThreadContext(item),
        }));
      }
      for (const { item, note } of noteCaptures) {
        captureHook(() => moduleDependencies.feedback?.onGitLabNote({
          projectId,
          taskId,
          stage: 'review',
          source: 'gitlab',
          originRef: `gitlab_note:${item.id}:${note.id}`,
          text: note.body,
          context: JSON.stringify({
            discussion_id: item.external_discussion_id,
            path: item.external_path,
            line: item.external_line,
            note: { id: note.id, author: note.author, body: note.body },
          }),
        }));
      }
      if (stats.added || stats.updated) notify(review.id);
      return { mr: { iid: mr.iid, title: mr.title, url: mr.web_url, state: mr.state }, review, stats,
        added: stats.added, updated: stats.updated, closed: stats.closed };
    });
  }
  /** Save the developer's draft reply to a GitLab discussion. */
  async function updateExternalReply(projectId: string, reviewId: string, itemId: string, draft: unknown) {
    return exclusive(projectId, async () => {
      const { info } = await context(projectId);
      editable(reviewFor(projectId, reviewId), info);
      const item = itemFor(reviewId, itemId);
      if (item.external_source !== 'gitlab') throw new DomainError('Not a GitLab review item', 409);
      if (!canReplyInGitLab(item)) throw new DomainError('Review item is closed', 409);
      if (draft !== null && typeof draft !== 'string') throw new DomainError('Invalid external reply draft');
      if (typeof draft === 'string' && draft.length > 100000) throw new DomainError('External reply draft is too long');
      return store.updateItem(itemId, { external_reply_draft: draft })!;
    });
  }
  /** Send one card's reply to GitLab without clearing a pending developer decision. */
  async function sendExternalReply(projectId: string, reviewId: string, itemId: string, input: { body?: unknown; resolve?: unknown; confirmed?: unknown }) {
    return exclusive(projectId, async () => {
      if (input?.confirmed !== true) throw new DomainError('Подтвердите отправку ответа в GitLab');
      const text = typeof input?.body === 'string' ? input.body : '';
      if (!text.trim() || text.length > 100000) throw new DomainError('Введите текст ответа');
      if (input.resolve !== undefined && typeof input.resolve !== 'boolean') throw new DomainError('Invalid resolve');
      const resolve = input.resolve === true;
      const { info } = await context(projectId);
      const review = reviewFor(projectId, reviewId);
      editable(review, info);
      const item = itemFor(reviewId, itemId);
      if (item.external_source !== 'gitlab' || !item.external_discussion_id) throw new DomainError('Not a GitLab review item', 409);
      if (!canReplyInGitLab(item)) throw new DomainError('Review item is closed', 409);
      const branch = info?.branch ?? null;
      if (!branch) throw new DomainError('Выберите локальную рабочую ветку');
      const { host } = await resolveHost(projectId);
      const mr = await host.findMergeRequestForBranch(branch);
      if (!mr) throw new IntegrationError('Для текущей ветки нет МР', 'not_found', 404);
      const discussionId = item.external_discussion_id;
      if (!(await host.listDiscussions(mr.iid)).some(discussion => discussion.id === discussionId))
        throw new DomainError('Обсуждение не найдено в МР текущей ветки. Подтяните замечания заново.', 404);
      const sent = await host.replyToDiscussion(mr.iid, discussionId, text);
      if (resolve) await host.resolveDiscussion(mr.iid, discussionId, true);
      let notes = appendSentNote(item.external_notes ?? [], sent, text);
      let resolved = resolve || item.external_resolved;
      try {
        const [fresh, me] = await Promise.all([
          host.listDiscussions(mr.iid),
          host.currentUser().then(user => user.id, () => undefined),
        ]);
        const thread = fresh.map(discussion => toThread(discussion, me))
          .find((candidate): candidate is ExternalThread => !!candidate && candidate.id === discussionId);
        if (thread) {
          notes = appendSentNote(thread.notes.map(note => sent && note.id === sent.id ? { ...note, mine: true } : note), sent, text);
          resolved = resolve || thread.resolved;
        }
      } catch { /* keep the reply we know was sent */ }
      const updated = store.updateItem(item.id, {
        closed: !waiting(item), status: item.status === 'draft' ? 'answered' : item.status,
        external_reply_draft: null, external_notes: notes, external_resolved: resolved,
      })!;
      notify(review.id, updated);
      return updated;
    });
  }
  /** Send several card replies to GitLab one by one, keeping successes visible on partial errors. */
  async function sendExternalReplies(projectId: string, reviewId: string, input: { items?: unknown; confirmed?: unknown }) {
    return exclusive(projectId, async () => {
      if (input?.confirmed !== true) throw new DomainError('Подтвердите отправку ответов в GitLab');
      if (!Array.isArray(input.items) || !input.items.length || input.items.length > 500) throw new DomainError('Invalid items');
      const { info } = await context(projectId);
      const review = reviewFor(projectId, reviewId);
      editable(review, info);
      const branch = info?.branch ?? null;
      if (!branch) throw new DomainError('Выберите локальную рабочую ветку');
      const { host } = await resolveHost(projectId);
      const mr = await host.findMergeRequestForBranch(branch);
      if (!mr) throw new IntegrationError('Для текущей ветки нет МР', 'not_found', 404);
      const initial = await host.listDiscussions(mr.iid).catch(() => null);
      const known = initial ? new Set(initial.map(discussion => discussion.id)) : null;
      const results: { item_id: string; ok: boolean; error: string | null; item: CodeReviewItem | null }[] = [];
      const successful: { index: number; itemId: string; discussionId: string; text: string; resolve: boolean; sent: HostNote | undefined }[] = [];
      for (const raw of input.items as unknown[]) {
        const entry = (raw && typeof raw === 'object' ? raw : {}) as Record<string, unknown>;
        const itemId = typeof entry.item_id === 'string' ? entry.item_id : '';
        const result = { item_id: itemId, ok: false, error: null as string | null, item: null as CodeReviewItem | null };
        try {
          if (!itemId) throw new DomainError('Invalid item_id');
          const text = typeof entry.body === 'string' ? entry.body : '';
          if (!text.trim() || text.length > 100000) throw new DomainError('Введите текст ответа');
          if (entry.resolve !== undefined && typeof entry.resolve !== 'boolean') throw new DomainError('Invalid resolve');
          const item = store.getItem(itemId);
          if (!item || item.review_id !== reviewId) throw new DomainError('Item not found', 404);
          if (item.external_source !== 'gitlab' || !item.external_discussion_id) throw new DomainError('Not a GitLab review item', 409);
          if (!canReplyInGitLab(item)) throw new DomainError('Review item is closed', 409);
          if (known && !known.has(item.external_discussion_id))
            throw new DomainError('Обсуждение не найдено в МР текущей ветки. Подтяните замечания заново.', 404);
          const sent = await host.replyToDiscussion(mr.iid, item.external_discussion_id, text);
          if (entry.resolve === true) await host.resolveDiscussion(mr.iid, item.external_discussion_id, true);
          const notes = appendSentNote(item.external_notes ?? [], sent, text);
          const updated = store.updateItem(item.id, {
            closed: !waiting(item), status: item.status === 'draft' ? 'answered' : item.status,
            external_reply_draft: null, external_notes: notes, external_resolved: entry.resolve === true || item.external_resolved,
          })!;
          result.ok = true;
          result.item = updated;
          successful.push({ index: results.length, itemId: item.id, discussionId: item.external_discussion_id, text, resolve: entry.resolve === true, sent });
        } catch (error) {
          result.error = error instanceof Error ? error.message : String(error);
        }
        results.push(result);
      }
      if (successful.length) {
        try {
          const [fresh, me] = await Promise.all([
            host.listDiscussions(mr.iid),
            host.currentUser().then(user => user.id, () => undefined),
          ]);
          const threads = new Map(fresh.map(discussion => toThread(discussion, me))
            .filter((thread): thread is ExternalThread => !!thread).map(thread => [thread.id, thread]));
          for (const success of successful) {
            const thread = threads.get(success.discussionId);
            if (!thread) continue;
            const item = store.getItem(success.itemId);
            if (!item) continue;
            const notes = appendSentNote(thread.notes.map(note => success.sent && note.id === success.sent.id ? { ...note, mine: true } : note), success.sent, success.text);
            const updated = store.updateItem(item.id, {
              external_notes: notes,
              external_resolved: success.resolve || thread.resolved,
            })!;
            results[success.index].item = updated;
          }
        } catch { /* sent replies are already recorded and closed */ }
        notify(reviewId);
      }
      return { results };
    });
  }
  return { startAgentRound, addAgentDraft, addDraft, updateDraft, removeItem, makeGeneral, finish, markViewed, openFile, current,
    history, detail, reviewDiff, remoteComparison, baseChanges, removeReview, markViewedCurrent, sendRound, stop, getAgentReview, focusItem, replyItem, addMessage, removeMessage, closeItem, attention,
    importExternal, updateExternalReply, sendExternalReply, sendExternalReplies };
}

let service: ReturnType<typeof createReviewService> | undefined;
export const reviews = (workspaceId?: string, taskId?: string) => workspaceId || taskId ? createReviewService(createCodeReviewRepository(), {}, workspaceId, taskId) : service ??= createReviewService();
