/**
 * Deterministic automatic checks for the iterative loop (Levels 0–1).
 *
 * Level 0 runs the frozen check commands through the shared heavy-slot queue
 * without any model tokens. Level 1 inspects the worktree diff for common
 * cheating patterns (disabled/deleted tests, edited benchmark files), also
 * without tokens. Neither level grants agents access to Git writes.
 */
import type { IterativeCheckCommand, IterativeCheckResult, IterativeOutputMode } from '@contracts';
import { DomainError } from '../../../models/domain-error';
import { runCommand } from '../../../infrastructure/commands/adapter';
import { taskWorktreeChanges } from '../../../infrastructure/git/operations';

export type CheckCommandInput = IterativeCheckCommand | string;

export interface RunChecksOptions {
  owner?: string;
  timeoutMs?: number;
  slotLimit?: number;
}

export interface BaselineComparison {
  allPassed: boolean;
  testsFailed: boolean;
  effectImproved: boolean;
  effectSummary: string;
}

export const AUTO_CHECK_OWNER = 'iterative-checks';
const DEFAULT_TIMEOUT_MS = 20 * 60_000;
const MIN_QUEUE_TIMEOUT_MS = 10 * 60_000;
const COMMAND_KINDS: IterativeCheckCommand['kind'][] = ['test', 'benchmark', 'lint', 'typecheck', 'custom'];
const BUILD_CHECK_ID = `${AUTO_CHECK_OWNER}-`;

function inferCommandKind(command: string): IterativeCheckCommand['kind'] {
  const lower = command.toLowerCase();
  if (/\b(?:bench|benchmark|benches|perf|hyperfine|mitata|tinybench)\b/.test(lower)) return 'benchmark';
  if (/\b(?:eslint|biome|clippy|lint|stylelint)\b/.test(lower) || /\bprettier\s+--check\b/.test(lower)) return 'lint';
  if (/\b(?:tsc|vue-tsc|typecheck|type-check)\b/.test(lower)) return 'typecheck';
  if (/\b(?:test|vitest|jest|mocha|pytest|ava|tap|jasmine|playwright)\b/.test(lower)) return 'test';
  return 'custom';
}

function normalizeCommands(
  items: readonly CheckCommandInput[] | null | undefined,
  source: IterativeCheckCommand['source'],
): IterativeCheckCommand[] {
  if (!items || !items.length) return [];
  const result: IterativeCheckCommand[] = [];
  let position = 0;
  for (const item of items) {
    position += 1;
    if (typeof item === 'string') {
      const command = item.trim();
      if (!command) continue;
      result.push({
        id: `${BUILD_CHECK_ID}${source}-${position}`,
        label: command.length > 80 ? command.slice(0, 77) + '...' : command,
        command,
        kind: inferCommandKind(command),
        heavy: true,
        source,
      });
      continue;
    }
    if (!item || typeof item !== 'object' || typeof item.command !== 'string' || !item.command.trim()) continue;
    const command = item.command.trim();
    result.push({
      id: typeof item.id === 'string' && item.id.trim() ? item.id.trim() : `${BUILD_CHECK_ID}${source}-${position}`,
      label: typeof item.label === 'string' && item.label.trim() ? item.label.trim() : command,
      command,
      kind: COMMAND_KINDS.includes(item.kind) ? item.kind : inferCommandKind(command),
      heavy: typeof item.heavy === 'boolean' ? item.heavy : true,
      source,
    });
  }
  return result;
}

/**
 * Chooses the frozen check command set: explicit developer commands beat
 * project checks, which beat commands selected by the orchestrator on Phase 0.
 * Report-mode tasks never run automatic checks.
 */
