import { randomUUID } from 'node:crypto';
import { DomainError } from '../../../models/domain-error';
import type {
  FinishRun,
  MultitaskFinishRepoItem,
  MultitaskFinishRepoPlan,
  MultitaskFinishRun,
} from '../../../models';
import * as records from '../../../infrastructure/db/repositories/git/multitask-finish';
import { getProject } from '../../projects';
import { broadcast, onBroadcast } from '../../shared';
import { getMultitaskRepoByChildTask, getTask, listMultitaskRepoRecords } from '../../tasks';
import {
  cleanupLinkFilesAndRunBeforeFinish,
  removeSharedDir,
  resolveUpstreamRepos,
} from '../../workspaces';
import { moduleDependencies } from '../dependencies';
import { taskMrs } from '../merge-requests';
import { finishes } from './index';
import { getFinish } from './store';

type StoredItem = MultitaskFinishRepoItem & { plan?: MultitaskFinishRepoPlan };
type StoredRun = Omit<MultitaskFinishRun, 'items'> & { items: StoredItem[] };

const runningChains = new Set<string>();
const UPSTREAM_MARKER = '<!-- plangent:upstream-mr-links -->';
const CHAIN_MARKER = '<!-- plangent:finish-chain -->';

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function toStored(run: MultitaskFinishRun): StoredRun {
  return run as unknown as StoredRun;
}

function toPublic(run: StoredRun): MultitaskFinishRun {
  return {
    ...run,
    items: run.items.map(item => {
      const copy = { ...item } as StoredItem;
      delete copy.plan;
      return copy as MultitaskFinishRepoItem;
    }),
  };
}

function requireRun(runId: string): StoredRun {
  const run = records.getMultitaskFinishRun(runId);
  if (!run) throw new DomainError('Завершение мультизадачи не найдено', 404);
  return toStored(run);
}

function broadcastRun(run: StoredRun): void {
  const parent = getTask(run.parent_task_id);
  broadcast({
    type: 'multitask:finish_updated',
    projectId: parent?.project_id ?? run.parent_task_id,
    taskId: run.parent_task_id,
    run: toPublic(run),
  });
}

function saveRun(runId: string, patch: {
  status?: MultitaskFinishRun['status'];
  cross_link_mrs?: boolean;
  current_index?: number;
  items?: StoredItem[];
  warnings?: string[];
}): StoredRun {
  const updated = records.updateMultitaskFinishRun(runId, {
    ...patch,
    items: patch.items as unknown as MultitaskFinishRepoItem[] | undefined,
  });
  if (!updated) throw new DomainError('Завершение мультизадачи не найдено', 404);
  const stored = toStored(updated);
  broadcastRun(stored);
  return stored;
}

function withItem(items: StoredItem[], index: number, item: StoredItem): StoredItem[] {
  return items.map((current, position) => position === index ? item : current);
}

function repoLabel(projectId: string): string {
  const project = getProject(projectId);
  return '@' + (project?.key?.trim() || project?.name || projectId);
}

function sortedRecords(parentTaskId: string) {
  return [...listMultitaskRepoRecords(parentTaskId)].sort((a, b) =>
    a.stage_order - b.stage_order || a.position - b.position);
}

function repoClosed(childTaskId: string): boolean {
  const task = getTask(childTaskId);
  if (!task) return true;
  return !!task.closed_at || task.status === 'done';
}

function safeGetFinish(id: string): FinishRun | null {
  try { return getFinish(id); } catch { return null; }
}

function runClosed(run: StoredRun): boolean {
  return run.status === 'complete' || run.status === 'cancelled';
}

function finishClosed(finish: FinishRun): boolean {
  return finish.status === 'complete' || finish.status === 'cancelled';
}

