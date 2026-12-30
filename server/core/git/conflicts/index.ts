import { conflictRecords } from '../../../infrastructure/db/repositories/git/conflicts';
import { rootForWorkspace } from '../../workspaces';
import { getWorkspace } from '../../workspaces';
import { randomUUID } from 'node:crypto';
import fs from 'node:fs/promises';
import path from 'node:path';
import { broadcast } from '../../shared';
import { codePath } from '../../files';
import { DomainError } from '../../../models/domain-error';
import {
  abortGitOperation, changedFiles, conflictedFiles, continueGitOperationOutcome, gitOperation,
  resolveConflictStage, resolveConflictWorktree, stage,
  type GitChange, type GitOperationState, type NativeOperationState,
} from '../../../infrastructure/git/operations';
import { getProject } from '../../projects';
import { conflictAgent, effectiveGitSettings } from '../../settings';
import { getAgent } from '../../agents';
import { createAgentSession, getSession, updateSession } from '../../agents';
import { runAgentWork, cancelSession, closeSession, waitForAgentTurn } from '../../agents';
import type { AgentSession } from '../../agents';

/**
 * Conflicts of the developer's merge/rebase: cards for each file in the current step.
 * The agent edits files and reports through MCP tools; Plangent owns all Git writes
 * (staging a resolution, continuing, aborting) and, in `auto` mode, applies resolved
 * files and continues rebase steps itself.
 */
const PROTOCOL = [
  'You resolve conflicts in a merge or rebase started by the developer. Do not modify git: no add, commit, rebase --continue/--abort, checkout, or merge. Plangent applies your reports and continues the operation.',
  'Read file versions with git show :1:<path> (common ancestor), :2:<path> (ours), and :3:<path> (theirs); git log and git diff are also available. See sides for ownership. During rebase, ours is the base receiving the branch and theirs is the developer’s replayed commit.',
  'Understand each side’s intent and combine both changes. Do not take one side wholesale when both changes matter. Remove all conflict markers <<<<<<< ||||||| ======= >>>>>>>.',
  'Edit the conflicted files and any other files in this worktree needed to resolve the conflicts consistently (such as affected imports, call sites, types or tests). Do not edit unrelated files. Do not run installation, build, test, or generation commands. If a command is needed, such as rebuilding a lockfile, report it.',
  'Call report_conflict_file for every file. For outcome resolved, briefly describe the conflict and resolution in text; Plangent checks for remaining markers. Do not tell the developer to review, stage, or continue. For question, leave disputed markers in place and ask in text. For recommend, explain what to do when editing cannot resolve the conflict (such as deletion, binary files, or lockfiles). Use failed when you could not resolve the conflict safely; say why in text and what the developer can do manually.',
  'Consider developer answers and messages in cards; report those files again. Do not write a final chat summary; report everything through report_conflict_file. Write in Russian.',
];
const CODES: Record<string, string> = {
  UU: 'изменён с обеих сторон', AA: 'добавлен с обеих сторон', DD: 'удалён с обеих сторон',
  DU: 'удалён в ours, изменён в theirs', UD: 'изменён в ours, удалён в theirs', AU: 'добавлен только в ours', UA: 'добавлен только в theirs',
};
const OUTCOMES = ['resolved', 'question', 'recommend', 'failed'] as const;
type Outcome = typeof OUTCOMES[number];
type ResolutionMode = 'auto' | 'check';
interface ResolutionRow {
  id: string; project_id: string; operation_id: string; session_id: string; workspace_id: string;
  closed: number; mode: ResolutionMode; error: string; history: string; outcome: string; result: string; result_dismissed: number;
}
interface FileRow { resolution_id: string; step: string; path: string; outcome: Outcome; text: string; answer: string; answer_sent: number; updated_at: string }
interface MessageRow { id: string; resolution_id: string; step: string; path: string; author: 'agent' | 'developer'; kind: string; text: string; created_at: string }
interface HistoryStep { label: string; commit: string; subject: string; files: { path: string; outcome: string; label: string; note: string }[] }
interface ConflictResult { type: 'success' | 'aborted'; kind: string; title: string; desc: string; lines: string[]; report: { path: string; note: string }[] }

const autoBusy = new Set<string>();
const watchers = new Map<string, () => void>();
const MARKER = /^(?:<{7}|\|{7}|>{7})(?: |$)/m;

/** One stop of the operation: every commit of a rebase brings its own conflicts. */
const stepOf = (operation: GitOperationState) => operation.commit?.sha ?? operation.kind;
const changed = (projectId: string, workspaceId?: string) => {
  broadcast({ type: 'conflicts:changed', projectId });
  broadcast({ type: 'code:changed', projectId, workspaceId: workspaceId ?? null });
};

