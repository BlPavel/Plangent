import type {
  IterativeCheckCommand,
  IterativeCheckResult,
  IterativeCheckedArea,
  IterativeDirection,
  IterativeFinding,
  IterativeFindingLocation,
  IterativeIteration,
  IterativeIterationStatus,
  IterativeOutputMode,
  IterativePhase,
  IterativeRun,
  IterativeRunStatus,
  IterativeStrategy,
  FindingSeverity,
} from '@contracts';
import { getDb, inTransaction } from '../../schema';

interface IterativeRunRow {
  id: string;
  task_id: string;
  project_id: string;
  goal: string;
  output_mode: IterativeOutputMode;
  constraints: string;
  extracted_constraints: string;
  check_commands_json: string;
  baseline_checks_json: string;
  max_iterations: number;
  max_fix_attempts: number;
  max_no_progress: number;
  pause_after_recon: number;
  status: IterativeRunStatus;
  phase: IterativePhase;
  current_iteration: number;
  no_progress_count: number;
  pause_requested: number;
  orchestrator_session_id: string | null;
  base_commit: string | null;
  active_checkpoint_sha: string | null;
  final_summary: string | null;
  stop_reason: string | null;
  final_review_session_id: string | null;
  final_review_summary: string | null;
  created_at: string;
  updated_at: string;
}

interface IterativeDirectionRow {
  id: string;
  run_id: string;
  title: string;
  scope: string;
  lens: string | null;
  status: IterativeDirection['status'];
  notes: string | null;
  position: number;
}

interface IterativeIterationRow {
  id: string;
  run_id: string;
  number: number;
  kind: IterativeIteration['kind'];
  direction_id: string | null;
  focus: string;
  lens: string | null;
  strategy: IterativeStrategy;
  base_sha: string | null;
  result_sha: string | null;
  alt_ref: string | null;
  session_id: string | null;
  status: IterativeIterationStatus;
  fix_attempts: number;
  summary: string | null;
  trade_offs: string | null;
  effect_summary: string | null;
  effect_improved: number | null;
  pros: string | null;
  cons: string | null;
  covered_index_json: string;
  checks_json: string;
  sanity_warnings_json: string;
  decision_reason: string | null;
  created_at: string;
  finished_at: string | null;
}

interface IterativeFindingRow {
  id: string;
  run_id: string;
  iteration_id: string | null;
  title: string;
  category: string;
  severity: FindingSeverity;
  locations_json: string;
  description: string;
  recommendation: string;
  status: IterativeFinding['status'];
  linked_task_ids_json: string;
  created_at: string;
}

interface IterativeCheckedAreaRow {
  id: string;
  run_id: string;
  area: string;
  note: string;
}

function parseJsonArray<T>(value: string | null | undefined, fallback: T[] = []): T[] {
  if (!value) return fallback;
  try {
    const parsed = JSON.parse(value) as unknown;
    return Array.isArray(parsed) ? parsed as T[] : fallback;
  } catch {
    return fallback;
  }
}

function mapDirection(row: IterativeDirectionRow): IterativeDirection {
  const direction: IterativeDirection = {
    id: row.id,
    title: row.title,
    scope: row.scope,
    status: row.status,
    position: row.position,
  };
  if (row.lens != null) direction.lens = row.lens;
  if (row.notes != null) direction.notes = row.notes;
  return direction;
}

function mapIteration(row: IterativeIterationRow): IterativeIteration {
  const iteration: IterativeIteration = {
    id: row.id,
    number: row.number,
    kind: row.kind,
    directionId: row.direction_id,
    focus: row.focus,
    strategy: row.strategy,
    baseSha: row.base_sha,
    resultSha: row.result_sha,
    altRef: row.alt_ref,
    sessionId: row.session_id,
    status: row.status,
    fixAttempts: row.fix_attempts,
    checks: parseJsonArray<IterativeCheckResult>(row.checks_json),
    coveredIndex: parseJsonArray<string>(row.covered_index_json),
    sanityWarnings: parseJsonArray<string>(row.sanity_warnings_json),
    createdAt: row.created_at,
    finishedAt: row.finished_at,
  };
  if (row.lens != null) iteration.lens = row.lens;
  if (row.summary != null) iteration.summary = row.summary;
  if (row.trade_offs != null) iteration.tradeOffs = row.trade_offs;
  if (row.effect_summary != null) iteration.effectSummary = row.effect_summary;
  if (row.effect_improved != null) iteration.effectImproved = !!row.effect_improved;
  if (row.pros != null) iteration.pros = row.pros;
  if (row.cons != null) iteration.cons = row.cons;
  if (row.decision_reason != null) iteration.decisionReason = row.decision_reason;
  return iteration;
}