function validatePlans(value: unknown): MultitaskFinishRepoPlan[] {
  if (!Array.isArray(value)) throw new DomainError('repos must be an array', 400);
  return value.map(raw => {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) throw new DomainError('Invalid repository finish plan', 400);
    const input = raw as Record<string, unknown>;
    if (typeof input.child_task_id !== 'string' || !input.child_task_id.trim()) throw new DomainError('Invalid child_task_id', 400);
    if (typeof input.project_id !== 'string' || !input.project_id.trim()) throw new DomainError('Invalid project_id', 400);
    if (typeof input.scenario !== 'string' || !['commits', 'push', 'full', 'skip'].includes(input.scenario)) {
      throw new DomainError('Invalid finish scenario', 400);
    }
    if (input.target_branch !== undefined && typeof input.target_branch !== 'string') throw new DomainError('Invalid target_branch', 400);
    if (input.commit_mode !== undefined && input.commit_mode !== 'single' && input.commit_mode !== 'split') throw new DomainError('Invalid commit_mode', 400);
    if (input.include_description !== undefined && typeof input.include_description !== 'boolean') throw new DomainError('Invalid include_description', 400);
    if (input.auto_continue !== undefined && typeof input.auto_continue !== 'boolean') throw new DomainError('Invalid auto_continue', 400);
    const plan: MultitaskFinishRepoPlan = {
      child_task_id: input.child_task_id,
      project_id: input.project_id,
      scenario: input.scenario as MultitaskFinishRepoPlan['scenario'],
    };
    if (input.target_branch !== undefined) plan.target_branch = input.target_branch;
    if (input.commit_mode !== undefined) plan.commit_mode = input.commit_mode as MultitaskFinishRepoPlan['commit_mode'];
    if (input.include_description !== undefined) plan.include_description = input.include_description;
    if (input.auto_continue !== undefined) plan.auto_continue = input.auto_continue;
    return plan;
  });
}

export interface StartMultitaskFinishInput {
  cross_link_mrs?: boolean;
  repos: MultitaskFinishRepoPlan[];
}

export function getActiveMultitaskFinish(parentTaskId: string): MultitaskFinishRun | null {
  const active = records.getActiveMultitaskFinishRun(parentTaskId);
  return active ? toPublic(toStored(active)) : null;
}

/**
 * Starts the ordered finish chain for a multitask. All open repositories must be approved and fresh.
 * The chain pauses with `waiting`/`error` on the current repository and resumes from the same index.
 */
export async function startMultitaskFinish(parentTaskId: string, input: StartMultitaskFinishInput): Promise<MultitaskFinishRun> {
  const parent = getTask(parentTaskId);
  if (!parent) throw new DomainError('Task not found', 404);
  const parentProject = getProject(parent.project_id);
  if (!parentProject || parentProject.kind !== 'group') throw new DomainError('Завершение мультизадачи доступно только для групповой задачи', 409);
  if (records.getActiveMultitaskFinishRun(parentTaskId)) throw new DomainError('Завершение мультизадачи уже идёт', 409);
  if (!input || typeof input !== 'object' || Array.isArray(input)) throw new DomainError('Invalid finish input', 400);
  if (input.cross_link_mrs !== undefined && typeof input.cross_link_mrs !== 'boolean') throw new DomainError('Invalid cross_link_mrs', 400);
  const plans = validatePlans(input.repos);
  const repoRecords = sortedRecords(parentTaskId);
  if (!repoRecords.length) throw new DomainError('В мультизадаче нет репозиториев', 409);
  const recordByChild = new Map(repoRecords.map(record => [record.child_task_id, record]));
  const planByChild = new Map<string, MultitaskFinishRepoPlan>();
  for (const plan of plans) {
    if (planByChild.has(plan.child_task_id)) throw new DomainError('Повторяющийся репозиторий в завершении: ' + plan.child_task_id, 400);
    const record = recordByChild.get(plan.child_task_id);
    if (!record) throw new DomainError('Репозиторий не входит в мультизадачу: ' + plan.child_task_id, 400);
    if (record.project_id !== plan.project_id) throw new DomainError('Репозиторий не совпадает с мультизадачей: ' + plan.child_task_id, 400);
    planByChild.set(plan.child_task_id, plan);
  }
  for (const record of repoRecords) {
    if (planByChild.has(record.child_task_id)) continue;
    if (repoClosed(record.child_task_id)) {
      planByChild.set(record.child_task_id, {
        child_task_id: record.child_task_id,
        project_id: record.project_id,
        scenario: 'skip',
      });
      continue;
    }
    throw new DomainError('Не заданы параметры завершения для репозитория ' + repoLabel(record.project_id), 400);
  }

  const refreshed = await moduleDependencies.work?.refreshMultitaskRepoStale?.(parentTaskId);
  const refreshedByChild = new Map((refreshed ?? []).map(repo => [repo.child_task_id, repo]));
  for (const record of repoRecords) {
    if (repoClosed(record.child_task_id)) continue;
    const view = refreshedByChild.get(record.child_task_id);
    const approved = Boolean(view ? view.approved : record.approved) && record.approved;
    const stale = Boolean(view ? view.stale : false) || record.stale;
    if (!approved || stale) {
      const reason = stale ? 'устарел — актуализируйте изменения upstream' : 'не одобрен';
      throw new DomainError('Репозиторий ' + repoLabel(record.project_id) + ' ' + reason, 409);
    }
  }

  const items: StoredItem[] = repoRecords.map(record => {
    const plan = planByChild.get(record.child_task_id)!;
    return {
      child_task_id: record.child_task_id,
      project_id: record.project_id,
      scenario: plan.scenario,
      status: 'queued',
      finish_run_id: null,
      finish_run: null,
      mr_url: null,
      error: '',
      plan,
    };
  });
  const now = new Date().toISOString();
  const inserted = records.insertActiveMultitaskFinishRun({
    id: randomUUID(),
    parent_task_id: parentTaskId,
    status: 'running',
    cross_link_mrs: input.cross_link_mrs === true,
    current_index: 0,
    items: items as unknown as MultitaskFinishRepoItem[],
    warnings: [],
    created_at: now,
    updated_at: now,
  });
  if (!inserted) throw new DomainError('Завершение мультизадачи уже идёт', 409);
  broadcastRun(toStored(inserted));
  return executeRun(parentTaskId, inserted.id);
}