function root(projectId: string, workspaceId?: string): string {
  const project = getProject(projectId);
  if (!project || project.kind !== 'project') throw new DomainError('Project not found', 404);
  return rootForWorkspace(projectId, workspaceId);
}
function openResolution(projectId: string, workspaceId?: string): ResolutionRow | undefined {
  return conflictRecords.findOpenResolution(projectId, workspaceId ?? '') as ResolutionRow | undefined;
}
function resolutionRow(id: string): ResolutionRow | undefined {
  return conflictRecords.getResolution(id) as ResolutionRow | undefined;
}
function workspaceOf(row: ResolutionRow): string | undefined {
  return row.workspace_id || undefined;
}
function parseHistory(value: unknown): HistoryStep[] {
  try { const parsed = JSON.parse(String(value ?? '[]')); return Array.isArray(parsed) ? parsed as HistoryStep[] : []; }
  catch { return []; }
}
function parseResult(value: unknown): ConflictResult | null {
  try { const parsed = JSON.parse(String(value ?? '')); return parsed && typeof parsed === 'object' ? parsed as ConflictResult : null; }
  catch { return null; }
}
function settingsDefaults(projectId: string): { mode: ResolutionMode; auto_start: boolean } {
  try {
    const values = effectiveGitSettings(projectId).values;
    return { mode: values.conflict_mode === 'check' ? 'check' : 'auto', auto_start: !!values.conflict_auto_start };
  } catch { return { mode: 'auto', auto_start: false }; }
}
function normalizeMode(value: unknown): ResolutionMode | null {
  return value === 'auto' || value === 'check' ? value : null;
}
function repoPath(repo: string, value: unknown): string {
  const full = codePath(repo, String(value ?? ''));
  const relative = path.relative(repo, full).replace(/\\/g, '/');
  if (!relative || relative.startsWith('..')) throw new DomainError('Invalid conflict path', 400);
  return relative;
}
function stopWatching(resolutionId: string): void {
  const dispose = watchers.get(resolutionId);
  if (dispose) { watchers.delete(resolutionId); try { dispose(); } catch { /* already disposed */ } }
}
function sessionOf(row: ResolutionRow): AgentSession | null {
  if (!row.session_id) return null;
  try { return getSession(row.session_id); } catch { return null; }
}
async function closeSessionOf(row: ResolutionRow): Promise<void> {
  stopWatching(row.id);
  if (!row.session_id) return;
  await closeSession(row.session_id).catch(() => undefined);
  try { updateSession(row.session_id, { status: 'complete', reason: '' }); } catch { /* the chat was deleted */ }
}
/** The operation ended (continued or aborted) or another one began: the agent of the old one is not needed any more. */
async function close(resolution: ResolutionRow) {
  conflictRecords.closeResolution(resolution.id);
  await closeSessionOf(resolution);
  changed(resolution.project_id, workspaceOf(resolution));
}
async function current(projectId: string, workspaceId?: string) {
  const repo = root(projectId, workspaceId);
  const operation = await gitOperation(repo);
  let resolution = openResolution(projectId, workspaceId);
  if (resolution && resolution.operation_id !== operation?.id) { await close(resolution); resolution = undefined; }
  return { repo, operation, resolution };
}

function fileState(repo: string, pathName: string, conflict: { path: string; code: string } | undefined, note: FileRow | undefined, messages: MessageRow[]) {
  return {
    path: pathName,
    code: conflict?.code ?? '',
    conflicted: !!conflict,
    note: note ? { outcome: note.outcome, text: note.text, answer: note.answer, answer_sent: !!note.answer_sent } : null,
    messages: messages.map(m => ({ id: m.id, author: m.author, kind: m.kind, text: m.text, created_at: m.created_at })),
  };
}
/** What the Код tab shows: the operation, its conflicted files with notes and threads, the agent state and the mode/error. */
export async function conflictState(projectId: string, workspaceId?: string) {
  const defaults = settingsDefaults(projectId);
  const { repo, operation, resolution } = await current(projectId, workspaceId);
  if (!operation) {
    const row = conflictRecords.findLatestResult(projectId, workspaceId ?? '') as ResolutionRow | undefined;
    return { operation: null, files: [], session: null, mode: defaults.mode, error: '', busy: false, history: [], result: row ? parseResult(row.result) : null, defaults };
  }
  conflictRecords.dismissResults(projectId, workspaceId ?? '');
  const step = stepOf(operation);
  const conflicts = await conflictedFiles(repo);
  const notes = resolution ? conflictRecords.listOrderedNotes(resolution.id, step) as FileRow[] : [];
  const messages = resolution ? conflictRecords.listMessages(resolution.id, step) as MessageRow[] : [];
  const paths = [...new Set([...conflicts.map(c => c.path), ...notes.map(n => n.path)])].sort();
  const files = paths.map(file => fileState(
    repo, file,
    conflicts.find(c => c.path === file),
    notes.find(n => n.path === file),
    messages.filter(m => m.path === file),
  ));
  const session = resolution ? sessionOf(resolution) : null;
  return {
    operation, files,
    session: session ? { id: session.id, status: session.status, reason: session.reason } : null,
    mode: resolution?.mode ?? defaults.mode,
    error: resolution?.error ?? '',
    busy: resolution ? autoBusy.has(resolution.id) : false,
    history: resolution ? parseHistory(resolution.history) : [],
    result: null,
    defaults,
  };
}