function mapFinding(row: IterativeFindingRow): IterativeFinding {
  return {
    id: row.id,
    iterationId: row.iteration_id,
    title: row.title,
    category: row.category,
    severity: row.severity,
    locations: parseJsonArray<IterativeFindingLocation>(row.locations_json),
    description: row.description,
    recommendation: row.recommendation,
    status: row.status,
    linkedTaskIds: parseJsonArray<string>(row.linked_task_ids_json),
    createdAt: row.created_at,
  };
}

function mapCheckedArea(row: IterativeCheckedAreaRow): IterativeCheckedArea {
  return { id: row.id, area: row.area, note: row.note };
}

function loadRun(db: ReturnType<typeof getDb>, runId: string): IterativeRun | null {
  const row = db.prepare('SELECT * FROM iterative_runs WHERE id=?').get(runId) as IterativeRunRow | undefined;
  if (!row) return null;
  const directions = (db.prepare(
    'SELECT * FROM iterative_directions WHERE run_id=? ORDER BY position ASC, created_at ASC, rowid ASC',
  ).all(runId) as IterativeDirectionRow[]).map(mapDirection);
  const iterations = (db.prepare(
    'SELECT * FROM iterative_iterations WHERE run_id=? ORDER BY number ASC, created_at ASC, rowid ASC',
  ).all(runId) as IterativeIterationRow[]).map(mapIteration);
  const findings = (db.prepare(
    'SELECT * FROM iterative_findings WHERE run_id=? ORDER BY created_at ASC, rowid ASC',
  ).all(runId) as IterativeFindingRow[]).map(mapFinding);
  const checkedAreas = (db.prepare(
    'SELECT * FROM iterative_checked_areas WHERE run_id=? ORDER BY created_at ASC, rowid ASC',
  ).all(runId) as IterativeCheckedAreaRow[]).map(mapCheckedArea);
  return {
    id: row.id,
    taskId: row.task_id,
    projectId: row.project_id,
    goal: row.goal,
    outputMode: row.output_mode,
    constraints: row.constraints,
    extractedConstraints: row.extracted_constraints,
    checkCommands: parseJsonArray<IterativeCheckCommand>(row.check_commands_json),
    baselineChecks: parseJsonArray<IterativeCheckResult>(row.baseline_checks_json),
    maxIterations: row.max_iterations,
    maxFixAttempts: row.max_fix_attempts,
    maxNoProgress: row.max_no_progress,
    pauseAfterRecon: !!row.pause_after_recon,
    status: row.status,
    phase: row.phase,
    currentIteration: row.current_iteration,
    noProgressCount: row.no_progress_count,
    pauseRequested: !!row.pause_requested,
    orchestratorSessionId: row.orchestrator_session_id,
    baseCommit: row.base_commit,
    activeCheckpointSha: row.active_checkpoint_sha,
    finalSummary: row.final_summary,
    stopReason: row.stop_reason,
    finalReviewSessionId: row.final_review_session_id,
    finalReviewSummary: row.final_review_summary,
    directions,
    iterations,
    findings,
    checkedAreas,
    createdAt: row.created_at,
    updatedAt: row.updated_at,
  };
}

function touchRun(db: ReturnType<typeof getDb>, runId: string): void {
  db.prepare("UPDATE iterative_runs SET updated_at=strftime('%Y-%m-%d %H:%M:%f','now') WHERE id=?").run(runId);
}

const RUN_COLUMNS = [
  'id', 'task_id', 'project_id', 'goal', 'output_mode', 'constraints', 'extracted_constraints',
  'check_commands_json', 'baseline_checks_json', 'max_iterations', 'max_fix_attempts', 'max_no_progress',
  'pause_after_recon', 'status', 'phase', 'current_iteration', 'no_progress_count', 'pause_requested',
  'orchestrator_session_id', 'base_commit', 'active_checkpoint_sha', 'final_summary', 'stop_reason',
  'final_review_session_id', 'final_review_summary', 'created_at', 'updated_at',
];