export async function continueMultitaskFinish(parentTaskId: string, runId: string): Promise<MultitaskFinishRun> {
  const run = requireRun(runId);
  if (run.parent_task_id !== parentTaskId) throw new DomainError('Завершение мультизадачи не найдено', 404);
  if (runClosed(run)) throw new DomainError('Завершение уже закрыто', 409);
  if (runningChains.has(runId)) throw new DomainError('Завершение уже выполняется', 409);
  return executeRun(parentTaskId, runId);
}

export async function cancelMultitaskFinish(
  parentTaskId: string,
  runId: string,
  input: { reset?: boolean } = {},
): Promise<MultitaskFinishRun> {
  const run = requireRun(runId);
  if (run.parent_task_id !== parentTaskId) throw new DomainError('Завершение мультизадачи не найдено', 404);
  if (runClosed(run)) throw new DomainError('Завершение уже закрыто', 409);
  if (input !== undefined && (typeof input !== 'object' || input === null || Array.isArray(input))) throw new DomainError('Invalid cancel input', 400);
  if (input.reset !== undefined && typeof input.reset !== 'boolean') throw new DomainError('Invalid reset', 400);

  const activeFinishes: { index: number; finish: FinishRun }[] = [];
  for (let index = 0; index < run.items.length; index++) {
    const item = run.items[index];
    if (item.status === 'complete' || item.status === 'skipped' || !item.finish_run_id) continue;
    const finish = safeGetFinish(item.finish_run_id);
    if (!finish || finishClosed(finish)) continue;
    if (['push', 'mr'].includes(finish.stage) && finish.status === 'running') {
      const message = `Не удалось отменить завершение репозитория ${repoLabel(item.project_id)}: `
        + `дождитесь завершения ${finish.stage === 'push' ? 'push' : 'создания МР'}`;
      const latest = requireRun(runId);
      if (!runClosed(latest)) {
        saveRun(runId, {
          items: withItem(latest.items, index, { ...latest.items[index], error: message }),
        });
      }
      throw new DomainError(message, 409);
    }
    activeFinishes.push({ index, finish });
  }

  for (const { index, finish } of activeFinishes) {
    try {
      await finishes().cancel(finish.id, input.reset === true);
    } catch (error) {
      const latestFinish = safeGetFinish(finish.id);
      if (latestFinish && finishClosed(latestFinish)) continue;
      const latest = requireRun(runId);
      if (runClosed(latest)) return toPublic(latest);
      const projectId = latest.items[index]?.project_id ?? run.items[index]?.project_id ?? '';
      const message = `Не удалось отменить завершение репозитория ${repoLabel(projectId)}: ${errorMessage(error)}`;
      saveRun(runId, {
        items: withItem(latest.items, index, { ...latest.items[index], error: message }),
      });
      throw new DomainError(message, 409);
    }
  }

  const latest = requireRun(runId);
  if (runClosed(latest)) return toPublic(latest);
  const cancelledFinishes = new Map<string, FinishRun | null>();
  for (const { finish } of activeFinishes) cancelledFinishes.set(finish.id, safeGetFinish(finish.id));
  const items = latest.items.map(item => {
    if (item.status === 'complete' || item.status === 'skipped') return item;
    const cancelled = item.finish_run_id ? cancelledFinishes.get(item.finish_run_id) : undefined;
    return {
      ...item,
      status: 'cancelled' as const,
      error: '',
      ...(cancelled ? { finish_run: cancelled } : {}),
    };
  });
  const updated = saveRun(runId, { status: 'cancelled', items });
  return toPublic(updated);
}