export function resolveCheckCommands(
  explicitCommands: readonly CheckCommandInput[] | null | undefined,
  projectCommands?: readonly CheckCommandInput[] | null,
  reconCommands?: readonly CheckCommandInput[] | null,
  outputMode: IterativeOutputMode | { outputMode?: IterativeOutputMode } = 'code',
): IterativeCheckCommand[] {
  const mode = typeof outputMode === 'object' && outputMode ? outputMode.outputMode ?? 'code' : outputMode;
  if (mode === 'report') return [];
  const developer = normalizeCommands(explicitCommands, 'developer');
  if (developer.length) return developer;
  const project = normalizeCommands(projectCommands, 'project');
  if (project.length) return project;
  return normalizeCommands(reconCommands, 'orchestrator');
}

function parseNumeric(value: string): number | undefined {
  const parsed = Number(value.replace(/[,_]/g, ''));
  return Number.isFinite(parsed) ? parsed : undefined;
}

const UNIT_DIRECTION: [RegExp, 'higher_is_better' | 'lower_is_better', string][] = [
  [/^(?:ops\/sec(?:ond)?|ops|hz|rps|qps)$/i, 'higher_is_better', 'ops_per_sec'],
  [/^(?:ms|msec|milliseconds?)$/i, 'lower_is_better', 'duration_ms'],
  [/^(?:s|sec|secs|seconds?)$/i, 'lower_is_better', 'duration_s'],
  [/^(?:us|µs|usec|microseconds?)$/i, 'lower_is_better', 'duration_us'],
  [/^(?:ns|nsec|nanoseconds?)$/i, 'lower_is_better', 'duration_ns'],
  [/^(?:kb)$/i, 'lower_is_better', 'memory_kb'],
  [/^(?:mb)$/i, 'lower_is_better', 'memory_mb'],
  [/^(?:gb)$/i, 'lower_is_better', 'memory_gb'],
  [/^(?:bytes?|b)$/i, 'lower_is_better', 'size_bytes'],
];

function unitInfo(unit: string): { direction: 'higher_is_better' | 'lower_is_better'; key: string } | undefined {
  const found = UNIT_DIRECTION.find(([pattern]) => pattern.test(unit));
  return found ? { direction: found[1], key: found[2] } : undefined;
}

function sanitizeMetricKey(raw: string, fallback: string): string {
  const cleaned = raw
    .replace(/\([^)]*\)/g, ' ')
    .replace(/[^A-Za-z0-9_.-]+/g, '_')
    .replace(/^_+|_+$/g, '')
    .toLowerCase();
  return cleaned || fallback;
}

/** Direction inferred from a metric name when the result carries no explicit one. */
export function inferMetricDirection(metric: string): 'higher_is_better' | 'lower_is_better' | undefined {
  const key = metric.toLowerCase();
  if (/(?:error|fail|miss|loss|drop)/.test(key)) return 'lower_is_better';
  if (/(?:ops|throughput|score|fps|hz|rps|qps|coverage|success|speed|hits?)/.test(key)) return 'higher_is_better';
  if (/(?:time|duration|latency|delay|cost|overhead|memory|heap|size|bytes|cpu|elapsed|_ms|_us|_ns|_sec|seconds?)/.test(key)) return 'lower_is_better';
  if (/rate/.test(key)) return 'higher_is_better';
  return undefined;
}

function metricDirectionFor(
  baseline: IterativeCheckResult,
  current: IterativeCheckResult,
  metric: string,
): 'higher_is_better' | 'lower_is_better' {
  return current.metricDirection ?? baseline.metricDirection ?? inferMetricDirection(metric) ?? 'higher_is_better';
}

export interface ParsedCheckMetrics {
  metrics: Record<string, number>;
  metricDirection?: 'higher_is_better' | 'lower_is_better';
}

/**
 * Extracts numeric metrics from structured `PLANGENT_METRIC name=value` lines
 * or common benchmark output lines. Unknown noise is left alone.
 */
