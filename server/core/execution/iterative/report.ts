/**
 * Audit report storage and materialization for read-only iterative tasks.
 *
 * Structured findings and checked areas live in SQLite (through the execution
 * repository), while a human-readable Markdown artifact is kept in sync at
 * `.plangent/<taskKey>/iterative-report.md` after every report change.
 */
import fs from 'node:fs';
import path from 'node:path';
import type {
  IterativeCheckedArea,
  IterativeFinding,
  IterativeFindingLocation,
  IterativeRun,
} from '@contracts';
import { DomainError } from '../../../models/domain-error';
import * as repository from '../../../infrastructure/db/repositories/execution/iterative';
import { getProject } from '../../projects';
import { getIterativeReportPath, getTask, materializeIterativeReport } from '../../tasks';

const SEVERITIES: readonly IterativeFinding['severity'][] = ['critical', 'high', 'medium', 'low', 'info'];
const FINDING_STATUSES: readonly IterativeFinding['status'][] = ['open', 'converted', 'dismissed'];
const SEVERITY_LABELS: Record<IterativeFinding['severity'], string> = {
  critical: 'критический',
  high: 'высокий',
  medium: 'средний',
  low: 'низкий',
  info: 'информационный',
};
const FINDING_STATUS_LABELS: Record<IterativeFinding['status'], string> = {
  open: 'открыта',
  converted: 'преобразована в задачи',
  dismissed: 'отклонена',
};
const MAX_REPORT_TEXT = 500_000;
const MAX_TARGET_PATH = 4096;

function invalid(message: string): never {
  throw new DomainError(message, 400);
}

export interface IterationReportInput {
  findings?: IterativeFinding[];
  checkedAreas?: IterativeCheckedArea[];
}

export interface PublishReportInput {
  /** Consolidated executive summary (Markdown, may contain Mermaid diagrams). */
  summary: string;
  /** Deduplicated findings replacing the run's findings; omitted keeps the current set. */
  findings?: IterativeFinding[];
  /** Checked areas replacing the run's set; omitted keeps the current set. */
  checkedAreas?: IterativeCheckedArea[];
}

export interface ExportReportOptions {
  /** Restricts the generated Markdown to the listed findings; omitted exports the whole report. */
  findingIds?: string[];
  /** Optional destination file (relative to the project or absolute); must end with `.md`. */
  targetPath?: string;
}

export interface ExportReportResult {
  markdown: string;
  savedPath?: string;
}

export interface RenderedReport {
  markdown: string;
  path: string;
}

function requireRun(runId: string): IterativeRun {
  if (typeof runId !== 'string' || !runId.trim()) invalid('Не указан идентификатор итеративного прогона');
  const run = repository.getIterativeRun(runId);
  if (!run) throw new DomainError('Итеративный прогон не найден', 404);
  return run;
}

function normalizeLocation(value: IterativeFindingLocation): IterativeFindingLocation {
  if (!value || typeof value !== 'object') invalid('Некорректная ссылка на файл в находке');
  const file = typeof value.file === 'string' ? value.file.trim() : '';
  if (!file) invalid('У находки отсутствует путь к файлу');
  const location: IterativeFindingLocation = { file };
  if (value.startLine !== undefined) {
    if (typeof value.startLine !== 'number' || !Number.isInteger(value.startLine) || value.startLine < 1)
      invalid('Некорректный номер строки в находке');
    location.startLine = value.startLine;
  }
  if (value.endLine !== undefined) {
    if (typeof value.endLine !== 'number' || !Number.isInteger(value.endLine) || value.endLine < 1)
      invalid('Некорректный номер строки в находке');
    if (location.startLine !== undefined && value.endLine < location.startLine)
      invalid('Конец диапазона строк находки раньше начала');
    location.endLine = value.endLine;
  }
  return location;
}

