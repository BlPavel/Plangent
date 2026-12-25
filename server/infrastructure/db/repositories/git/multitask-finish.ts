import { getDb } from '../../schema';
import type { MultitaskFinishRun } from '../../../../models';

interface MultitaskFinishRow {
  id: string;
  parent_task_id: string;
  status: MultitaskFinishRun['status'];
  cross_link_mrs: number;
  current_index: number;
  items_json: string;
  warnings_json: string;
  created_at: string;
  updated_at: string;
}

function parseRow(row: MultitaskFinishRow): MultitaskFinishRun {
  let items: MultitaskFinishRun['items'] = [];
  let warnings: string[] = [];
  try { items = JSON.parse(row.items_json || '[]'); } catch { items = []; }
  try { warnings = JSON.parse(row.warnings_json || '[]'); } catch { warnings = []; }
  return {
    id: row.id,
    parent_task_id: row.parent_task_id,
    status: row.status,
    cross_link_mrs: !!row.cross_link_mrs,
    current_index: row.current_index,
    items: Array.isArray(items) ? items : [],
    warnings: Array.isArray(warnings) ? warnings : [],
    created_at: row.created_at,
    updated_at: row.updated_at,
  };
}

export function getMultitaskFinishRun(id: string): MultitaskFinishRun | null {
  const row = getDb().prepare('SELECT * FROM multitask_finish_runs WHERE id = ?').get(id) as MultitaskFinishRow | undefined;
  return row ? parseRow(row) : null;
}

export function getActiveMultitaskFinishRun(parentTaskId: string): MultitaskFinishRun | null {
  const row = getDb().prepare("SELECT * FROM multitask_finish_runs WHERE parent_task_id = ? AND status IN ('running', 'waiting', 'error') ORDER BY created_at DESC, rowid DESC LIMIT 1")
    .get(parentTaskId) as MultitaskFinishRow | undefined;
  return row ? parseRow(row) : null;
}

export function listMultitaskFinishRuns(parentTaskId: string): MultitaskFinishRun[] {
  const rows = getDb().prepare('SELECT * FROM multitask_finish_runs WHERE parent_task_id = ? ORDER BY created_at DESC, rowid DESC')
    .all(parentTaskId) as MultitaskFinishRow[];
  return rows.map(parseRow);
}

export function insertMultitaskFinishRun(run: MultitaskFinishRun): MultitaskFinishRun {
  const now = new Date().toISOString();
  getDb().prepare(`
    INSERT INTO multitask_finish_runs (id, parent_task_id, status, cross_link_mrs, current_index, items_json, warnings_json, created_at, updated_at)
    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
  `).run(
    run.id,
    run.parent_task_id,
    run.status,
    +(run.cross_link_mrs),
    run.current_index,
    JSON.stringify(run.items ?? []),
    JSON.stringify(run.warnings ?? []),
    run.created_at || now,
    run.updated_at || now,
  );
  return getMultitaskFinishRun(run.id)!;
}

/** Inserts the first active chain for a multitask atomically; concurrent starts get `null`. */
export function insertActiveMultitaskFinishRun(run: MultitaskFinishRun): MultitaskFinishRun | null {
  const db = getDb();
  return db.transaction(() => {
    const active = db.prepare("SELECT id FROM multitask_finish_runs WHERE parent_task_id = ? AND status IN ('running', 'waiting', 'error') LIMIT 1")
      .get(run.parent_task_id) as { id: string } | undefined;
    if (active) return null;
    return insertMultitaskFinishRun(run);
  })();
}

export interface MultitaskFinishRunPatch {
  status?: MultitaskFinishRun['status'];
  cross_link_mrs?: boolean;
  current_index?: number;
  items?: MultitaskFinishRun['items'];
  warnings?: string[];
}

export function updateMultitaskFinishRun(id: string, patch: MultitaskFinishRunPatch): MultitaskFinishRun | null {
  const current = getMultitaskFinishRun(id);
  if (!current) return null;
  const status = patch.status !== undefined ? patch.status : current.status;
  const crossLinkMrs = patch.cross_link_mrs !== undefined ? patch.cross_link_mrs : current.cross_link_mrs;
  const currentIndex = patch.current_index !== undefined ? patch.current_index : current.current_index;
  const items = patch.items !== undefined ? patch.items : current.items;
  const warnings = patch.warnings !== undefined ? patch.warnings : current.warnings;
  getDb().prepare(`
    UPDATE multitask_finish_runs SET
      status = ?, cross_link_mrs = ?, current_index = ?, items_json = ?, warnings_json = ?,
      updated_at = strftime('%Y-%m-%d %H:%M:%f', 'now')
    WHERE id = ?
  `).run(status, +crossLinkMrs, currentIndex, JSON.stringify(items), JSON.stringify(warnings), id);
  return getMultitaskFinishRun(id);
}