function runValues(run: IterativeRun): unknown[] {
  return [
    run.id, run.taskId, run.projectId, run.goal, run.outputMode, run.constraints ?? '',
    run.extractedConstraints ?? '', JSON.stringify(run.checkCommands ?? []),
    JSON.stringify(run.baselineChecks ?? []), run.maxIterations, run.maxFixAttempts, run.maxNoProgress,
    run.pauseAfterRecon ? 1 : 0, run.status, run.phase, run.currentIteration, run.noProgressCount,
    run.pauseRequested ? 1 : 0, run.orchestratorSessionId ?? null, run.baseCommit ?? null,
    run.activeCheckpointSha ?? null, run.finalSummary ?? null, run.stopReason ?? null,
    run.finalReviewSessionId ?? null, run.finalReviewSummary ?? null, run.createdAt ?? null, run.updatedAt ?? null,
  ];
}

function insertRunRow(db: ReturnType<typeof getDb>, run: IterativeRun): void {
  const timestamp = "COALESCE(?, strftime('%Y-%m-%d %H:%M:%f','now'))";
  const placeholders = RUN_COLUMNS.map(column => column === 'created_at' || column === 'updated_at' ? timestamp : '?');
  db.prepare(`INSERT INTO iterative_runs (${RUN_COLUMNS.join(', ')}) VALUES (${placeholders.join(', ')})`)
    .run(...runValues(run));
}

function upsertRunRow(db: ReturnType<typeof getDb>, run: IterativeRun): void {
  const timestamp = "COALESCE(?, strftime('%Y-%m-%d %H:%M:%f','now'))";
  const placeholders = RUN_COLUMNS.map(column => column === 'created_at' || column === 'updated_at' ? timestamp : '?');
  const updates = RUN_COLUMNS
    .filter(column => column !== 'id' && column !== 'task_id' && column !== 'created_at')
    .map(column => `${column}=excluded.${column}`)
    .join(', ');
  db.prepare(`INSERT INTO iterative_runs (${RUN_COLUMNS.join(', ')}) VALUES (${placeholders.join(', ')})
    ON CONFLICT(id) DO UPDATE SET ${updates}`).run(...runValues(run));
}

function insertDirections(db: ReturnType<typeof getDb>, runId: string, directions: IterativeDirection[]): void {
  const insert = db.prepare(`INSERT INTO iterative_directions
    (id, run_id, title, scope, lens, status, notes, position) VALUES (?, ?, ?, ?, ?, ?, ?, ?)`);
  for (const direction of directions) {
    insert.run(direction.id, runId, direction.title, direction.scope ?? '', direction.lens ?? null,
      direction.status, direction.notes ?? null, direction.position ?? 0);
  }
}

function insertIterationRow(db: ReturnType<typeof getDb>, runId: string, iteration: IterativeIteration): void {
  db.prepare(`INSERT INTO iterative_iterations
    (id, run_id, number, kind, direction_id, focus, lens, strategy, base_sha, result_sha, alt_ref, session_id,
     status, fix_attempts, summary, trade_offs, effect_summary, effect_improved, pros, cons,
     covered_index_json, checks_json, sanity_warnings_json, decision_reason, created_at, finished_at)
    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, COALESCE(?, strftime('%Y-%m-%d %H:%M:%f','now')), ?)`)
    .run(
      iteration.id, runId, iteration.number, iteration.kind ?? 'execute', iteration.directionId ?? null,
      iteration.focus, iteration.lens ?? null, iteration.strategy ?? 'stacking', iteration.baseSha ?? null,
      iteration.resultSha ?? null, iteration.altRef ?? null, iteration.sessionId ?? null, iteration.status,
      iteration.fixAttempts ?? 0, iteration.summary ?? null, iteration.tradeOffs ?? null,
      iteration.effectSummary ?? null, iteration.effectImproved == null ? null : (iteration.effectImproved ? 1 : 0),
      iteration.pros ?? null, iteration.cons ?? null, JSON.stringify(iteration.coveredIndex ?? []),
      JSON.stringify(iteration.checks ?? []), JSON.stringify(iteration.sanityWarnings ?? []),
      iteration.decisionReason ?? null, iteration.createdAt ?? null, iteration.finishedAt ?? null,
    );
}