function waitForFinish(finishId: string, runId: string): Promise<FinishRun | null> {
  return new Promise(resolve => {
    let settled = false;
    let timer: ReturnType<typeof setInterval> | undefined;
    let off: (() => void) | undefined;
    const finish = (value: FinishRun | null) => {
      if (settled) return;
      settled = true;
      if (timer) clearInterval(timer);
      off?.();
      resolve(value);
    };
    const check = () => {
      const run = records.getMultitaskFinishRun(runId);
      if (!run || run.status === 'cancelled' || run.status === 'complete') return finish(null);
      const current = safeGetFinish(finishId);
      if (!current) return finish(null);
      if (current.status !== 'running') return finish(current);
    };
    off = onBroadcast(event => {
      if (event.type === 'finish:changed') {
        const changed = event.run as FinishRun | undefined;
        if (!changed || changed.id === finishId) check();
      } else if (event.type === 'multitask:finish_updated') {
        const changed = event.run as MultitaskFinishRun | undefined;
        if (changed?.id === runId) check();
      }
    });
    timer = setInterval(check, 50);
    check();
  });
}

function appendBlock(description: string, marker: string, lines: string[]): string {
  if (!lines.length) return description;
  const block = marker + '\n' + lines.join('\n');
  if (description.includes(block)) return description;
  return description.trim() ? description.trimEnd() + '\n\n' + block : block;
}

function stripBlock(description: string, marker: string): string {
  const position = description.indexOf(marker);
  if (position < 0) return description;
  return description.slice(0, position).trimEnd();
}

function upstreamLinksBlock(run: StoredRun, childTaskId: string): string | undefined {
  const upstream = resolveUpstreamRepos(run.parent_task_id, childTaskId);
  const lines: string[] = [];
  for (const repo of upstream) {
    const item = run.items.find(candidate => candidate.child_task_id === repo.child_task_id);
    if (!item?.mr_url) continue;
    lines.push(`- ${repoLabel(item.project_id)}: ${item.mr_url}`);
  }
  if (!lines.length) return undefined;
  return UPSTREAM_MARKER + '\n## Upstream MR\n' + lines.join('\n');
}

function failItem(runId: string, index: number, message: string, log?: string): MultitaskFinishRun {
  const run = requireRun(runId);
  if (runClosed(run)) return toPublic(run);
  const item = run.items[index];
  if (!item) return toPublic(run);
  const detail = log ? [message, log].filter(Boolean).join('\n') : message;
  const saved = saveRun(runId, {
    status: 'error',
    current_index: index,
    items: withItem(run.items, index, { ...item, status: 'error', error: detail }),
  });
  return toPublic(saved);
}