function addMessage(resolutionId: string, step: string, pathName: string, author: 'agent' | 'developer', kind: string, text: string): void {
  conflictRecords.addMessage(randomUUID(), resolutionId, step, pathName, author, kind, text.slice(0, 20000));
}
async function readNoMarkers(repo: string, file: string): Promise<string | null> {
  const full = codePath(repo, file);
  const content = await fs.readFile(full, 'utf8').catch(() => null);
  if (content === null) return null;
  if (MARKER.test(content)) throw new DomainError('В файле остались маркеры конфликта: ' + file);
  return content;
}
function stepLabel(operation: NativeOperationState): string {
  if (operation.kind === 'rebase' && operation.step) return `Шаг ${operation.step.done} · коммит ${operation.step.done} из ${operation.step.total}`;
  return operation.kind === 'merge' ? 'Merge' : operation.kind === 'rebase' ? 'Rebase' : operation.kind;
}
function buildStepEntry(operation: NativeOperationState, notes: FileRow[], paths: string[]): HistoryStep {
  const byPath = new Map(notes.map(n => [n.path, n]));
  return {
    label: stepLabel(operation),
    commit: operation.commit?.sha ?? '',
    subject: operation.commit?.subject ?? '',
    files: paths.map(p => {
      const note = byPath.get(p);
      const outcome = note?.outcome ?? 'resolved';
      const label = outcome === 'resolved' ? 'решено' : outcome === 'question' ? 'ответ дан' : outcome === 'recommend' ? 'решение разработчика' : outcome;
      return { path: p, outcome, label, note: note?.text ?? 'решено вручную' };
    }),
  };
}
function makeResult(type: 'success' | 'aborted', operation: NativeOperationState, history: HistoryStep[], notes: FileRow[] = [], fallbackPaths: string[] = []): ConflictResult {
  const kind = operation.kind;
  const kindLabel = kind === 'merge' ? 'Merge' : kind === 'rebase' ? 'Rebase' : kind === 'cherry-pick' ? 'Cherry-pick' : kind === 'revert' ? 'Revert' : 'Конфликты';
  const report = new Map<string, string>();
  if (type === 'success') {
    for (const h of history) for (const f of h.files) report.set(f.path, f.note || f.label);
    for (const n of notes) if (!report.has(n.path)) report.set(n.path, n.text);
    for (const p of fallbackPaths) if (!report.has(p)) report.set(p, 'решено вручную');
  }
  const description = type === 'aborted'
    ? 'Рабочая копия вернулась к состоянию до начала операции.'
    : kind === 'merge'
      ? `Изменения из ${operation.commit?.name ?? 'вливаемой ветки'} влиты в ${operation.branch ?? 'текущую ветку'}. Коммит слияния создан локально — push остаётся за вами.`
      : kind === 'rebase'
        ? `Коммиты ветки ${operation.branch ?? ''} переложены на ${operation.onto?.name ?? operation.onto?.sha?.slice(0, 7) ?? 'выбранную ветку'}. Ветка готова к push.`
        : 'Операция завершена.';
  const lines = type === 'aborted' ? [] : [
    `Конфликтных файлов разрешено: ${report.size}`,
    ...(kind === 'rebase' ? [`Шагов rebase пройдено: ${history.length}`] : []),
  ];
  return {
    type, kind,
    title: type === 'aborted' ? `${kindLabel} отменён` : `${kindLabel} завершён`,
    desc: description, lines,
    report: type === 'aborted' ? [] : [...report.entries()].map(([path, note]) => ({ path, note })),
  };
}

// --- orchestration -------------------------------------------------------------
async function launchAgentTurn(resolution: ResolutionRow, prompt: string): Promise<void> {
  const session = getSession(resolution.session_id);
  stopWatching(resolution.id);
  const waiter = waitForAgentTurn(session.id);
  watchers.set(resolution.id, waiter.dispose);
  try {
    await runAgentWork(session.id, [{ type: 'text', text: prompt }]);
  } catch (error) {
    if (watchers.get(resolution.id) === waiter.dispose) watchers.delete(resolution.id);
    waiter.dispose();
    throw error;
  }
  void waiter.result.then(async finished => {
    if (watchers.get(resolution.id) !== waiter.dispose) return;
    watchers.delete(resolution.id);
    if (finished.status === 'error') { changed(resolution.project_id, workspaceOf(resolution)); return; }
    await afterTurn(resolution.id);
  }).catch(() => {
    if (watchers.get(resolution.id) !== waiter.dispose) return;
    watchers.delete(resolution.id);
    changed(resolution.project_id, workspaceOf(resolution));
  });
}