function updateIterationRow(db: ReturnType<typeof getDb>, runId: string, iteration: IterativeIteration): void {
  const result = db.prepare(`UPDATE iterative_iterations SET
      number=?, kind=?, direction_id=?, focus=?, lens=?, strategy=?, base_sha=?, result_sha=?, alt_ref=?,
      session_id=?, status=?, fix_attempts=?, summary=?, trade_offs=?, effect_summary=?, effect_improved=?,
      pros=?, cons=?, covered_index_json=?, checks_json=?, sanity_warnings_json=?, decision_reason=?, finished_at=?
    WHERE id=? AND run_id=?`).run(
    iteration.number, iteration.kind ?? 'execute', iteration.directionId ?? null, iteration.focus,
    iteration.lens ?? null, iteration.strategy ?? 'stacking', iteration.baseSha ?? null, iteration.resultSha ?? null,
    iteration.altRef ?? null, iteration.sessionId ?? null, iteration.status, iteration.fixAttempts ?? 0,
    iteration.summary ?? null, iteration.tradeOffs ?? null, iteration.effectSummary ?? null,
    iteration.effectImproved == null ? null : (iteration.effectImproved ? 1 : 0), iteration.pros ?? null,
    iteration.cons ?? null, JSON.stringify(iteration.coveredIndex ?? []), JSON.stringify(iteration.checks ?? []),
    JSON.stringify(iteration.sanityWarnings ?? []), iteration.decisionReason ?? null, iteration.finishedAt ?? null,
    iteration.id, runId,
  );
  if (result.changes === 0) throw new Error('Iterative iteration not found');
}

function getIteration(db: ReturnType<typeof getDb>, runId: string, iterationId: string): IterativeIteration {
  const row = db.prepare('SELECT * FROM iterative_iterations WHERE id=? AND run_id=?')
    .get(iterationId, runId) as IterativeIterationRow | undefined;
  if (!row) throw new Error('Iterative iteration not found');
  return mapIteration(row);
}

function insertFindingRow(db: ReturnType<typeof getDb>, runId: string, finding: IterativeFinding): void {
  db.prepare(`INSERT INTO iterative_findings
    (id, run_id, iteration_id, title, category, severity, locations_json, description, recommendation,
     status, linked_task_ids_json, created_at)
    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, COALESCE(?, strftime('%Y-%m-%d %H:%M:%f','now')))`)
    .run(
      finding.id, runId, finding.iterationId ?? null, finding.title, finding.category ?? '', finding.severity ?? 'info',
      JSON.stringify(finding.locations ?? []), finding.description ?? '', finding.recommendation ?? '',
      finding.status ?? 'open', JSON.stringify(finding.linkedTaskIds ?? []), finding.createdAt ?? null,
    );
}

function assertFindingIdAvailable(db: ReturnType<typeof getDb>, runId: string, findingId: string): void {
  const existing = db.prepare('SELECT run_id FROM iterative_findings WHERE id=?').get(findingId) as { run_id: string } | undefined;
  if (existing && existing.run_id !== runId) throw new Error('Iterative finding belongs to another run');
}

function insertCheckedAreaRow(db: ReturnType<typeof getDb>, runId: string, area: IterativeCheckedArea): void {
  db.prepare('INSERT INTO iterative_checked_areas (id, run_id, area, note) VALUES (?, ?, ?, ?)')
    .run(area.id, runId, area.area, area.note ?? '');
}

function assertCheckedAreaIdAvailable(db: ReturnType<typeof getDb>, runId: string, areaId: string): void {
  const existing = db.prepare('SELECT run_id FROM iterative_checked_areas WHERE id=?').get(areaId) as { run_id: string } | undefined;
  if (existing && existing.run_id !== runId) throw new Error('Iterative checked area belongs to another run');
}

function insertFullAggregate(db: ReturnType<typeof getDb>, run: IterativeRun): void {
  insertDirections(db, run.id, run.directions ?? []);
  for (const iteration of run.iterations ?? []) insertIterationRow(db, run.id, iteration);
  for (const finding of run.findings ?? []) {
    assertFindingIdAvailable(db, run.id, finding.id);
    insertFindingRow(db, run.id, finding);
  }
  for (const area of run.checkedAreas ?? []) {
    assertCheckedAreaIdAvailable(db, run.id, area.id);
    insertCheckedAreaRow(db, run.id, area);
  }
}

function clearChildren(db: ReturnType<typeof getDb>, runId: string): void {
  db.prepare('DELETE FROM iterative_checked_areas WHERE run_id=?').run(runId);
  db.prepare('DELETE FROM iterative_findings WHERE run_id=?').run(runId);
  db.prepare('DELETE FROM iterative_iterations WHERE run_id=?').run(runId);
  db.prepare('DELETE FROM iterative_directions WHERE run_id=?').run(runId);
}

/** Inserts a complete run aggregate. */
export function createIterativeRun(run: IterativeRun): IterativeRun {
  return inTransaction(() => {
    const db = getDb();
    insertRunRow(db, run);
    insertFullAggregate(db, run);
    return loadRun(db, run.id)!;
  });
}

