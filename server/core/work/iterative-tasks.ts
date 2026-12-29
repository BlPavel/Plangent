/**
 * Iterative task lifecycle and conversion of audit findings into work.
 *
 * Creation prepares the matching workspace (a full branch worktree for code
 * mode or a lightweight detached readonly worktree for report mode), stores
 * the run aggregate and optionally starts Phase 0 immediately.
 */
import { v4 as uuidv4 } from 'uuid';
import type {
  CreateTasksFromFindingsBody,
  IterativeFinding,
  IterativeOutputMode,
  IterativeRun,
  IterativeTaskInput,
  Task,
  Workspace,
} from '../../models';
import { DomainError } from '../../models/domain-error';
import { getProject } from '../projects';
import { createTask, getTask, updateTask } from '../tasks';
import { effectiveGitSettings } from '../settings';
import {
  activeWorkspace,
  createReadonlyWorkspace,
  ensureWorkspaceSetup,
} from '../workspaces';
import { captureTaskBaseCommit } from '../git';
import { broadcast } from '../shared';
import { repositoryInfo } from '../../infrastructure/git/operations';
import {
  AuditReportStore,
  AutoCheckRunner,
  createIterativeRunRecord,
  getIterativeEngine,
  getIterativeRunByTaskId,
  type IterativeEngine,
} from '../execution';
import { createErrand } from './errands';
import { prepareWork } from './start';

const OUTPUT_MODES: readonly IterativeOutputMode[] = ['code', 'report'];
const TARGET_KINDS: readonly CreateTasksFromFindingsBody['targetKind'][] = ['task', 'errand', 'iterative'];
const MAX_GOAL_LENGTH = 100_000;
const MAX_FINDINGS_TEXT = 60_000;

function optionalText(value: unknown, field: string, max = 100_000): string | undefined {
  if (value === undefined || value === null) return undefined;
  if (typeof value !== 'string') throw new DomainError(`Некорректное поле ${field}`, 400);
  const text = value.trim();
  if (text.length > max) throw new DomainError(`Поле ${field} слишком длинное`, 400);
  return text;
}

function requiredGoal(value: unknown): string {
  if (typeof value !== 'string' || !value.trim()) throw new DomainError('Укажите цель итеративной задачи', 400);
  const goal = value.trim();
  if (goal.length > MAX_GOAL_LENGTH) throw new DomainError('Цель итеративной задачи слишком длинная', 400);
  return goal;
}

function integerField(value: unknown, field: string, min: number, max: number, fallback?: number): number {
  if (value === undefined || value === null) {
    if (fallback !== undefined) return fallback;
    throw new DomainError(`Не указано поле ${field}`, 400);
  }
  if (typeof value !== 'number' || !Number.isInteger(value) || value < min || value > max) {
    throw new DomainError(`Некорректное поле ${field}`, 400);
  }
  return value;
}

function booleanField(value: unknown, field: string, fallback = false): boolean {
  if (value === undefined || value === null) return fallback;
  if (typeof value !== 'boolean') throw new DomainError(`Некорректное поле ${field}`, 400);
  return value;
}

function normalizeCheckCommands(value: unknown): string[] {
  if (value === undefined || value === null) return [];
  if (!Array.isArray(value)) throw new DomainError('Поле check_commands должно быть массивом строк', 400);
  if (value.length > 50) throw new DomainError('Слишком много команд проверки', 400);
  const result: string[] = [];
  for (const item of value) {
    if (typeof item !== 'string') throw new DomainError('Команда проверки должна быть строкой', 400);
    const command = item.trim();
    if (command.length > 2000) throw new DomainError('Команда проверки слишком длинная', 400);
    if (command) result.push(command);
  }
  return result;
}

function normalizeBranchField(value: unknown, field: string): string | undefined {
  const text = optionalText(value, field, 500);
  if (text === undefined) return undefined;
  if (!text || /[\r\n\0]/.test(text) || text.startsWith('-') || text.includes('..')) {
    throw new DomainError(`Некорректное поле ${field}`, 400);
  }
  return text;
}

function defaultTaskTitle(goal: string): string {
  const line = goal.split(/\r?\n/).map(item => item.trim()).find(Boolean) ?? 'Итеративная задача';
  return line.slice(0, 100);
}

export interface CreatedIterativeTask {
  task: Task;
  run: IterativeRun;
}