async function executeRun(parentTaskId: string, runId: string): Promise<MultitaskFinishRun> {
  if (runningChains.has(runId)) throw new DomainError('Завершение уже выполняется', 409);
  runningChains.add(runId);
  try {
    let run = requireRun(runId);
    if (runClosed(run)) return toPublic(run);
    const startIndex = Math.max(0, Math.min(run.current_index, Math.max(0, run.items.length - 1)));
    for (let index = startIndex; index < run.items.length; index++) {
      run = requireRun(runId);
      if (runClosed(run)) return toPublic(run);
      let item = run.items[index];
      if (!item) continue;
      if (item.status === 'complete' || item.status === 'skipped') continue;
      const record = getMultitaskRepoByChildTask(item.child_task_id);
      if (!record) {
        item = { ...item, status: 'skipped', finish_run_id: null, finish_run: null, mr_url: null, error: '' };
        run = saveRun(runId, { current_index: index, items: withItem(run.items, index, item) });
        continue;
      }
      const plan: MultitaskFinishRepoPlan = item.plan ?? {
        child_task_id: item.child_task_id,
        project_id: item.project_id,
        scenario: item.scenario,
      };
      if (plan.scenario === 'skip' || repoClosed(record.child_task_id)) {
        item = { ...item, scenario: plan.scenario, status: 'skipped', finish_run_id: null, finish_run: null, mr_url: null, error: '' };
        run = saveRun(runId, { current_index: index, items: withItem(run.items, index, item) });
        continue;
      }

      let finish: FinishRun | null = null;
      if (item.finish_run_id) {
        finish = safeGetFinish(item.finish_run_id);
        if (finish && !finishClosed(finish)) {
          if (finish.status === 'running') {
            run = saveRun(runId, {
              current_index: index,
              status: 'running',
              items: withItem(run.items, index, { ...item, status: 'running', error: '' }),
            });
            const exited = await waitForFinish(finish.id, runId);
            run = requireRun(runId);
            if (runClosed(run)) return toPublic(run);
            finish = exited ?? safeGetFinish(finish.id);
          }
          if (finish?.status === 'complete') {
            item = { ...item, status: 'complete', finish_run: finish, finish_run_id: finish.id, mr_url: finish.mr_url ?? null, error: '' };
            run = saveRun(runId, { current_index: index, items: withItem(run.items, index, item) });
            continue;
          }
          if (finish?.status === 'waiting') {
            item = { ...item, status: 'waiting', finish_run: finish, finish_run_id: finish.id, error: finish.error || '' };
            run = saveRun(runId, { current_index: index, status: 'waiting', items: withItem(run.items, index, item) });
            return toPublic(run);
          }
          if (finish?.status === 'error') {
            item = { ...item, status: 'error', finish_run: finish, finish_run_id: finish.id, error: finish.error || 'Ошибка завершения работ' };
            run = saveRun(runId, { current_index: index, status: 'error', items: withItem(run.items, index, item) });
            return toPublic(run);
          }
        }
        if (finish?.status === 'complete') {
          item = { ...item, status: 'complete', finish_run: finish, finish_run_id: finish.id, mr_url: finish.mr_url ?? null, error: '' };
          run = saveRun(runId, { current_index: index, items: withItem(run.items, index, item) });
          continue;
        }
        if (finish?.status === 'cancelled') {
          item = { ...item, status: 'queued', finish_run: null, finish_run_id: null, mr_url: null, error: '' };
          run = saveRun(runId, { current_index: index, items: withItem(run.items, index, item) });
        }
      }

      item = { ...item, scenario: plan.scenario, status: 'running', finish_run: null, finish_run_id: null, mr_url: null, error: '' };
      run = saveRun(runId, { current_index: index, status: 'running', items: withItem(run.items, index, item) });

      let cleanup;
      try {
        cleanup = await cleanupLinkFilesAndRunBeforeFinish(item.child_task_id);
      } catch (error) {
        return failItem(runId, index, errorMessage(error));
      }
      run = requireRun(runId);
      if (runClosed(run)) return toPublic(run);
      if (!cleanup.ok) {
        const detail = [cleanup.error, cleanup.log].filter(Boolean).join('\n').trim() || 'Ошибка подготовки к завершению';
        return failItem(runId, index, detail, cleanup.log);
      }

      const links = upstreamLinksBlock(run, item.child_task_id);
      let started: FinishRun | null;
      try {
        started = await finishes().start(record.project_id, {
          scenario: plan.scenario as Exclude<MultitaskFinishRepoPlan['scenario'], 'skip'>,
          task_id: item.child_task_id,
          ...(plan.target_branch ? { targetBranch: plan.target_branch } : {}),
          ...(plan.commit_mode ? { commitMode: plan.commit_mode } : {}),
          ...(plan.include_description !== undefined ? { includeDescription: plan.include_description } : {}),
          ...(plan.auto_continue !== undefined ? { autoContinue: plan.auto_continue } : {}),
          skipAutoClose: true,
          ...(links ? { upstreamMrLinks: links } : {}),
        });
      } catch (error) {
        return failItem(runId, index, errorMessage(error));
      }
      run = requireRun(runId);
      if (runClosed(run)) {
        if (started && !finishClosed(started)) await finishes().cancel(started.id, false).catch(() => {});
        return toPublic(run);
      }
      if (!started) return failItem(runId, index, 'Не удалось запустить завершение');

      item = { ...run.items[index], status: 'running', finish_run: started, finish_run_id: started.id, error: '' };
      run = saveRun(runId, { current_index: index, status: 'running', items: withItem(run.items, index, item) });

      let finalFinish: FinishRun | null = started;
      if (started.status === 'running') {
        finalFinish = await waitForFinish(started.id, runId);
        run = requireRun(runId);
        if (runClosed(run)) return toPublic(run);
        if (!finalFinish) finalFinish = safeGetFinish(started.id);
      }
      if (!finalFinish) return failItem(runId, index, 'Завершение репозитория не найдено');
      if (finalFinish.status === 'complete') {
        item = { ...run.items[index], status: 'complete', finish_run: finalFinish, finish_run_id: finalFinish.id, mr_url: finalFinish.mr_url ?? null, error: '' };
        run = saveRun(runId, { current_index: index, items: withItem(run.items, index, item) });
        continue;
      }
      if (finalFinish.status === 'waiting') {
        item = { ...run.items[index], status: 'waiting', finish_run: finalFinish, finish_run_id: finalFinish.id, error: finalFinish.error || '' };
        run = saveRun(runId, { current_index: index, status: 'waiting', items: withItem(run.items, index, item) });
        return toPublic(run);
      }
      if (finalFinish.status === 'error') {
        item = { ...run.items[index], status: 'error', finish_run: finalFinish, finish_run_id: finalFinish.id, error: finalFinish.error || 'Ошибка завершения работ' };
        run = saveRun(runId, { current_index: index, status: 'error', items: withItem(run.items, index, item) });
        return toPublic(run);
      }
      if (finalFinish.status === 'cancelled') {
        item = { ...run.items[index], status: 'error', finish_run: finalFinish, finish_run_id: finalFinish.id, error: finalFinish.error || 'Завершение репозитория отменено' };
        run = saveRun(runId, { current_index: index, status: 'error', items: withItem(run.items, index, item) });
        return toPublic(run);
      }
    }

    run = requireRun(runId);
    if (runClosed(run)) return toPublic(run);
    await secondPassCrossLinks(runId);
    run = requireRun(runId);
    if (runClosed(run)) return toPublic(run);
    return finalizeRun(parentTaskId, runId);
  } finally {
    runningChains.delete(runId);
  }
}