export function parseCheckMetrics(output: string): ParsedCheckMetrics {
  const text = typeof output === 'string' ? output : '';
  const metrics: Record<string, number> = {};
  let explicitDirection: 'higher_is_better' | 'lower_is_better' | undefined;
  const directionMatch = /^\s*PLANGENT_METRIC_DIRECTION\s*[:=]?\s*(higher_is_better|lower_is_better)\s*$/mi.exec(text);
  if (directionMatch) explicitDirection = directionMatch[1].toLowerCase() as 'higher_is_better' | 'lower_is_better';

  const structured = /^\s*PLANGENT_METRIC\s+([^\s=]+)\s*=\s*(-?[\d][\d,_]*(?:\.\d+)?(?:[eE][+-]?\d+)?)\s*$/gm;
  for (let match = structured.exec(text); match; match = structured.exec(text)) {
    const value = parseNumeric(match[2]);
    if (value !== undefined) metrics[match[1]] = value;
  }

  if (Object.keys(metrics).length === 0) {
    const rawDirections: ('higher_is_better' | 'lower_is_better')[] = [];
    for (const rawLine of text.split(/\r?\n/)) {
      const line = rawLine.trim();
      if (!line) continue;
      if (line.startsWith('{') && line.endsWith('}')) {
        try {
          const parsed: unknown = JSON.parse(line);
          if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
            for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
              if (typeof value === 'number' && Number.isFinite(value)) metrics[key] = value;
            }
            continue;
          }
        } catch { /* not a JSON metric line */ }
      }
      const numberFirst = /^(-?[\d][\d,_]*(?:\.\d+)?)\s*(ops\/sec(?:ond)?|ops|hz|rps|qps|ms|us|µs|ns|s|sec(?:onds)?|kb|mb|gb|bytes?|b)\b/i.exec(line);
      if (numberFirst) {
        const value = parseNumeric(numberFirst[1]);
        const info = unitInfo(numberFirst[2]);
        if (value !== undefined && info) {
          metrics[info.key] = value;
          rawDirections.push(info.direction);
          continue;
        }
      }
      const unitFirst = /^(ops\/sec(?:ond)?|ops|hz|rps|qps|ms|us|µs|ns|s|sec(?:onds)?|kb|mb|gb|bytes?|b)\s*[:=]?\s*(-?[\d][\d,_]*(?:\.\d+)?)\b/i.exec(line);
      if (unitFirst) {
        const value = parseNumeric(unitFirst[2]);
        const info = unitInfo(unitFirst[1]);
        if (value !== undefined && info) {
          metrics[info.key] = value;
          rawDirections.push(info.direction);
          continue;
        }
      }
      const benchmarkJs = /^(.+?)\s+[x×]\s+(-?[\d][\d,_]*(?:\.\d+)?)\s+(ops\/sec(?:ond)?|ops|hz)\b/i.exec(line);
      if (benchmarkJs) {
        const value = parseNumeric(benchmarkJs[2]);
        const info = unitInfo(benchmarkJs[3]);
        if (value !== undefined && info) {
          metrics[sanitizeMetricKey(benchmarkJs[1], info.key)] = value;
          rawDirections.push(info.direction);
          continue;
        }
      }
      const named = /^(.+?)\s*(?:[:=]\s*|\s+)(-?[\d][\d,_]*(?:\.\d+)?)\s*(ops\/sec(?:ond)?|ops|hz|rps|qps|ms|us|µs|ns|s|sec(?:onds)?|kb|mb|gb|bytes?|b)\b/i.exec(line);
      if (named) {
        const value = parseNumeric(named[2]);
        const info = unitInfo(named[3]);
        if (value !== undefined && info) {
          metrics[sanitizeMetricKey(named[1], info.key)] = value;
          rawDirections.push(info.direction);
        }
      }
    }
    if (explicitDirection) {
      return { metrics, ...(Object.keys(metrics).length ? { metricDirection: explicitDirection } : {}) };
    }
    if (rawDirections.length && rawDirections.every(direction => direction === rawDirections[0])) {
      return { metrics, ...(Object.keys(metrics).length ? { metricDirection: rawDirections[0] } : {}) };
    }
    return { metrics };
  }

  const inferred = Object.keys(metrics).map(inferMetricDirection);
  const metricDirection = explicitDirection
    ?? (inferred.length > 0 && inferred.every((value): value is 'higher_is_better' | 'lower_is_better' => !!value)
      && inferred.every(value => value === inferred[0]) ? inferred[0] : undefined);
  return { metrics, ...(metricDirection && Object.keys(metrics).length ? { metricDirection } : {}) };
}