/** Inserts or replaces the complete run aggregate with all nested entities. */
export function saveIterativeRun(run: IterativeRun): IterativeRun {
  return inTransaction(() => {
    const db = getDb();
    upsertRunRow(db, run);
    clearChildren(db, run.id);
    insertFullAggregate(db, run);
    return loadRun(db, run.id)!;
  });
}

export function getIterativeRun(runId: string): IterativeRun | null {
  return loadRun(getDb(), runId);
}

export function getIterativeRunByTaskId(taskId: string): IterativeRun | null {
  const db = getDb();
  const row = db.prepare('SELECT id FROM iterative_runs WHERE task_id=?').get(taskId) as { id: string } | undefined;
  return row ? loadRun(db, row.id) : null;
}

export function deleteIterativeRun(runId: string): boolean {
  return getDb().prepare('DELETE FROM iterative_runs WHERE id=?').run(runId).changes > 0;
}

export interface IterativeRunPatch {
  goal?: string;
  outputMode?: IterativeOutputMode;
  constraints?: string;
  extractedConstraints?: string;
  checkCommands?: IterativeCheckCommand[];
  baselineChecks?: IterativeCheckResult[];
  maxIterations?: number;
  maxFixAttempts?: number;
  maxNoProgress?: number;
  pauseAfterRecon?: boolean;
  status?: IterativeRunStatus;
  phase?: IterativePhase;
  currentIteration?: number;
  noProgressCount?: number;
  pauseRequested?: boolean;
  orchestratorSessionId?: string | null;
  baseCommit?: string | null;
  activeCheckpointSha?: string | null;
  finalSummary?: string | null;
  stopReason?: string | null;
  finalReviewSessionId?: string | null;
  finalReviewSummary?: string | null;
}

const RUN_PATCH_COLUMNS: Record<keyof IterativeRunPatch, { column: string; encode: (value: unknown) => unknown }> = {
  goal: { column: 'goal', encode: value => value },
  outputMode: { column: 'output_mode', encode: value => value },
  constraints: { column: 'constraints', encode: value => value ?? '' },
  extractedConstraints: { column: 'extracted_constraints', encode: value => value ?? '' },
  checkCommands: { column: 'check_commands_json', encode: value => JSON.stringify(value ?? []) },
  baselineChecks: { column: 'baseline_checks_json', encode: value => JSON.stringify(value ?? []) },
  maxIterations: { column: 'max_iterations', encode: value => value },
  maxFixAttempts: { column: 'max_fix_attempts', encode: value => value },
  maxNoProgress: { column: 'max_no_progress', encode: value => value },
  pauseAfterRecon: { column: 'pause_after_recon', encode: value => (value ? 1 : 0) },
  status: { column: 'status', encode: value => value },
  phase: { column: 'phase', encode: value => value },
  currentIteration: { column: 'current_iteration', encode: value => value },
  noProgressCount: { column: 'no_progress_count', encode: value => value },
  pauseRequested: { column: 'pause_requested', encode: value => (value ? 1 : 0) },
  orchestratorSessionId: { column: 'orchestrator_session_id', encode: value => value ?? null },
  baseCommit: { column: 'base_commit', encode: value => value ?? null },
  activeCheckpointSha: { column: 'active_checkpoint_sha', encode: value => value ?? null },
  finalSummary: { column: 'final_summary', encode: value => value ?? null },
  stopReason: { column: 'stop_reason', encode: value => value ?? null },
  finalReviewSessionId: { column: 'final_review_session_id', encode: value => value ?? null },
  finalReviewSummary: { column: 'final_review_summary', encode: value => value ?? null },
};

/** Updates only the supplied run fields and bumps `updatedAt`. */
export function updateIterativeRun(runId: string, patch: IterativeRunPatch): IterativeRun | null {
  return inTransaction(() => {
    const db = getDb();
    const current = db.prepare('SELECT id FROM iterative_runs WHERE id=?').get(runId);
    if (!current) return null;
    const entries = (Object.entries(patch) as [keyof IterativeRunPatch, unknown][])
      .filter(([key, value]) => key in RUN_PATCH_COLUMNS && value !== undefined);
    if (entries.length) {
      const assignments = entries.map(([key]) => `${RUN_PATCH_COLUMNS[key].column}=?`);
      const values = entries.map(([key, value]) => RUN_PATCH_COLUMNS[key].encode(value));
      db.prepare(`UPDATE iterative_runs SET ${assignments.join(', ')}, updated_at=strftime('%Y-%m-%d %H:%M:%f','now') WHERE id=?`)
        .run(...values, runId);
    }
    return loadRun(db, runId);
  });
}