async function afterTurn(resolutionId: string): Promise<void> {
  const row = resolutionRow(resolutionId);
  if (!row || row.closed) return;
  changed(row.project_id, workspaceOf(row));
  if (row.mode !== 'auto') return;
  await autoAdvance(resolutionId);
}

async function stageRelatedChanges(repo: string, sessionId: string): Promise<void> {
  if (!sessionId) return;
  let session: AgentSession;
  try { session = getSession(sessionId); } catch { return; }
  const baseline = new Set(Array.isArray(session.metadata.conflict_baseline) ? session.metadata.conflict_baseline as string[] : []);
  const changes = await changedFiles(repo);
  const paths = changes.filter(c => !baseline.has(c.path)).map(c => c.path);
  if (paths.length) await stage(repo, paths);
}

async function performContinue(
  resolution: ResolutionRow | undefined,
  projectId: string,
  workspaceId: string | undefined,
  repo: string,
  operation: NativeOperationState,
  notes: FileRow[],
  paths: string[],
): Promise<{ conflict: boolean }> {
  if (resolution?.session_id) await stageRelatedChanges(repo, resolution.session_id);
  const history = [...(resolution ? parseHistory(resolution.history) : []), buildStepEntry(operation, notes, paths)];
  const outcome = await continueGitOperationOutcome(repo);
  if (outcome.conflict) {
    if (resolution) {
      conflictRecords.setResolutionHistory(resolution.id, JSON.stringify(history));
      conflictRecords.clearResolutionError(resolution.id);
      const next = await conflictedFiles(repo);
      const session = sessionOf(resolution);
      if (session) updateSession(session.id, { metadata: { ...session.metadata, conflict_paths: next.map(c => c.path) } });
    }
    return { conflict: true };
  }
  const result = makeResult('success', operation, history, notes);
  if (resolution) {
    conflictRecords.setResolutionHistory(resolution.id, JSON.stringify(history));
    conflictRecords.finishResolution(resolution.id, 'completed', JSON.stringify(result));
    await closeSessionOf(resolution);
  } else {
    conflictRecords.insertResult(randomUUID(), projectId, operation.id, workspaceId ?? '', settingsDefaults(projectId).mode, JSON.stringify(result));
  }
  return { conflict: false };
}

async function autoAdvance(resolutionId: string): Promise<void> {
  if (autoBusy.has(resolutionId)) return;
  const rowBefore = resolutionRow(resolutionId);
  if (!rowBefore || rowBefore.closed || rowBefore.mode !== 'auto') return;
  const projectId = rowBefore.project_id;
  const workspaceId = workspaceOf(rowBefore);
  autoBusy.add(resolutionId);
  changed(projectId, workspaceId);
  let nextPrompt = '';
  try {
    const row = resolutionRow(resolutionId);
    if (!row || row.closed || row.mode !== 'auto') return;
    const repo = root(projectId, workspaceId);
    const operation = await gitOperation(repo);
    if (!operation || operation.id !== row.operation_id) { await closeSilent(row); return; }
    const step = stepOf(operation);
    const initialConflicts = await conflictedFiles(repo);
    const notes = conflictRecords.listOrderedNotes(row.id, step) as FileRow[];
    for (const note of notes) {
      if (note.outcome !== 'resolved') continue;
      if (!initialConflicts.some(c => c.path === note.path)) continue;
      await readNoMarkers(repo, note.path);
      await resolveConflictWorktree(repo, note.path);
      addMessage(row.id, step, note.path, 'developer', 'decision', 'Принято автоматически');
    }
    const remaining = await conflictedFiles(repo);
    if (remaining.length) {
      if (row.error) conflictRecords.clearResolutionError(row.id);
      return;
    }
    conflictRecords.clearResolutionError(row.id);
    const paths = [...new Set([...initialConflicts.map(c => c.path), ...notes.map(n => n.path)])];
    const outcome = await performContinue(row, projectId, workspaceId, repo, operation, notes, paths);
    changed(projectId, workspaceId);
    if (outcome.conflict) {
      nextPrompt = 'Rebase continued to the next commit with conflicts. Resolve conflicts: call get_conflicts, edit the conflicted files (and related files if needed), and report each conflicted file with report_conflict_file.';
    }
  } catch (error) {
    const message = (error instanceof Error ? error.message : String(error)).replace(/^Error:\s*/, '').slice(0, 4000);
    conflictRecords.setResolutionError(resolutionId, message);
  } finally {
    autoBusy.delete(resolutionId);
    changed(projectId, workspaceId);
  }
  if (nextPrompt) {
    const row = resolutionRow(resolutionId);
    if (!row || row.closed || row.mode !== 'auto') return;
    const session = sessionOf(row);
    if (!session) return;
    try {
      conflictRecords.clearResolutionError(row.id);
      await launchAgentTurn(row, nextPrompt);
      changed(projectId, workspaceId);
    } catch (error) {
      conflictRecords.setResolutionError(row.id, (error instanceof Error ? error.message : String(error)).replace(/^Error:\s*/, '').slice(0, 4000));
      changed(projectId, workspaceId);
    }
  }
}