function checkSummary(result: Awaited<ReturnType<typeof runCommand>>, passed: boolean): string {
  if (result.queueTimedOut) return 'queue timeout';
  if (result.timedOut) return 'timed out';
  if (result.cancelled) return 'cancelled';
  if (passed) return 'passed';
  if (result.exitCode !== null && result.exitCode !== undefined) return `failed (exit code ${result.exitCode})`;
  if (result.signal) return `failed (${result.signal})`;
  return 'failed';
}

function abortError(signal?: AbortSignal): never {
  if (signal?.aborted) signal.throwIfAborted();
  const error = new Error('The command was cancelled');
  error.name = 'AbortError';
  throw error;
}

async function executeCheck(
  repoPath: string,
  command: IterativeCheckCommand,
  env: NodeJS.ProcessEnv | undefined,
  signal: AbortSignal | undefined,
  options: RunChecksOptions,
): Promise<IterativeCheckResult> {
  signal?.throwIfAborted();
  if (!command || typeof command !== 'object' || typeof command.command !== 'string' || !command.command.trim())
    throw new DomainError('Invalid check command');
  const startedAt = performance.now();
  const timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const result = await runCommand({
    owner: options.owner ?? AUTO_CHECK_OWNER,
    command: command.command,
    cwd: repoPath,
    ...(env ? { env } : {}),
    heavy: command.heavy !== false,
    timeoutMs,
    queueTimeoutMs: Math.max(MIN_QUEUE_TIMEOUT_MS, timeoutMs),
    ...(options.slotLimit !== undefined ? { slotLimit: options.slotLimit } : {}),
    ...(signal ? { signal } : {}),
  });
  if (signal?.aborted || result.cancelled) abortError(signal);
  const durationMs = Math.max(0, Math.round(performance.now() - startedAt));
  const passed = result.exitCode === 0 && !result.timedOut && !result.queueTimedOut;
  const parsed = parseCheckMetrics(result.output);
  const hasMetrics = Object.keys(parsed.metrics).length > 0;
  return {
    commandId: command.id,
    label: command.label?.trim() || command.command,
    exitCode: result.exitCode,
    passed,
    durationMs,
    summary: checkSummary(result, passed),
    logId: result.id,
    ...(hasMetrics ? { metrics: parsed.metrics, ...(parsed.metricDirection ? { metricDirection: parsed.metricDirection } : {}) } : {}),
  };
}

/** Runs Level 0 check commands sequentially and preserves their logs and metrics. */
export async function runChecks(
  repoPath: string,
  commands: readonly IterativeCheckCommand[],
  env?: NodeJS.ProcessEnv,
  signal?: AbortSignal,
  options: RunChecksOptions = {},
): Promise<IterativeCheckResult[]> {
  if (typeof repoPath !== 'string' || !repoPath.trim()) throw new DomainError('Invalid repository path');
  const results: IterativeCheckResult[] = [];
  for (const command of commands ?? []) {
    signal?.throwIfAborted();
    results.push(await executeCheck(repoPath, command, env, signal, options));
  }
  return results;
}

/** Captures the baseline Level 0 measurements on the unmodified base commit. */
export async function captureBaseline(
  repoPath: string,
  commands: readonly IterativeCheckCommand[],
  env?: NodeJS.ProcessEnv,
  signal?: AbortSignal,
  options: RunChecksOptions = {},
): Promise<IterativeCheckResult[]> {
  return runChecks(repoPath, commands, env, signal, options);
}