function normalizeFinding(value: IterativeFinding, index: number): IterativeFinding {
  if (!value || typeof value !== 'object') invalid(`Некорректная находка #${index + 1}`);
  const id = typeof value.id === 'string' ? value.id.trim() : '';
  if (!id) invalid(`У находки #${index + 1} отсутствует идентификатор`);
  const title = typeof value.title === 'string' ? value.title.trim() : '';
  if (!title) invalid(`У находки ${id} отсутствует название`);
  const locations = Array.isArray(value.locations) ? value.locations.map(normalizeLocation) : [];
  const linkedTaskIds = Array.isArray(value.linkedTaskIds)
    ? [...new Set(value.linkedTaskIds
      .filter((taskId): taskId is string => typeof taskId === 'string' && !!taskId.trim())
      .map(taskId => taskId.trim()))]
    : [];
  return {
    id,
    iterationId: value.iterationId ?? null,
    title,
    category: typeof value.category === 'string' ? value.category.trim() : '',
    severity: SEVERITIES.includes(value.severity) ? value.severity : 'info',
    locations,
    description: typeof value.description === 'string' ? value.description : '',
    recommendation: typeof value.recommendation === 'string' ? value.recommendation : '',
    status: FINDING_STATUSES.includes(value.status) ? value.status : 'open',
    linkedTaskIds,
    createdAt: typeof value.createdAt === 'string' && value.createdAt.trim() ? value.createdAt : new Date().toISOString(),
  };
}

function normalizeCheckedArea(value: IterativeCheckedArea, index: number): IterativeCheckedArea {
  if (!value || typeof value !== 'object') invalid(`Некорректная проверенная зона #${index + 1}`);
  const id = typeof value.id === 'string' ? value.id.trim() : '';
  if (!id) invalid(`У проверенной зоны #${index + 1} отсутствует идентификатор`);
  const area = typeof value.area === 'string' ? value.area.trim() : '';
  if (!area) invalid(`У проверенной зоны ${id} отсутствует название`);
  return { id, area, note: typeof value.note === 'string' ? value.note : '' };
}

function mergeFindingMetadata(
  base: IterativeFinding,
  incoming: IterativeFinding,
): Pick<IterativeFinding, 'linkedTaskIds' | 'status'> {
  const linkedTaskIds = [...new Set([...(base.linkedTaskIds ?? []), ...(incoming.linkedTaskIds ?? [])])];
  const status: IterativeFinding['status'] = base.status === 'converted' || incoming.status === 'converted'
    ? 'converted'
    : base.status === 'dismissed' || incoming.status === 'dismissed'
      ? 'dismissed'
      : incoming.status;
  return { linkedTaskIds, status };
}

function combineFinding(base: IterativeFinding, incoming: IterativeFinding): IterativeFinding {
  return { ...incoming, ...mergeFindingMetadata(base, incoming) };
}

function normalizeText(value: string | undefined): string {
  return (value ?? '').trim().toLowerCase().replace(/\s+/g, ' ');
}

function findingSignature(finding: IterativeFinding): string {
  const locations = (finding.locations ?? [])
    .map(location => `${normalizeText(location.file)}:${location.startLine ?? ''}:${location.endLine ?? ''}`)
    .sort()
    .join('|');
  return [normalizeText(finding.title), normalizeText(finding.category), locations].join('\u0000');
}

function dedupeFindings(findings: IterativeFinding[], existing: readonly IterativeFinding[] = []): IterativeFinding[] {
  const existingById = new Map(existing.map(item => [item.id, item]));
  const byId = new Map<string, IterativeFinding>();
  for (const finding of findings) {
    const previous = existingById.get(finding.id);
    const merged = previous ? combineFinding(previous, finding) : finding;
    const current = byId.get(finding.id);
    byId.set(finding.id, current ? combineFinding(current, merged) : merged);
  }
  const unique: IterativeFinding[] = [];
  const bySignature = new Map<string, number>();
  for (const finding of byId.values()) {
    const signature = findingSignature(finding);
    const index = bySignature.get(signature);
    if (index === undefined) {
      bySignature.set(signature, unique.length);
      unique.push(finding);
    } else {
      unique[index] = { ...unique[index], ...mergeFindingMetadata(unique[index], finding) };
    }
  }
  return unique;
}

function areaSignature(area: IterativeCheckedArea): string {
  return normalizeText(area.area);
}