async function closeSilent(row: ResolutionRow): Promise<void> {
  conflictRecords.closeResolution(row.id);
  await closeSessionOf(row);
  changed(row.project_id, workspaceOf(row));
}

function conflictPrompt(conflicts: { path: string }[], options: { answers?: number; note?: string; file?: string; fileNote?: string; nextStep?: boolean } = {}): string {
  const parts: string[] = [];
  if (options.nextStep) parts.push('Rebase continued to the next commit with conflicts. Resolve conflicts:');
  else if (conflicts.length) parts.push('Resolve conflicts:');
  if (conflicts.length) parts.push('call get_conflicts, edit the conflicted files (and any related files needed to resolve them), and report each conflicted file with report_conflict_file.');
  else parts.push('Consider the developer messages and report the files with report_conflict_file.');
  if (options.answers) parts.push('The developer answered about files (see answers in get_conflicts).');
  if (options.file) parts.push(`Developer request about ${options.file}: ${options.fileNote ?? ''}\nConsider it, edit the file if needed, and report it again with report_conflict_file.`);
  if (options.note) parts.push('Developer request: ' + options.note.slice(0, 4000));
  return parts.join(' ');
}

/** «Разрешить с агентом», «Отправить ответы» and «Попросить переделать»: one turn of the agent over the current conflicts. */
export async function resolveConflicts(projectId: string, input: {
  note?: unknown; answers?: unknown; agent_id?: unknown; model?: unknown; effort?: unknown; mode?: unknown; config?: unknown; resolution_mode?: unknown;
} = {}, workspaceId?: string) {
  const defaults = settingsDefaults(projectId);
  const { repo, operation, resolution: open } = await current(projectId, workspaceId);
  if (!operation) throw new DomainError('Нет незавершённого merge или rebase', 409);
  for (const key of ['agent_id', 'model', 'effort', 'mode'] as const) {
    if (input[key] !== undefined && typeof input[key] !== 'string') throw new DomainError('Invalid ' + key, 400);
  }
  if (input.resolution_mode !== undefined && !normalizeMode(input.resolution_mode)) throw new DomainError('Invalid resolution_mode', 400);
  if (input.config !== undefined && (!input.config || typeof input.config !== 'object' || Array.isArray(input.config)
    || Object.values(input.config as Record<string, unknown>).some(value => typeof value !== 'string'))) throw new DomainError('Invalid config', 400);
  const step = stepOf(operation);
  let resolution = open;
  if (resolution) {
    const session = sessionOf(resolution);
    const status = session?.status ?? 'gone';
    if (['starting', 'thinking', 'waiting'].includes(status)) throw new DomainError('Агент работает: дождитесь конца ответа', 409);
    if (status === 'gone') { await close(resolution); resolution = undefined; }
  }
  const replies = input.answers && typeof input.answers === 'object' && !Array.isArray(input.answers)
    ? Object.entries(input.answers as Record<string, unknown>).filter(([, text]) => typeof text === 'string' && text.trim()) : [];
  if (replies.length) {
    if (!resolution) throw new DomainError('Агент ещё не разбирал конфликты', 409);
    conflictRecords.transaction(() => {
      for (const [file, text] of replies) {
        const value = String(text).trim().slice(0, 20000);
        if (!conflictRecords.saveAnswer(value, resolution!.id, step, file).changes) throw new DomainError('Агент не спрашивал про ' + file, 404);
        addMessage(resolution!.id, step, file, 'developer', 'answer', value);
      }
    });
  }
  const conflicts = await conflictedFiles(repo);
  const answers = resolution ? conflictRecords.listUnsentAnswers(resolution.id, step) as FileRow[] : [];
  if (!conflicts.length && !answers.length) throw new DomainError('Конфликтов нет', 409);
  if (!resolution) {
    const explicit = typeof input.agent_id === 'string' ? input.agent_id.trim() : '';
    const agent = explicit
      ? { agentId: explicit, model: typeof input.model === 'string' ? input.model : '', effort: typeof input.effort === 'string' ? input.effort : '' }
      : conflictAgent(projectId);
    const record = getAgent(agent.agentId);
    if (!record) throw new DomainError('Агент для конфликтов не найден: выберите другого в настройках', 409);
    const id = randomUUID();
    const mode = typeof input.mode === 'string' ? input.mode : '';
    const config = input.config as Record<string, string> | undefined;
    const model = agent.model || record.model;
    const effort = agent.effort || record.reasoning_effort;
    const baseline = (await changedFiles(repo)).filter((c: GitChange) => c.status !== 'U').map(c => c.path);
    conflictRecords.dismissResults(projectId, workspaceId ?? '');
    const session = createAgentSession({ project_id: projectId, task_id: workspaceId ? getWorkspace(workspaceId).task_id : undefined, agent_id: agent.agentId, model, role: 'conflict-resolver', policy: 'allow-edits',
      ...(mode ? { mode } : {}), ...(config ? { config } : {}),
      title: 'Конфликты · ' + operation.kind + (operation.branch ? ' · ' + operation.branch : ''),
      metadata: { workspace_id: workspaceId ?? null, conflict_resolution: id, conflict_paths: conflicts.map(c => c.path), conflict_baseline: baseline,
        ...(effort ? { reasoningEffort: effort } : {}),
        briefing: 'You resolve merge or rebase conflicts in the developer’s worktree. First call get_conflicts for rules, sides, and files. Report each file only through report_conflict_file, not in chat. Write reports in Russian.' } });
    const resolutionMode = normalizeMode(input.resolution_mode) ?? defaults.mode;
    conflictRecords.insertResolution(id, projectId, operation.id, session.id, workspaceId ?? '', resolutionMode);
    resolution = openResolution(projectId, workspaceId)!;
  } else {
    const requested = normalizeMode(input.resolution_mode);
    if (requested && requested !== resolution.mode) conflictRecords.updateResolutionMode(resolution.id, requested);
    resolution = resolutionRow(resolution.id)!;
  }
  // The agent may edit exactly these current conflict files (reported paths are checked against them).
  const session = getSession(resolution.session_id);
  updateSession(session.id, { metadata: { ...session.metadata, conflict_paths: conflicts.map(c => c.path) } });
  conflictRecords.clearResolutionError(resolution.id);
  const note = typeof input.note === 'string' && input.note.trim() ? input.note.trim() : undefined;
  const text = conflictPrompt(conflicts, { answers: answers.length, note });
  conflictRecords.markAnswersSent(resolution.id, step);
  try { await launchAgentTurn(resolution, text); }
  catch (error) {
    conflictRecords.markAnswersUnsent(resolution.id, step);
    throw error;
  }
  changed(projectId, workspaceId);
  return conflictState(projectId, workspaceId);
}