export async function createIterativeTask(
  projectId: string,
  input: IterativeTaskInput,
  engine: IterativeEngine = getIterativeEngine(),
): Promise<CreatedIterativeTask> {
  const project = getProject(projectId);
  if (!project || project.kind !== 'project') throw new DomainError('Project not found', 404);
  if (!input || typeof input !== 'object' || Array.isArray(input)) {
    throw new DomainError('Некорректные данные итеративной задачи', 400);
  }
  const raw = input as unknown as Record<string, unknown>;
  const goal = requiredGoal(raw.goal);
  const maxIterations = integerField(raw.max_iterations, 'max_iterations', 1, 1000);
  const outputMode = (raw.output_mode ?? 'code') as IterativeOutputMode;
  if (!OUTPUT_MODES.includes(outputMode)) throw new DomainError('Некорректный формат результата', 400);
  const constraints = optionalText(raw.constraints, 'constraints', 100_000) ?? '';
  const checkCommands = normalizeCheckCommands(raw.check_commands);
  const maxFixAttempts = integerField(raw.max_fix_attempts, 'max_fix_attempts', 0, 50, 3);
  const maxNoProgress = integerField(raw.max_no_progress, 'max_no_progress', 0, 1000, 2);
  const pauseAfterRecon = booleanField(raw.pause_after_recon, 'pause_after_recon');
  const autoStart = raw.auto_start === undefined || raw.auto_start === null
    ? true
    : booleanField(raw.auto_start, 'auto_start');
  const title = optionalText(raw.title, 'title', 300) || defaultTaskTitle(goal);
  const externalKey = optionalText(raw.external_key, 'external_key', 100) || null;
  const place = raw.place === undefined || raw.place === null ? undefined : raw.place;
  if (place !== undefined && place !== 'new' && place !== 'existing') throw new DomainError('Некорректное поле place', 400);
  const baseBranch = normalizeBranchField(raw.base_branch, 'base_branch');
  const branchName = normalizeBranchField(raw.branch_name, 'branch_name');
  const branch = normalizeBranchField(raw.branch, 'branch');

  const task = createTask({
    project_id: projectId,
    kind: 'iterative',
    title,
    external_key: externalKey,
    description: goal,
  });
  broadcast({ type: 'task_updated', taskId: task.id, projectId });

  let workspace: Workspace;
  if (outputMode === 'code') {
    await prepareWork(task.id, {
      ...(place ? { place } : {}),
      ...(baseBranch ? { base_branch: baseBranch } : {}),
      ...(branchName ? { branch_name: branchName } : {}),
      ...(branch ? { branch } : {}),
    });
    const active = activeWorkspace(task.id);
    if (!active) throw new DomainError('Не удалось подготовить рабочее место', 409);
    workspace = active;
    void ensureWorkspaceSetup(task.id).catch(() => {});
    await captureTaskBaseCommit(task.id);
  } else {
    const baseRef = baseBranch
      || effectiveGitSettings(project.id).values.base_branch
      || (await repositoryInfo(project.repo_path))?.branch
      || '';
    if (!baseRef || /[\r\n\0]/.test(baseRef) || baseRef.startsWith('-') || baseRef.includes('..')) {
      throw new DomainError('Выберите базовую ветку', 400);
    }
    workspace = await createReadonlyWorkspace(task.id, { baseRef });
    updateTask(task.id, { base_branch: baseRef });
    await captureTaskBaseCommit(task.id);
  }

  const baseCommit = getTask(task.id)?.base_commit
    ?? (await repositoryInfo(workspace.path))?.head
    ?? null;
  if (!baseCommit) throw new DomainError('Не удалось определить базовый коммит задачи', 409);

  const commands = outputMode === 'code'
    ? AutoCheckRunner.resolveCheckCommands(checkCommands, [], [], 'code')
    : [];
  const now = new Date().toISOString();
  const run: IterativeRun = {
    id: uuidv4(),
    taskId: task.id,
    projectId,
    goal,
    outputMode,
    constraints,
    extractedConstraints: '',
    checkCommands: commands,
    baselineChecks: [],
    maxIterations,
    maxFixAttempts,
    maxNoProgress,
    pauseAfterRecon,
    status: 'idle',
    phase: 'reconnaissance',
    currentIteration: 0,
    noProgressCount: 0,
    pauseRequested: false,
    orchestratorSessionId: null,
    baseCommit,
    activeCheckpointSha: null,
    finalSummary: null,
    stopReason: null,
    finalReviewSessionId: null,
    finalReviewSummary: null,
    directions: [],
    iterations: [],
    findings: [],
    checkedAreas: [],
    createdAt: now,
    updatedAt: now,
  };
  createIterativeRunRecord(run);

  if (autoStart) await engine.start(run.id);
  return {
    task: getTask(task.id) ?? task,
    run: engine.getRun(run.id) ?? run,
  };
}