/** Replaces all directions of a run atomically. */
export function replaceIterativeDirections(runId: string, directions: IterativeDirection[]): IterativeRun | null {
  return inTransaction(() => {
    const db = getDb();
    const current = db.prepare('SELECT id FROM iterative_runs WHERE id=?').get(runId);
    if (!current) return null;
    db.prepare('DELETE FROM iterative_directions WHERE run_id=?').run(runId);
    insertDirections(db, runId, directions);
    touchRun(db, runId);
    return loadRun(db, runId);
  });
}

export function insertIterativeIteration(runId: string, iteration: IterativeIteration): IterativeIteration {
  return inTransaction(() => {
    const db = getDb();
    insertIterationRow(db, runId, iteration);
    touchRun(db, runId);
    return getIteration(db, runId, iteration.id);
  });
}

export function updateIterativeIteration(runId: string, iteration: IterativeIteration): IterativeIteration {
  return inTransaction(() => {
    const db = getDb();
    updateIterationRow(db, runId, iteration);
    touchRun(db, runId);
    return getIteration(db, runId, iteration.id);
  });
}

/** Inserts a new iteration or updates an existing one in the given run. */
export function saveIterativeIteration(runId: string, iteration: IterativeIteration): IterativeIteration {
  return inTransaction(() => {
    const db = getDb();
    const existing = db.prepare('SELECT run_id FROM iterative_iterations WHERE id=?')
      .get(iteration.id) as { run_id: string } | undefined;
    if (existing) {
      if (existing.run_id !== runId) throw new Error('Iterative iteration belongs to another run');
      updateIterationRow(db, runId, iteration);
    } else {
      insertIterationRow(db, runId, iteration);
    }
    touchRun(db, runId);
    return getIteration(db, runId, iteration.id);
  });
}

export interface ApplyAlternativeSwitchInput {
  runId: string;
  /** Iteration that becomes the active accepted checkpoint. */
  targetIterationId: string;
  newHeadSha: string;
  /** Ref under which the previously active checkpoint was preserved, when it was not saved yet. */
  preservedRef?: string | null;
  /** Previously active iteration; when omitted, the run's currently accepted iteration is used. */
  previousIterationId?: string | null;
}

/**
 * Atomically switches the active alternative: the previous accepted iteration
 * becomes an alternative (keeping its alt-ref), the target becomes accepted and
 * the run points its active checkpoint at the new HEAD.
 */
export function applyAlternativeSwitch(input: ApplyAlternativeSwitchInput): IterativeRun | null {
  return inTransaction(() => {
    const db = getDb();
    const run = db.prepare('SELECT id FROM iterative_runs WHERE id=?').get(input.runId);
    if (!run) return null;
    const target = db.prepare('SELECT id FROM iterative_iterations WHERE id=? AND run_id=?')
      .get(input.targetIterationId, input.runId);
    if (!target) throw new Error('Iterative iteration not found');
    if (input.previousIterationId && input.previousIterationId !== input.targetIterationId) {
      db.prepare(`UPDATE iterative_iterations SET status='alternative', alt_ref=COALESCE(?, alt_ref)
        WHERE id=? AND run_id=?`).run(input.preservedRef ?? null, input.previousIterationId, input.runId);
    } else {
      db.prepare(`UPDATE iterative_iterations SET status='alternative', alt_ref=COALESCE(?, alt_ref)
        WHERE run_id=? AND status='accepted' AND id<>?`)
        .run(input.preservedRef ?? null, input.runId, input.targetIterationId);
    }
    db.prepare("UPDATE iterative_iterations SET status='accepted' WHERE id=? AND run_id=?")
      .run(input.targetIterationId, input.runId);
    db.prepare(`UPDATE iterative_runs SET active_checkpoint_sha=?,
      updated_at=strftime('%Y-%m-%d %H:%M:%f','now') WHERE id=?`).run(input.newHeadSha, input.runId);
    return loadRun(db, input.runId);
  });
}