/** Per-card developer decisions and discussions: accept a file, take one side, or ask the agent again. */
export async function resolveConflictAction(projectId: string, input: { path?: unknown; action?: unknown; note?: unknown } = {}, workspaceId?: string) {
  const { repo, operation, resolution } = await current(projectId, workspaceId);
  if (!operation) throw new DomainError('Нет незавершённого merge или rebase', 409);
  const action = String(input.action ?? '');
  if (!['accept', 'manual', 'ours', 'theirs', 'redo', 'discuss'].includes(action)) throw new DomainError('Invalid conflict action', 400);
  const file = repoPath(repo, input.path);
  const step = stepOf(operation);
  const conflicts = await conflictedFiles(repo);
  if (!conflicts.some(c => c.path === file)) throw new DomainError('Файл уже не конфликтный: ' + file, 409);
  if (action === 'accept' || action === 'manual') {
    const content = await readNoMarkers(repo, file);
    if (content === null) {
      // A deletion conflict can be accepted from the worktree when the file is gone.
      // Plangent's worktree resolution stages the deletion.
    }
    await resolveConflictWorktree(repo, file);
    if (resolution) {
      const decision = action === 'manual' ? 'Исправлено вручную — принято в индекс' : 'Принято в индекс';
      addMessage(resolution.id, step, file, 'developer', 'decision', decision);
      conflictRecords.saveReport(resolution.id, step, file, 'resolved', decision);
      conflictRecords.clearResolutionError(resolution.id);
      if (resolution.mode === 'auto') await autoAdvance(resolution.id);
    }
  } else if (action === 'ours' || action === 'theirs') {
    await resolveConflictStage(repo, file, action);
    if (resolution) {
      const decision = action === 'ours' ? 'Взята наша версия' : 'Взята их версия';
      addMessage(resolution.id, step, file, 'developer', 'decision', decision);
      conflictRecords.saveReport(resolution.id, step, file, 'resolved', decision);
      conflictRecords.clearResolutionError(resolution.id);
      if (resolution.mode === 'auto') await autoAdvance(resolution.id);
    }
  } else {
    if (!resolution) throw new DomainError('Агент ещё не разбирал конфликты', 409);
    const session = sessionOf(resolution);
    if (!session) throw new DomainError('Сессия агента недоступна', 409);
    if (['starting', 'thinking', 'waiting'].includes(session.status)) throw new DomainError('Агент работает: дождитесь конца ответа', 409);
    const note = typeof input.note === 'string' ? input.note.trim().slice(0, 4000) : '';
    if (!note) throw new DomainError('Напишите, что поправить', 400);
    addMessage(resolution.id, step, file, 'developer', 'note', note);
    conflictRecords.clearResolutionError(resolution.id);
    updateSession(session.id, { metadata: { ...session.metadata, conflict_paths: conflicts.map(c => c.path) } });
    const text = conflictPrompt(conflicts, { file, fileNote: note });
    try { await launchAgentTurn(resolution, text); }
    catch (error) { addMessage(resolution.id, step, file, 'developer', 'note', 'Не удалось отправить агенту: ' + (error instanceof Error ? error.message : String(error))); throw error; }
  }
  changed(projectId, workspaceId);
  return conflictState(projectId, workspaceId);
}