function dedupeCheckedAreas(areas: IterativeCheckedArea[]): IterativeCheckedArea[] {
  const byId = new Map<string, IterativeCheckedArea>();
  for (const area of areas) {
    const current = byId.get(area.id);
    byId.set(area.id, current && !area.note.trim() ? { ...area, note: current.note } : area);
  }
  const unique: IterativeCheckedArea[] = [];
  const bySignature = new Map<string, number>();
  for (const area of byId.values()) {
    const signature = areaSignature(area);
    const index = bySignature.get(signature);
    if (index === undefined) {
      bySignature.set(signature, unique.length);
      unique.push(area);
    } else {
      const first = unique[index];
      const notes = [...new Set([first.note.trim(), area.note.trim()].filter(Boolean))];
      unique[index] = { ...first, note: notes.join('\n') };
    }
  }
  return unique;
}

function oneLine(value: string | null | undefined): string {
  return typeof value === 'string' ? value.replace(/\s+/g, ' ').trim() : '';
}

function formatLocation(location: IterativeFindingLocation): string {
  const file = typeof location?.file === 'string' ? location.file.trim() : '';
  if (!file) return '';
  const start = typeof location.startLine === 'number' ? location.startLine : undefined;
  const end = typeof location.endLine === 'number' ? location.endLine : undefined;
  if (start !== undefined && end !== undefined && end > start) return `${file}:${start}-${end}`;
  if (start !== undefined) return `${file}:${start}`;
  if (end !== undefined) return `${file}:${end}`;
  return file;
}

/**
 * Renders the Markdown representation of a report run, either whole or
 * restricted to a subset of findings. Summary Markdown and Mermaid diagrams
 * are kept verbatim.
 */