function formatFinding(finding: IterativeFinding, index: number): string {
  const lines: string[] = [];
  lines.push(`## ${index + 1}. ${finding.title}`);
  lines.push('');
  lines.push(`- Категория: ${finding.category || '—'}`);
  lines.push(`- Приоритет: ${finding.severity}`);
  lines.push(`- Идентификатор находки: ${finding.id}`);
  const locations = (finding.locations ?? []).map(location => {
    const start = location.startLine !== undefined ? `:${location.startLine}` : '';
    const end = location.endLine !== undefined ? `-${location.endLine}` : '';
    return `${location.file}${start}${end}`;
  }).filter(Boolean);
  if (locations.length) lines.push(`- Где: ${locations.join(', ')}`);
  if (finding.description?.trim()) {
    lines.push('');
    lines.push(finding.description.trim());
  }
  if (finding.recommendation?.trim()) {
    lines.push('');
    lines.push(`Рекомендация: ${finding.recommendation.trim()}`);
  }
  return lines.join('\n');
}

function findingsText(task: Task, findings: readonly IterativeFinding[]): string {
  const chunks = [
    `Находки из отчёта задачи ${task.key}${task.title ? ` «${task.title}»` : ''}:`,
    '',
    ...findings.map((finding, index) => formatFinding(finding, index)),
  ];
  return chunks.join('\n\n').slice(0, MAX_FINDINGS_TEXT);
}

export async function createTasksFromFindings(
  projectId: string,
  taskId: string,
  body: CreateTasksFromFindingsBody,
  engine: IterativeEngine = getIterativeEngine(),
): Promise<CreatedIterativeTask> {
  const project = getProject(projectId);
  if (!project || project.kind !== 'project') throw new DomainError('Project not found', 404);
  const sourceTask = getTask(taskId);
  if (!sourceTask || sourceTask.project_id !== projectId) throw new DomainError('Task not found', 404);
  if (!body || typeof body !== 'object' || Array.isArray(body)) {
    throw new DomainError('Некорректные данные создания задач из находок', 400);
  }
  const raw = body as unknown as Record<string, unknown>;
  if (!Array.isArray(raw.findingIds) || !raw.findingIds.length) {
    throw new DomainError('Не выбраны находки для преобразования', 400);
  }
  const findingIds = [...new Set(raw.findingIds.map(id => {
    if (typeof id !== 'string' || !id.trim()) throw new DomainError('Некорректный идентификатор находки', 400);
    return id.trim();
  }))];
  const targetKind = raw.targetKind as CreateTasksFromFindingsBody['targetKind'];
  if (!TARGET_KINDS.includes(targetKind)) throw new DomainError('Некорректный тип создаваемой задачи', 400);
  const titleOverride = optionalText(raw.title, 'title', 300);
  const baseBranch = normalizeBranchField(raw.base_branch, 'base_branch');

  const run = getIterativeRunByTaskId(taskId) ?? engine.getRun(taskId);
  if (!run || run.taskId !== taskId || run.projectId !== projectId) {
    throw new DomainError('Итеративный прогон не найден', 404);
  }
  if (run.outputMode !== 'report') throw new DomainError('Создание задач доступно только по отчёту', 409);
  const byId = new Map(run.findings.map(finding => [finding.id, finding]));
  const missing = findingIds.filter(id => !byId.has(id));
  if (missing.length) throw new DomainError(`Находка не найдена: ${missing.join(', ')}`, 400);
  const selected = run.findings.filter(finding => findingIds.includes(finding.id));
  const text = findingsText(sourceTask, selected);
  const title = titleOverride || (selected.length === 1 ? selected[0].title.slice(0, 300) : `Находки из ${sourceTask.key}`);

  let createdTask: Task;
  if (targetKind === 'task') {
    const created = createTask({
      project_id: projectId,
      kind: 'task',
      title,
      description: text,
    });
    createdTask = baseBranch ? (updateTask(created.id, { base_branch: baseBranch }) ?? created) : created;
  } else if (targetKind === 'errand') {
    const created = await createErrand(projectId, {
      title,
      text,
      ...(baseBranch ? { base_branch: baseBranch } : {}),
    });
    createdTask = created.task;
  } else {
    const created = await createIterativeTask(projectId, {
      title,
      goal: text,
      max_iterations: 5,
      ...(baseBranch ? { base_branch: baseBranch } : {}),
      auto_start: false,
    }, engine);
    createdTask = created.task;
  }

  const updatedRun = AuditReportStore.markFindingsConverted(run.id, findingIds, [createdTask.id]);
  return { task: getTask(createdTask.id) ?? createdTask, run: updatedRun };
}