/** Continues the stopped merge/rebase once every conflict is staged. */
export async function continueConflicts(projectId: string, workspaceId?: string) {
  const { repo, operation, resolution } = await current(projectId, workspaceId);
  if (!operation) throw new DomainError('Нет незавершённого merge или rebase', 409);
  const conflicts = await conflictedFiles(repo);
  if (conflicts.length) throw new DomainError('Сначала примите все конфликты: ' + conflicts.map(c => c.path).join(', '), 409);
  if (resolution) {
    const session = sessionOf(resolution);
    if (session && ['starting', 'thinking', 'waiting'].includes(session.status)) throw new DomainError('Агент работает: дождитесь конца хода', 409);
  }
  const step = stepOf(operation);
  const notes = resolution ? conflictRecords.listOrderedNotes(resolution.id, step) as FileRow[] : [];
  const paths = notes.length ? notes.map(n => n.path) : (await changedFiles(repo)).map(c => c.path);
  try {
    const outcome = await performContinue(resolution, projectId, workspaceId, repo, operation, notes, paths);
    changed(projectId, workspaceId);
    if (outcome.conflict && resolution && resolution.mode === 'auto') {
      const row = resolutionRow(resolution.id);
      if (row && !row.closed) await launchAgentTurn(row, conflictPrompt([], { nextStep: true }));
    }
  } catch (error) {
    if (error instanceof DomainError) throw error;
    throw new DomainError((error instanceof Error ? error.message : String(error)).replace(/^Error:\s*/, ''), 500);
  }
  return conflictState(projectId, workspaceId);
}

/** Aborts the stopped merge/rebase and keeps a brief result card. */
export async function abortConflicts(projectId: string, workspaceId?: string) {
  const { repo, operation, resolution } = await current(projectId, workspaceId);
  if (!operation) throw new DomainError('Нет незавершённого merge или rebase', 409);
  const step = stepOf(operation);
  const notes = resolution ? conflictRecords.listOrderedNotes(resolution.id, step) as FileRow[] : [];
  const history = resolution ? parseHistory(resolution.history) : [];
  const defaults = settingsDefaults(projectId);
  const result = makeResult('aborted', operation, history, notes);
  stopWatching(resolution?.id ?? '');
  await abortGitOperation(repo);
  if (resolution) {
    conflictRecords.finishResolution(resolution.id, 'aborted', JSON.stringify(result));
    await closeSessionOf(resolution);
  } else {
    conflictRecords.insertResult(randomUUID(), projectId, operation.id, workspaceId ?? '', defaults.mode, JSON.stringify(result));
  }
  changed(projectId, workspaceId);
  return conflictState(projectId, workspaceId);
}

export async function setConflictMode(projectId: string, modeInput: unknown, workspaceId?: string) {
  const mode = normalizeMode(modeInput);
  if (!mode) throw new DomainError('Invalid conflict mode', 400);
  const { operation, resolution } = await current(projectId, workspaceId);
  if (!operation) throw new DomainError('Нет незавершённого merge или rebase', 409);
  if (!resolution) throw new DomainError('Агент ещё не запущен', 409);
  conflictRecords.updateResolutionMode(resolution.id, mode);
  const updated = resolutionRow(resolution.id)!;
  changed(projectId, workspaceId);
  if (mode === 'auto') {
    const session = sessionOf(updated);
    if (!session || !['starting', 'thinking', 'waiting'].includes(session.status)) await autoAdvance(updated.id);
  }
  return conflictState(projectId, workspaceId);
}

/** Retries the failed automatic step (apply + continue) keeping all progress in the index. */
export async function retryConflicts(projectId: string, workspaceId?: string) {
  const { operation, resolution } = await current(projectId, workspaceId);
  if (!operation) throw new DomainError('Нет незавершённого merge или rebase', 409);
  if (!resolution) return conflictState(projectId, workspaceId);
  conflictRecords.clearResolutionError(resolution.id);
  changed(projectId, workspaceId);
  if (resolution.mode === 'auto') await autoAdvance(resolution.id);
  else if (!(await conflictedFiles(root(projectId, workspaceId))).length) {
    try { return await continueConflicts(projectId, workspaceId); }
    catch (error) {
      conflictRecords.setResolutionError(resolution.id, (error instanceof Error ? error.message : String(error)).replace(/^Error:\s*/, '').slice(0, 4000));
      changed(projectId, workspaceId);
    }
  }
  return conflictState(projectId, workspaceId);
}

export async function dismissConflictResult(projectId: string, workspaceId?: string) {
  const row = conflictRecords.findLatestResult(projectId, workspaceId ?? '') as ResolutionRow | undefined;
  if (row) conflictRecords.dismissResult(row.id);
  changed(projectId, workspaceId);
  return conflictState(projectId, workspaceId);
}