/** Adds or updates findings in a run; existing status and task links are kept on conflict. */
export function addIterativeFindings(runId: string, findings: IterativeFinding[]): IterativeRun | null {
  return inTransaction(() => {
    const db = getDb();
    if (!db.prepare('SELECT id FROM iterative_runs WHERE id=?').get(runId)) return null;
    const upsert = db.prepare(`INSERT INTO iterative_findings
      (id, run_id, iteration_id, title, category, severity, locations_json, description, recommendation,
       status, linked_task_ids_json, created_at)
      VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, COALESCE(?, strftime('%Y-%m-%d %H:%M:%f','now')))
      ON CONFLICT(id) DO UPDATE SET
        iteration_id=excluded.iteration_id, title=excluded.title, category=excluded.category,
        severity=excluded.severity, locations_json=excluded.locations_json, description=excluded.description,
        recommendation=excluded.recommendation`);
    for (const finding of findings) {
      assertFindingIdAvailable(db, runId, finding.id);
      upsert.run(
        finding.id, runId, finding.iterationId ?? null, finding.title, finding.category ?? '',
        finding.severity ?? 'info', JSON.stringify(finding.locations ?? []), finding.description ?? '',
        finding.recommendation ?? '', finding.status ?? 'open', JSON.stringify(finding.linkedTaskIds ?? []),
        finding.createdAt ?? null,
      );
    }
    touchRun(db, runId);
    return loadRun(db, runId);
  });
}

/**
 * Replaces the run's finding set with a consolidated list. Workflow metadata
 * (status other than open and linked task ids) of surviving findings is kept.
 */
export function consolidateIterativeFindings(runId: string, findings: IterativeFinding[]): IterativeRun | null {
  return inTransaction(() => {
    const db = getDb();
    if (!db.prepare('SELECT id FROM iterative_runs WHERE id=?').get(runId)) return null;
    const existingRows = db.prepare('SELECT * FROM iterative_findings WHERE run_id=?').all(runId) as IterativeFindingRow[];
    const existing = new Map(existingRows.map(row => [row.id, mapFinding(row)]));
    const unique = new Map<string, IterativeFinding>();
    for (const finding of findings) {
      if (unique.has(finding.id)) throw new Error(`Duplicate iterative finding id: ${finding.id}`);
      unique.set(finding.id, finding);
    }
    for (const finding of unique.values()) assertFindingIdAvailable(db, runId, finding.id);
    const keep = [...unique.keys()];
    if (keep.length) {
      db.prepare(`DELETE FROM iterative_findings WHERE run_id=? AND id NOT IN (${keep.map(() => '?').join(', ')})`)
        .run(runId, ...keep);
    } else {
      db.prepare('DELETE FROM iterative_findings WHERE run_id=?').run(runId);
    }
    const upsert = db.prepare(`INSERT INTO iterative_findings
      (id, run_id, iteration_id, title, category, severity, locations_json, description, recommendation,
       status, linked_task_ids_json, created_at)
      VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, COALESCE(?, strftime('%Y-%m-%d %H:%M:%f','now')))
      ON CONFLICT(id) DO UPDATE SET
        iteration_id=excluded.iteration_id, title=excluded.title, category=excluded.category,
        severity=excluded.severity, locations_json=excluded.locations_json, description=excluded.description,
        recommendation=excluded.recommendation, status=excluded.status,
        linked_task_ids_json=excluded.linked_task_ids_json`);
    for (const finding of unique.values()) {
      const previous = existing.get(finding.id);
      const status = previous && previous.status !== 'open' ? previous.status : (finding.status ?? 'open');
      const linked = [...new Set([...(previous?.linkedTaskIds ?? []), ...(finding.linkedTaskIds ?? [])])];
      upsert.run(
        finding.id, runId, finding.iterationId ?? null, finding.title, finding.category ?? '',
        finding.severity ?? 'info', JSON.stringify(finding.locations ?? []), finding.description ?? '',
        finding.recommendation ?? '', status, JSON.stringify(linked), finding.createdAt ?? null,
      );
    }
    touchRun(db, runId);
    return loadRun(db, runId);
  });
}

/** Marks findings as converted and links them to the created task(s) atomically. */
export function markFindingsConverted(
  runId: string,
  findingIds: string[],
  linkedTaskIds: string | string[],
): IterativeRun | null {
  return inTransaction(() => {
    const db = getDb();
    if (!db.prepare('SELECT id FROM iterative_runs WHERE id=?').get(runId)) return null;
    const ids = [...new Set(findingIds.filter(Boolean))];
    const taskIds = [...new Set((Array.isArray(linkedTaskIds) ? linkedTaskIds : [linkedTaskIds]).filter(Boolean))];
    if (!ids.length) return loadRun(db, runId);
    const rows = db.prepare(`SELECT * FROM iterative_findings
      WHERE run_id=? AND id IN (${ids.map(() => '?').join(', ')})`).all(runId, ...ids) as IterativeFindingRow[];
    const update = db.prepare(`UPDATE iterative_findings SET status='converted', linked_task_ids_json=?
      WHERE run_id=? AND id=?`);
    for (const row of rows) {
      const current = parseJsonArray<string>(row.linked_task_ids_json);
      const merged = [...new Set([...current, ...taskIds])];
      update.run(JSON.stringify(merged), runId, row.id);
    }
    touchRun(db, runId);
    return loadRun(db, runId);
  });
}