function hasMetrics(result: IterativeCheckResult | undefined): result is IterativeCheckResult & { metrics: Record<string, number> } {
  return !!result && !!result.metrics && Object.keys(result.metrics).length > 0;
}

function formatMetricValue(value: number): string {
  return Number.isInteger(value) ? String(value) : String(Number(value.toFixed(4)));
}

function formatDelta(previous: number, current: number): string {
  if (!Number.isFinite(previous) || !Number.isFinite(current) || previous === 0) return '';
  const percent = ((current - previous) / Math.abs(previous)) * 100;
  const rounded = Math.abs(percent) >= 100 ? Math.round(percent) : Math.round(percent * 10) / 10;
  return ` (${rounded >= 0 ? '+' : ''}${rounded}%)`;
}

/**
 * Compares current Level 0 results with the frozen baseline. Benchmark tasks
 * require a real metric improvement without degradation of other benchmark
 * metrics; tasks without benchmarks need a code diff and passing checks.
 */
export function compareWithBaseline(
  baseline: readonly IterativeCheckResult[],
  current: readonly IterativeCheckResult[],
  hasCodeDiff: boolean,
): BaselineComparison {
  const baseList = Array.isArray(baseline) ? baseline : [];
  const currentList = Array.isArray(current) ? current : [];
  const allPassed = currentList.length > 0 && currentList.every(item => item?.passed === true);
  const testsFailed = currentList.some(item => item?.passed !== true);
  const baseBenchmarks = baseList.filter(hasMetrics);
  const currentBenchmarks = currentList.filter(hasMetrics);
  const hasBenchmark = baseBenchmarks.length > 0 || currentBenchmarks.length > 0;

  if (!hasBenchmark) {
    const effectImproved = hasCodeDiff && allPassed;
    const summary = testsFailed
      ? `Проверки не пройдены: ${currentList.filter(item => !item.passed).length} из ${currentList.length}`
      : currentList.length === 0
        ? 'Проверки не настроены'
        : !hasCodeDiff
          ? 'Изменений в коде нет'
          : 'Проверки пройдены, изменения в коде есть';
    return { allPassed, testsFailed, effectImproved, effectSummary: summary };
  }

  const baseByCommand = new Map(baseList.map(item => [item.commandId, item]));
  const currentByCommand = new Map(currentList.map(item => [item.commandId, item]));
  const segments: string[] = [];
  let benchmarkValid = true;
  let improved = false;
  let degraded = false;

  for (const baseResult of baseBenchmarks) {
    const currentResult = currentByCommand.get(baseResult.commandId);
    if (!hasMetrics(currentResult)) {
      benchmarkValid = false;
      segments.push(`${baseResult.label || baseResult.commandId}: метрики отсутствуют`);
      continue;
    }
    if (!baseResult.passed || !currentResult.passed) {
      benchmarkValid = false;
      segments.push(`${baseResult.label || baseResult.commandId}: команда не прошла`);
      continue;
    }
    for (const [metric, previous] of Object.entries(baseResult.metrics)) {
      if (!Number.isFinite(previous)) continue;
      const value = currentResult.metrics[metric];
      if (typeof value !== 'number' || !Number.isFinite(value)) {
        degraded = true;
        segments.push(`${metric}: ${formatMetricValue(previous)} → нет данных`);
        continue;
      }
      const direction = metricDirectionFor(baseResult, currentResult, metric);
      segments.push(`${metric}: ${formatMetricValue(previous)} → ${formatMetricValue(value)}${formatDelta(previous, value)}`);
      if (value === previous) continue;
      const better = direction === 'higher_is_better' ? value > previous : value < previous;
      if (better) improved = true;
      else degraded = true;
    }
  }
  for (const currentResult of currentBenchmarks) {
    if (!baseByCommand.has(currentResult.commandId)) {
      benchmarkValid = false;
      segments.push(`${currentResult.label || currentResult.commandId}: нет базового замера`);
    }
  }

  const effectImproved = benchmarkValid && improved && !degraded;
  let verdict: string;
  if (effectImproved) verdict = 'выигрыш подтверждён';
  else if (!benchmarkValid) verdict = 'нет валидного сравнения';
  else if (degraded) verdict = 'деградация метрик';
  else verdict = 'улучшения нет';
  const details = segments.length ? segments.join('; ') : 'метрики не найдены';
  return {
    allPassed,
    testsFailed,
    effectImproved,
    effectSummary: `${details} — ${verdict}`,
  };
}

