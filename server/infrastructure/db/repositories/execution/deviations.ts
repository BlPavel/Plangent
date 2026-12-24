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
}

/** Run synchronous work atomically; nested calls use SQLite savepoints. */
export function runDeviationsTransaction<T>(work: () => T): T {
  return inTransaction(work);
}

export function rowsSelectDeviations(taskId: string, status?: string): DeviationRow[] {
  const db = getDb();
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
      (id, task_id, project_id, step_ids, plan_version, source, step_session_id, orchestrator_session_id, summary, reason)
      VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`);
    const select = db.prepare('SELECT * FROM task_deviations WHERE id=?');
    for (const row of rows) {
      insert.run(row.id, row.task_id, row.project_id ?? null, row.step_ids, row.plan_version, row.source,
        row.step_session_id, row.orchestrator_session_id, row.summary, row.reason);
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

/** Move open records to another status; already closed records keep their status. */
export function updateOpenDeviationsStatus(ids: string[], status: string): number {
  if (!ids.length) return 0;
  return runDeviationsTransaction(() => {
    const update = getDb().prepare(`UPDATE task_deviations
      SET status=?, updated_at=strftime('%Y-%m-%d %H:%M:%f', 'now')
      WHERE id=? AND status='open'`);
    let updated = 0;
    for (const id of ids) updated += update.run(status, id).changes;
    return updated;
  });
}

export function updateDeviationStepIds(deviationId: string, stepIdsJson: string): number {
  return getDb().prepare(`UPDATE task_deviations
    SET step_ids=?, updated_at=strftime('%Y-%m-%d %H:%M:%f', 'now')
    WHERE id=?`).run(stepIdsJson, deviationId).changes;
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