/** Adds or updates checked areas by id. */
export function addIterativeCheckedAreas(runId: string, areas: IterativeCheckedArea[]): IterativeRun | null {
  return inTransaction(() => {
    const db = getDb();
    if (!db.prepare('SELECT id FROM iterative_runs WHERE id=?').get(runId)) return null;
    const upsert = db.prepare(`INSERT INTO iterative_checked_areas (id, run_id, area, note) VALUES (?, ?, ?, ?)
      ON CONFLICT(id) DO UPDATE SET area=excluded.area, note=excluded.note`);
    for (const area of areas) {
      assertCheckedAreaIdAvailable(db, runId, area.id);
      upsert.run(area.id, runId, area.area, area.note ?? '');
    }
    touchRun(db, runId);
    return loadRun(db, runId);
  });
}

/** Replaces the run's checked areas with the consolidated list. */
export function consolidateIterativeCheckedAreas(runId: string, areas: IterativeCheckedArea[]): IterativeRun | null {
  return inTransaction(() => {
    const db = getDb();
    if (!db.prepare('SELECT id FROM iterative_runs WHERE id=?').get(runId)) return null;
    const unique = new Map<string, IterativeCheckedArea>();
    for (const area of areas) unique.set(area.id, area);
    for (const area of unique.values()) assertCheckedAreaIdAvailable(db, runId, area.id);
    const keep = [...unique.keys()];
    if (keep.length) {
      db.prepare(`DELETE FROM iterative_checked_areas WHERE run_id=? AND id NOT IN (${keep.map(() => '?').join(', ')})`)
        .run(runId, ...keep);
    } else {
      db.prepare('DELETE FROM iterative_checked_areas WHERE run_id=?').run(runId);
    }
    const upsert = db.prepare(`INSERT INTO iterative_checked_areas (id, run_id, area, note) VALUES (?, ?, ?, ?)
      ON CONFLICT(id) DO UPDATE SET area=excluded.area, note=excluded.note`);
    for (const area of unique.values()) upsert.run(area.id, runId, area.area, area.note ?? '');
    touchRun(db, runId);
    return loadRun(db, runId);
  });
}

export interface InterruptedIterativeRun {
  runId: string;
  taskId: string;
  outputMode: IterativeOutputMode;
  baseCommit: string | null;
  activeCheckpointSha: string | null;
}

/**
 * On server restart active runs become paused, their unfinished iterations fail
 * with a restart reason, and the affected runs are returned for tree recovery.
 */
export function pauseInterruptedRuns(): InterruptedIterativeRun[] {
  return inTransaction(() => {
    const db = getDb();
    const rows = db.prepare(`SELECT id, task_id, output_mode, base_commit, active_checkpoint_sha
      FROM iterative_runs WHERE status IN ('running', 'waiting_developer') ORDER BY created_at ASC, id ASC`).all() as {
      id: string;
      task_id: string;
      output_mode: IterativeOutputMode;
      base_commit: string | null;
      active_checkpoint_sha: string | null;
    }[];
    if (!rows.length) return [];
    const placeholders = rows.map(() => '?').join(', ');
    const ids = rows.map(row => row.id);
    db.prepare(`UPDATE iterative_runs SET status='paused', updated_at=strftime('%Y-%m-%d %H:%M:%f','now')
      WHERE id IN (${placeholders})`).run(...ids);
    db.prepare(`UPDATE iterative_iterations SET status='failed', decision_reason='Прервано перезапуском сервера',
      finished_at=strftime('%Y-%m-%d %H:%M:%f','now')
      WHERE run_id IN (${placeholders}) AND status IN ('running', 'checking', 'repairing', 'deciding')`).run(...ids);
    return rows.map(row => ({
      runId: row.id,
      taskId: row.task_id,
      outputMode: row.output_mode,
      baseCommit: row.base_commit,
      activeCheckpointSha: row.active_checkpoint_sha,
    }));
  });
}