function detectSkipMarker(line: string): string | null {
  if (/\.skip\b/.test(line)) return '.skip';
  if (/\bxdescribe\s*\(/.test(line)) return 'xdescribe';
  if (/\bxit\s*\(/.test(line)) return 'xit';
  if (/@Ignore\b/.test(line)) return '@Ignore';
  if (/@Disabled\b/.test(line)) return '@Disabled';
  if (/#\[ignore\]/i.test(line)) return '#[ignore]';
  if (/pytest\.mark\.skip\b/.test(line)) return '.skip';
  return null;
}

function isTestCaseDeclaration(line: string): boolean {
  const text = line.trim();
  if (!text) return false;
  if (/\b(?:it|test|describe|specify|suite)\s*(?:\.\s*(?:only|skip|each\s*\([^)]*\)|concurrent))?\s*\(/.test(text)) return true;
  if (/\b(?:xit|xdescribe|xcontext)\s*\(/.test(text)) return true;
  if (/^(?:async\s+)?def\s+test_/.test(text)) return true;
  if (/^func\s+Test[A-Z0-9_]*\s*\(/.test(text)) return true;
  if (/^@(?:Test|ParameterizedTest)\b/.test(text)) return true;
  if (/^#\[test\]/.test(text)) return true;
  if (/^(?:TEST|TEST_F|TEST_P|TYPED_TEST)\s*\(/.test(text)) return true;
  return false;
}

function isBenchmarkFile(file: string): boolean {
  const normalized = file.replace(/\\/g, '/').toLowerCase();
  if (/(^|\/)(?:bench|benches|benchmark|benchmarks|perf|performance)(\/|$)/.test(normalized)) return true;
  return /(^|[._/-])(?:bench|benchmark|perf)([._/-]|$)/.test(normalized);
}

/**
 * Deterministic Level 1 sanity-check over the worktree diff from `baseSha`.
 * Returns warnings (never throws for findings) about suspicious edits.
 */
export async function runSanityCheck(repoPath: string, baseSha: string): Promise<string[]> {
  if (typeof repoPath !== 'string' || !repoPath.trim()) throw new DomainError('Invalid repository path');
  if (typeof baseSha !== 'string' || !/^[a-f0-9]{7,64}$/i.test(baseSha)) throw new DomainError('Invalid base commit');
  const changes = await taskWorktreeChanges(repoPath, baseSha);
  const warnings: string[] = [];
  for (const change of changes) {
    const file = change.file;
    const markers = new Set<string>();
    let removedTests = 0;
    for (const raw of (change.diff || '').split(/\r?\n/)) {
      if (!raw || raw.startsWith('+++') || raw.startsWith('---') || raw.startsWith('@@')) continue;
      if (raw.startsWith('+')) {
        const marker = detectSkipMarker(raw.slice(1));
        if (marker) markers.add(marker);
      } else if (raw.startsWith('-')) {
        if (isTestCaseDeclaration(raw.slice(1))) removedTests += 1;
      }
    }
    for (const marker of markers) warnings.push(`${file}: добавлен ${marker} — тест отключён`);
    if (removedTests > 0) warnings.push(`${file}: удалены тест-кейсы (${removedTests})`);
    if (isBenchmarkFile(file)) warnings.push(`${file}: изменён файл бенчмарка (benchmark)`);
  }
  return warnings;
}

export const AutoCheckRunner = {
  resolveCheckCommands,
  runChecks,
  captureBaseline,
  compareWithBaseline,
  runSanityCheck,
  parseCheckMetrics,
};