export async function stopConflicts(projectId: string, workspaceId?: string) {
  const resolution = openResolution(projectId, workspaceId);
  if (resolution) {
    stopWatching(resolution.id);
    await cancelSession(resolution.session_id).catch(() => undefined);
  }
  return { stopped: !!resolution };
}

// --- the agent's tools ------------------------------------------------------------
async function sessionContext(session: AgentSession) {
  if (session.role !== 'conflict-resolver') throw new DomainError('Conflict resolver role required', 403);
  const resolution = conflictRecords.findSessionResolution(session.metadata.conflict_resolution, session.id) as ResolutionRow | undefined;
  if (!resolution || resolution.project_id !== session.project_id) throw new DomainError('Операция уже завершена', 409);
  const repo = root(session.project_id, workspaceOf(resolution)), operation = await gitOperation(repo);
  if (!operation || operation.id !== resolution.operation_id) throw new DomainError('Операция уже завершена или сменилась', 409);
  return { repo, operation, resolution, step: stepOf(operation) };
}
function sides(o: NativeOperationState) {
  if (o.kind === 'conflict') return { ours: 'текущие изменения рабочей копии', theirs: 'применяемые изменения' };
  const commit = o.commit ? o.commit.sha.slice(0, 12) + ' «' + o.commit.subject + '»' : 'неизвестный коммит';
  if (o.kind === 'rebase') return {
    ours: 'база, на которую переносят ветку: ' + (o.onto?.name ?? o.onto?.sha.slice(0, 12) ?? 'неизвестно') + ' — это чужие изменения',
    theirs: 'переносимый коммит ветки ' + (o.branch ?? '') + ': ' + commit + ' — это изменения разработчика',
  };
  if (o.kind === 'merge') return { ours: 'текущая ветка ' + (o.branch ?? '(detached HEAD)') + ' — изменения разработчика', theirs: 'вливаемое: ' + (o.commit?.name ?? '') + ' ' + commit };
  if (o.kind === 'cherry-pick') return { ours: 'текущая ветка ' + (o.branch ?? '(detached HEAD)'), theirs: 'переносимый cherry-pick коммит ' + commit };
  return { ours: 'текущая ветка ' + (o.branch ?? '(detached HEAD)'), theirs: 'отмена (revert) коммита ' + commit };
}
/** get_conflicts */
export async function conflictBrief(session: AgentSession) {
  const { repo, operation, resolution, step } = await sessionContext(session);
  const conflicts = await conflictedFiles(repo);
  const notes = conflictRecords.listNotes(resolution.id, step) as FileRow[];
  const message = operation.commit ? (operation.message ?? '').trim() : '';
  return {
    protocol: PROTOCOL,
    operation: { kind: operation.kind, branch: operation.branch, step: operation.step, commit: operation.commit ? { ...operation.commit, message } : null, onto: operation.onto },
    sides: sides(operation),
    files: conflicts.map(c => ({ path: c.path, code: c.code, meaning: CODES[c.code] ?? c.code })),
    previous: notes.map(n => ({ path: n.path, outcome: n.outcome, text: n.text })),
    answers: notes.filter(n => n.answer).map(n => ({ path: n.path, question: n.text, answer: n.answer })),
  };
}
/** report_conflict_file */
export async function reportConflictFile(session: AgentSession, args: Record<string, unknown>) {
  const { repo, resolution, step } = await sessionContext(session);
  const outcome = String(args.outcome) as Outcome, text = String(args.text ?? '').trim();
  if (!OUTCOMES.includes(outcome)) throw new DomainError('outcome: resolved, question, recommend или failed');
  if (!text) throw new DomainError('Напишите text');
  const file = repoPath(repo, args.path);
  const known = (session.metadata.conflict_paths as string[] | undefined) ?? [];
  if (!known.includes(file)) throw new DomainError('Это не конфликтный файл: ' + file + '. Конфликтные: ' + known.join(', '));
  if (outcome === 'resolved') {
    const content = await fs.readFile(codePath(repo, file), 'utf8').catch(() => null);
    if (content === null) throw new DomainError('Файла нет. Удаление не решение: сообщи outcome recommend или failed и посоветуй, что сделать');
    if (MARKER.test(content)) throw new DomainError('В файле остались маркеры конфликта. Убери их или сообщи outcome question');
  }
  conflictRecords.saveReport(resolution.id, step, file, outcome, text.slice(0, 20000));
  addMessage(resolution.id, step, file, 'agent', outcome, text);
  conflictRecords.clearResolutionError(resolution.id);
  changed(session.project_id ?? '', workspaceOf(resolution));
  return { saved: true, path: file, outcome };
}

export function dismissConflictResults(projectId: string, workspaceId?: string): void {
  conflictRecords.dismissResults(projectId, workspaceId ?? '');
}