export function renderReportMarkdown(run: IterativeRun, findingIds?: readonly string[]): string {
  if (!run || typeof run !== 'object') invalid('Итеративный прогон не найден');
  if (findingIds !== undefined && !Array.isArray(findingIds)) invalid('Список находок должен быть массивом');
  const findings = Array.isArray(run.findings) ? run.findings : [];
  let selected = findings;
  if (findingIds !== undefined) {
    const ids = [...new Set(findingIds)];
    for (const id of ids) {
      if (typeof id !== 'string' || !id.trim()) invalid('Некорректный идентификатор находки');
    }
    const known = new Set(findings.map(finding => finding.id));
    const missing = ids.filter(id => !known.has(id));
    if (missing.length) invalid(`Находка не найдена: ${missing.join(', ')}`);
    const chosen = new Set(ids);
    selected = findings.filter(finding => chosen.has(finding.id));
  }

  const goal = oneLine(run.goal) || 'Без названия';
  const summary = typeof run.finalSummary === 'string' ? run.finalSummary.trim() : '';
  const areas = Array.isArray(run.checkedAreas) ? run.checkedAreas : [];
  const lines: string[] = [];
  lines.push(`# Отчёт по задаче: ${goal}`, '');
  lines.push('## Общее резюме', '');
  lines.push(summary || '_Итоговое резюме ещё не сформировано._', '');
  lines.push(`## Находки (${selected.length})`, '');
  if (!selected.length) {
    lines.push('_Находки не зафиксированы._', '');
  }
  selected.forEach((finding, index) => {
    lines.push(`### ${index + 1}. ${oneLine(finding.title)}`, '');
    lines.push(`- **ID:** ${finding.id}`);
    lines.push(`- **Категория:** ${oneLine(finding.category) || '—'}`);
    const severity = SEVERITIES.includes(finding.severity) ? finding.severity : 'info';
    lines.push(`- **Приоритет:** ${SEVERITY_LABELS[severity]} (${severity})`);
    const status = FINDING_STATUSES.includes(finding.status) ? finding.status : 'open';
    const linked = (finding.linkedTaskIds ?? []).filter(Boolean);
    lines.push(`- **Статус:** ${FINDING_STATUS_LABELS[status]}${linked.length ? ` — задачи: ${linked.join(', ')}` : ''}`);
    const locations = (finding.locations ?? [])
      .map(formatLocation)
      .filter(Boolean)
      .map(location => '`' + location.replace(/`/g, "'") + '`');
    if (locations.length) lines.push(`- **Где:** ${locations.join(', ')}`);
    lines.push('', (finding.description ?? '').trim() || '—', '');
    lines.push(`**Рекомендация:** ${(finding.recommendation ?? '').trim() || '—'}`, '');
  });
  lines.push(`## Проверено — проблем не найдено (${areas.length})`, '');
  if (!areas.length) {
    lines.push('_Проверенные зоны не зафиксированы._');
  } else {
    for (const area of areas) {
      const note = (area.note ?? '').trim();
      lines.push(`- **${oneLine(area.area) || '—'}**${note ? ` — ${note}` : ''}`);
    }
  }
  return lines.join('\n') + '\n';
}

function reportContext(run: IterativeRun): { task: NonNullable<ReturnType<typeof getTask>>; project: NonNullable<ReturnType<typeof getProject>> } {
  const task = getTask(run.taskId);
  if (!task) throw new DomainError('Задача итеративного прогона не найдена', 404);
  const project = getProject(task.project_id);
  if (!project) throw new DomainError('Проект задачи не найден', 404);
  return { task, project };
}

function writeReportArtifact(run: IterativeRun): RenderedReport {
  const { task, project } = reportContext(run);
  const markdown = renderReportMarkdown(run);
  materializeIterativeReport(task, project.repo_path, markdown);
  return { markdown, path: getIterativeReportPath(project.repo_path, task.key) };
}

function materializeIfReport(run: IterativeRun): void {
  if (run.outputMode !== 'report') return;
  writeReportArtifact(run);
}

/** Persists intermediate findings and checked areas reported by an iteration and refreshes the artifact. */
export function saveIterationFindings(
  runId: string,
  findings: readonly IterativeFinding[],
  checkedAreas: readonly IterativeCheckedArea[] = [],
): IterativeRun {
  const run = requireRun(runId);
  if (!Array.isArray(findings)) invalid('Список находок должен быть массивом');
  if (!Array.isArray(checkedAreas)) invalid('Список проверенных зон должен быть массивом');
  const normalizedFindings = dedupeFindings(findings.map(normalizeFinding), run.findings);
  const normalizedAreas = dedupeCheckedAreas(checkedAreas.map(normalizeCheckedArea));
  if (!normalizedFindings.length && !normalizedAreas.length) return run;
  let updated = run;
  if (normalizedFindings.length) {
    updated = repository.addIterativeFindings(runId, normalizedFindings) ?? updated;
  }
  if (normalizedAreas.length) {
    updated = repository.addIterativeCheckedAreas(runId, normalizedAreas) ?? updated;
  }
  materializeIfReport(updated);
  return updated;
}

/**
 * Publishes the consolidated audit report: stores the summary, replaces the
 * findings and checked areas with deduplicated lists and rewrites the Markdown
 * artifact. Existing conversion status and linked tasks are preserved.
 */
export function publishConsolidatedReport(runId: string, input: PublishReportInput): IterativeRun {
  const run = requireRun(runId);
  if (!input || typeof input !== 'object') invalid('Некорректные данные отчёта');
  if (typeof input.summary !== 'string') invalid('Не указано резюме отчёта');
  if (input.summary.length > MAX_REPORT_TEXT) invalid('Резюме отчёта слишком длинное');
  if (input.findings !== undefined && !Array.isArray(input.findings)) invalid('Список находок должен быть массивом');
  if (input.checkedAreas !== undefined && !Array.isArray(input.checkedAreas)) invalid('Список проверенных зон должен быть массивом');
  const sourceFindings = input.findings === undefined ? run.findings : input.findings;
  const sourceAreas = input.checkedAreas === undefined ? run.checkedAreas : input.checkedAreas;
  const findings = dedupeFindings(sourceFindings.map(normalizeFinding), run.findings);
  const checkedAreas = dedupeCheckedAreas(sourceAreas.map(normalizeCheckedArea));
  repository.updateIterativeRun(runId, { finalSummary: input.summary });
  repository.consolidateIterativeFindings(runId, findings);
  repository.consolidateIterativeCheckedAreas(runId, checkedAreas);
  const updated = requireRun(runId);
  materializeIfReport(updated);
  return updated;
}

/** Synchronously materializes the full report into `.plangent/<taskKey>/iterative-report.md`. */
export function materializeReport(runId: string): RenderedReport {
  return writeReportArtifact(requireRun(runId));
}

function resolveReportTarget(repoPath: string, targetPath: string): string {
  if (typeof targetPath !== 'string') invalid('Недопустимый путь сохранения отчёта');
  const raw = targetPath.trim();
  if (!raw || raw.length > MAX_TARGET_PATH || /[\x00-\x1f\x7f]/.test(raw))
    invalid('Недопустимый путь сохранения отчёта');
  const projectRoot = path.resolve(repoPath);
  let resolved: string;
  if (path.isAbsolute(raw)) {
    resolved = path.resolve(raw);
  } else {
    resolved = path.resolve(projectRoot, raw);
    const relative = path.relative(projectRoot, resolved);
    if (!relative || relative.startsWith('..') || path.isAbsolute(relative))
      invalid('Относительный путь сохранения должен находиться внутри проекта');
  }
  if (!/\.md$/i.test(resolved)) invalid('Отчёт можно сохранить только в файл .md');
  if (resolved.split(/[\\/]+/).some(segment => segment.toLowerCase() === '.git'))
    invalid('Нельзя сохранять отчёт внутри .git');
  const base = path.basename(resolved);
  if (!base || base === '.' || base === '..' || /[. ]$/.test(base)
    || /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)/i.test(base))
    invalid('Недопустимое имя файла отчёта');
  try {
    if (fs.existsSync(resolved) && fs.statSync(resolved).isDirectory())
      invalid('Путь сохранения отчёта указывает на папку');
    fs.mkdirSync(path.dirname(resolved), { recursive: true });
  } catch (error) {
    if (error instanceof DomainError) throw error;
    throw new DomainError('Не удалось подготовить папку для сохранения отчёта', 400);
  }
  return resolved;
}

/**
 * Generates the Markdown export (whole report or selected findings) and,
 * when `targetPath` is supplied, writes it to a validated `.md` file on disk.
 */
export function exportReport(runId: string, options: ExportReportOptions = {}): ExportReportResult {
  const run = requireRun(runId);
  if (!options || typeof options !== 'object') invalid('Некорректные параметры экспорта отчёта');
  const markdown = renderReportMarkdown(run, options.findingIds);
  if (options.targetPath === undefined) return { markdown };
  const { project } = reportContext(run);
  const savedPath = resolveReportTarget(project.repo_path, options.targetPath);
  try {
    fs.writeFileSync(savedPath, markdown, 'utf8');
  } catch {
    throw new DomainError('Не удалось сохранить отчёт по указанному пути', 400);
  }
  return { markdown, savedPath };
}

/**
 * Atomically marks findings as converted and links them to created task ids.
 * The repository transaction stores the status and links together; the report
 * artifact is refreshed afterwards.
 */
export function markFindingsConverted(
  runId: string,
  findingIds: readonly string[],
  linkedTaskIds: string | readonly string[],
): IterativeRun {
  const run = requireRun(runId);
  if (!Array.isArray(findingIds) || !findingIds.length) invalid('Не выбраны находки для преобразования');
  const ids = [...new Set(findingIds.map(id => (typeof id === 'string' ? id.trim() : '')))];
  if (ids.some(id => !id)) invalid('Некорректный идентификатор находки');
  const known = new Set(run.findings.map(finding => finding.id));
  const missing = ids.filter(id => !known.has(id));
  if (missing.length) invalid(`Находка не найдена: ${missing.join(', ')}`);
  const rawTaskIds: readonly unknown[] = typeof linkedTaskIds === 'string'
    ? [linkedTaskIds]
    : Array.isArray(linkedTaskIds) ? linkedTaskIds : [];
  const taskIds = [...new Set(rawTaskIds
    .filter((taskId): taskId is string => typeof taskId === 'string' && !!taskId.trim())
    .map(taskId => taskId.trim()))];
  if (!taskIds.length) invalid('Не указаны созданные задачи');
  const updated = repository.markFindingsConverted(runId, ids, taskIds);
  if (!updated) throw new DomainError('Итеративный прогон не найден', 404);
  materializeIfReport(updated);
  return updated;
}

export const AuditReportStore = {
  saveIterationFindings,
  publishConsolidatedReport,
  renderReportMarkdown,
  materializeReport,
  exportReport,
  markFindingsConverted,
};