async function secondPassCrossLinks(runId: string): Promise<void> {
  let run = requireRun(runId);
  if (!run.cross_link_mrs) return;
  const mrItems = run.items.filter(item => item.status === 'complete' && !!item.mr_url);
  if (mrItems.length < 2) return;
  const lines = mrItems.map(item => `- ${repoLabel(item.project_id)}: ${item.mr_url}`);
  const early = mrItems.slice(0, -1);
  for (const item of early) {
    run = requireRun(runId);
    if (runClosed(run)) return;
    const original = item.finish_run?.mr_draft?.description ?? '';
    const withoutChain = stripBlock(original, CHAIN_MARKER);
    const nextDescription = appendBlock(withoutChain, CHAIN_MARKER, lines);
    if (nextDescription === original) continue;
    try {
      await taskMrs().updateDescription(item.project_id, item.child_task_id, nextDescription);
    } catch (error) {
      const latest = requireRun(runId);
      const warning = 'Не удалось обновить описание MR ' + (item.mr_url ?? '') + ': ' + errorMessage(error);
      if (!latest.warnings.includes(warning)) saveRun(runId, { warnings: [...latest.warnings, warning] });
    }
  }
}

async function finalizeRun(parentTaskId: string, runId: string): Promise<MultitaskFinishRun> {
  let run = requireRun(runId);
  const warnings = [...run.warnings];
  const addWarning = (message: string) => {
    if (message && !warnings.includes(message)) warnings.push(message);
  };
  const items = run.items.map(item => ({ ...item }));

  for (const item of items) {
    const scenario = item.plan?.scenario ?? item.scenario;
    if (scenario === 'skip' || item.status !== 'complete') continue;
    if (repoClosed(item.child_task_id)) continue;
    try {
      await moduleDependencies.work?.closeWork(item.child_task_id);
    } catch (error) {
      const blockers = (error as { blockers?: { files?: string[] } }).blockers;
      if (blockers?.files?.length) {
        addWarning('Репозиторий ' + repoLabel(item.project_id) + ' не закрыт: есть незакоммиченные файлы (' + blockers.files.length + ')');
      } else {
        addWarning('Не удалось закрыть репозиторий ' + repoLabel(item.project_id) + ': ' + errorMessage(error));
      }
    }
  }

  for (const item of items) {
    const scenario = item.plan?.scenario ?? item.scenario;
    if (scenario !== 'skip' || repoClosed(item.child_task_id)) continue;
    let cleanup;
    try {
      cleanup = await cleanupLinkFilesAndRunBeforeFinish(item.child_task_id);
    } catch (error) {
      addWarning('Не удалось очистить связки ' + repoLabel(item.project_id) + ': ' + errorMessage(error));
      continue;
    }
    if (!cleanup.ok) {
      const detail = cleanup.error || cleanup.log || 'ошибка хука';
      addWarning('Репозиторий ' + repoLabel(item.project_id) + ' не закрыт: ' + detail);
      continue;
    }
    let blockers: { files: string[]; commits: string[] };
    try {
      blockers = moduleDependencies.work?.closeCheck
        ? await moduleDependencies.work.closeCheck(item.child_task_id)
        : { files: [], commits: [] };
    } catch (error) {
      addWarning('Не удалось проверить репозиторий ' + repoLabel(item.project_id) + ': ' + errorMessage(error));
      continue;
    }
    const files = blockers.files?.length ?? 0;
    const commits = blockers.commits?.length ?? 0;
    if (files > 0 || commits > 0) {
      addWarning('Репозиторий ' + repoLabel(item.project_id) + ' пропущен (skip): есть незакоммиченные файлы (' + files + ') или незапушенные коммиты (' + commits + ')');
      continue;
    }
    try {
      await moduleDependencies.work?.closeWork(item.child_task_id);
    } catch (error) {
      addWarning('Не удалось закрыть репозиторий ' + repoLabel(item.project_id) + ': ' + errorMessage(error));
    }
  }

  const allClosed = sortedRecords(parentTaskId).every(record => repoClosed(record.child_task_id));
  if (allClosed) {
    const parent = getTask(parentTaskId);
    if (parent && !parent.closed_at && parent.status !== 'done') {
      try {
        await moduleDependencies.work?.closeWork(parentTaskId);
      } catch (error) {
        addWarning('Не удалось закрыть мультизадачу: ' + errorMessage(error));
      }
    }
    try {
      await removeSharedDir(parentTaskId);
    } catch (error) {
      addWarning('Не удалось удалить общую папку: ' + errorMessage(error));
    }
  }

  const latest = requireRun(runId);
  if (latest.status === 'cancelled') return toPublic(latest);
  const mergedWarnings = [...latest.warnings];
  for (const warning of warnings) if (!mergedWarnings.includes(warning)) mergedWarnings.push(warning);
  run = saveRun(runId, { status: 'complete', items: latest.items, warnings: mergedWarnings });
  return toPublic(run);
}
