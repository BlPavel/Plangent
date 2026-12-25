import { getDb, inTransaction } from '../../schema';

export interface DeviationRow {
  id: string;
  task_id: string;
  project_id: string | null;
  step_ids: string;
  plan_version: number | null;
  source: string;
  step_session_id: string | null;
  orchestrator_session_id: string | null;
  summary: string;
  reason: string;
  status: string;
  decided_by: string;
  human_decision: number;
  resolution: string;
  resolved_by: string;
  resolved_session_id: string | null;
  superseded_by: string | null;
  dispute_comment: string;
  fix_state: string;
  created_at: string;
  updated_at: string;
}

export interface DeviationInsert {
  id: string;
  task_id: string;
  project_id?: string | null;
  step_ids: string;
  plan_version: number | null;
  source: string;
  step_session_id: string | null;
  orchestrator_session_id: string | null;
  summary: string;
  reason: string;
  decided_by?: string;
  human_decision?: number;
}

export interface DeviationMessageRow {
  id: string;
  deviation_id: string;
  author: string;
  text: string;
  created_at: string;
}

export interface DeviationPatch {
  status?: string;
  decided_by?: string;
  human_decision?: number;
  resolution?: string;
  resolved_by?: string;
  resolved_session_id?: string | null;
  superseded_by?: string | null;
  dispute_comment?: string;
  fix_state?: string;
}

const PATCH_COLUMNS: Record<keyof DeviationPatch, string> = {
  status: 'status',
  decided_by: 'decided_by',
  human_decision: 'human_decision',
  resolution: 'resolution',
  resolved_by: 'resolved_by',
  resolved_session_id: 'resolved_session_id',
  superseded_by: 'superseded_by',
  dispute_comment: 'dispute_comment',
  fix_state: 'fix_state',
};

/** Run synchronous work atomically; nested calls use SQLite savepoints. */
export function runDeviationsTransaction<T>(work: () => T): T {
  return inTransaction(work);
}

export function rowsSelectDeviations(taskId: string, status?: string | string[]): DeviationRow[] {
  const db = getDb();
  if (Array.isArray(status)) {
    if (!status.length) return [];
    return db.prepare(`SELECT * FROM task_deviations WHERE task_id=? AND status IN (${status.map(() => '?').join(', ')}) ORDER BY created_at DESC, rowid DESC`).all(taskId, ...status) as DeviationRow[];
  }
  return (status
    ? db.prepare('SELECT * FROM task_deviations WHERE task_id=? AND status=? ORDER BY created_at DESC, rowid DESC').all(taskId, status)
    : db.prepare('SELECT * FROM task_deviations WHERE task_id=? ORDER BY created_at DESC, rowid DESC').all(taskId)) as DeviationRow[];
}

export function rowSelectTaskDeviation(taskId: string, deviationId: string): DeviationRow | undefined {
  return getDb().prepare('SELECT * FROM task_deviations WHERE task_id=? AND id=?').get(taskId, deviationId) as DeviationRow | undefined;
}

export function insertDeviations(rows: DeviationInsert[]): DeviationRow[] {
  if (!rows.length) return [];
  return runDeviationsTransaction(() => {
    const db = getDb();
    const insert = db.prepare(`INSERT INTO task_deviations
      (id, task_id, project_id, step_ids, plan_version, source, step_session_id, orchestrator_session_id,
       summary, reason, decided_by, human_decision)
      VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`);
    const select = db.prepare('SELECT * FROM task_deviations WHERE id=?');
    for (const row of rows) {
      insert.run(row.id, row.task_id, row.project_id ?? null, row.step_ids, row.plan_version, row.source,
        row.step_session_id, row.orchestrator_session_id, row.summary, row.reason,
        row.decided_by ?? row.source, row.human_decision ?? 0);
    }
    return rows.map(row => select.get(row.id) as DeviationRow);
  });
}

/** Delete rows by id, used to compensate a failed completion after a separate deviation save. */
export function deleteDeviations(ids: string[]): void {
  if (!ids.length) return;
  runDeviationsTransaction(() => {
    const remove = getDb().prepare('DELETE FROM task_deviations WHERE id=?');
    for (const id of ids) remove.run(id);
  });
}

function applyPatch(id: string, patch: DeviationPatch, onlyStatus?: string): number {
  const entries = (Object.entries(patch) as [keyof DeviationPatch, unknown][]).filter(([key, value]) => key in PATCH_COLUMNS && value !== undefined);
  if (!entries.length) return 0;
  const assignments = entries.map(([key]) => `${PATCH_COLUMNS[key]}=?`);
  const values = entries.map(([, value]) => value);
  const query = `UPDATE task_deviations SET ${assignments.join(', ')}, updated_at=strftime('%Y-%m-%d %H:%M:%f', 'now') WHERE id=?${onlyStatus ? ' AND status=?' : ''}`;
  return getDb().prepare(query).run(...values, id, ...(onlyStatus ? [onlyStatus] : [])).changes;
}

export function updateDeviation(id: string, patch: DeviationPatch): number {
  return applyPatch(id, patch);
}

/** Move open records to another status; already closed records keep their status. */
export function updateOpenDeviationsStatus(ids: string[], status: string, extra: Omit<DeviationPatch, 'status'> = {}): number {
  if (!ids.length) return 0;
  return runDeviationsTransaction(() => {
    let updated = 0;
    for (const id of ids) updated += applyPatch(id, { ...extra, status }, 'open');
    return updated;
  });
}

export function updateDeviationStepIds(deviationId: string, stepIdsJson: string): number {
  return getDb().prepare(`UPDATE task_deviations
    SET step_ids=?, updated_at=strftime('%Y-%m-%d %H:%M:%f', 'now')
    WHERE id=?`).run(stepIdsJson, deviationId).changes;
}

export function insertDeviationMessage(row: { id: string; deviation_id: string; author: string; text: string }): DeviationMessageRow {
  const db = getDb();
  db.prepare('INSERT INTO task_deviation_messages (id, deviation_id, author, text) VALUES (?, ?, ?, ?)')
    .run(row.id, row.deviation_id, row.author, row.text);
  return db.prepare('SELECT * FROM task_deviation_messages WHERE id=?').get(row.id) as DeviationMessageRow;
}

export function rowsSelectDeviationMessages(taskId: string): DeviationMessageRow[] {
  return getDb().prepare(`SELECT m.* FROM task_deviation_messages m
    JOIN task_deviations d ON d.id = m.deviation_id
    WHERE d.task_id=? ORDER BY m.created_at ASC, m.rowid ASC`).all(taskId) as DeviationMessageRow[];
}

/** Count every saved deviation of the task that belongs to the given run's chats. */
export function countDeviationsForSessions(taskId: string, stepSessionIds: string[], orchestratorSessionId?: string): number {
  const sessions = [...new Set(stepSessionIds.filter(id => typeof id === 'string' && id))];
  const clauses: string[] = [];
  const params: unknown[] = [taskId];
  if (sessions.length) {
    clauses.push(`step_session_id IN (${sessions.map(() => '?').join(', ')})`);
    params.push(...sessions);
  }
  if (orchestratorSessionId) {
    clauses.push('orchestrator_session_id = ?');
    params.push(orchestratorSessionId);
  }
  if (!clauses.length) return 0;
  const row = getDb().prepare(`SELECT count(*) AS count FROM task_deviations
    WHERE task_id=? AND (${clauses.join(' OR ')})`).get(...params) as { count: number };
  return row.count;
}
