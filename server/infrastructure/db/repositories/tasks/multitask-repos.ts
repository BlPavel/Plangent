import { getDb } from '../../schema';
import { transaction } from './transaction';

export interface MultitaskCleanupFile {
  path: string;
  tracked: boolean;
}

export interface MultitaskRepoRecord {
  id: string;
  parent_task_id: string;
  child_task_id: string;
  project_id: string;
  stage_order: number;
  position: number;
  approved: boolean;
  approved_at: string | null;
  stale: boolean;
  stale_reason: string | null;
  cleanup_files: MultitaskCleanupFile[];
  handoff_summary: string;
  created_at: string;
  updated_at: string;
}

interface MultitaskRepoRow {
  id: string;
  parent_task_id: string;
  child_task_id: string;
  project_id: string;
  stage_order: number;
  position: number;
  approved: number;
  approved_at: string | null;
  stale: number;
  stale_reason: string | null;
  cleanup_files_json: string;
  handoff_summary: string;
  created_at: string;
  updated_at: string;
}

export interface NewMultitaskRepo {
  id: string;
  parent_task_id: string;
  child_task_id: string;
  project_id: string;
  stage_order?: number;
  position?: number;
  approved?: boolean;
  approved_at?: string | null;
  stale?: boolean;
  stale_reason?: string | null;
  cleanup_files?: MultitaskCleanupFile[];
  handoff_summary?: string;
}

export interface MultitaskRepoPatch {
  approved?: boolean;
  approved_at?: string | null;
  stale?: boolean;
  stale_reason?: string | null;
  cleanup_files?: MultitaskCleanupFile[];
  handoff_summary?: string;
  stage_order?: number;
  position?: number;
}

export interface MultitaskRepoSnapshot {
  multitask_repo_id: string;
  upstream_task_id: string;
  tree_hash: string;
  head_sha: string;
  updated_at: string;
}

export interface RepoSnapshotInput {
  multitask_repo_id: string;
  upstream_task_id: string;
  tree_hash: string;
  head_sha: string;
}

function parseCleanupFiles(value: string): MultitaskCleanupFile[] {
  try {
    const parsed: unknown = JSON.parse(value);
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter((item): item is MultitaskCleanupFile => {
        if (typeof item !== 'object' || item === null) return false;
        const entry = item as { path?: unknown; tracked?: unknown };
        return typeof entry.path === 'string' && typeof entry.tracked === 'boolean';
      })
      .map(item => ({ path: item.path, tracked: item.tracked }));
  } catch {
    return [];
  }
}

function parseRow(row: MultitaskRepoRow): MultitaskRepoRecord {
  return {
    id: row.id,
    parent_task_id: row.parent_task_id,
    child_task_id: row.child_task_id,
    project_id: row.project_id,
    stage_order: row.stage_order,
    position: row.position,
    approved: !!row.approved,
    approved_at: row.approved_at,
    stale: !!row.stale,
    stale_reason: row.stale_reason,
    cleanup_files: parseCleanupFiles(row.cleanup_files_json),
    handoff_summary: row.handoff_summary,
    created_at: row.created_at,
    updated_at: row.updated_at,
  };
}

export function getMultitaskRepoById(id: string): MultitaskRepoRecord | null {
  const row = getDb().prepare('SELECT * FROM multitask_repos WHERE id = ?').get(id) as MultitaskRepoRow | undefined;
  return row ? parseRow(row) : null;
}

export function listMultitaskRepoRecords(parentTaskId: string): MultitaskRepoRecord[] {
  const rows = getDb()
    .prepare('SELECT * FROM multitask_repos WHERE parent_task_id = ? ORDER BY stage_order ASC, position ASC, created_at ASC, rowid ASC')
    .all(parentTaskId) as MultitaskRepoRow[];
  return rows.map(parseRow);
}

export function getMultitaskRepoByChildTask(childTaskId: string): MultitaskRepoRecord | null {
  const row = getDb()
    .prepare('SELECT * FROM multitask_repos WHERE child_task_id = ? ORDER BY created_at ASC, rowid ASC LIMIT 1')
    .get(childTaskId) as MultitaskRepoRow | undefined;
  return row ? parseRow(row) : null;
}

export function createMultitaskRepo(input: NewMultitaskRepo): MultitaskRepoRecord {
  return transaction(() => {
    getDb().prepare(`
      INSERT INTO multitask_repos (
        id, parent_task_id, child_task_id, project_id, stage_order, position,
        approved, approved_at, stale, stale_reason, cleanup_files_json, handoff_summary
      ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    `).run(
      input.id,
      input.parent_task_id,
      input.child_task_id,
      input.project_id,
      input.stage_order ?? 0,
      input.position ?? 0,
      +(input.approved ?? false),
      input.approved_at ?? null,
      +(input.stale ?? false),
      input.stale_reason ?? null,
      JSON.stringify(input.cleanup_files ?? []),
      input.handoff_summary ?? '',
    );
    return getMultitaskRepoById(input.id)!;
  });
}

export function updateMultitaskRepo(id: string, patch: MultitaskRepoPatch): MultitaskRepoRecord | null {
  const current = getMultitaskRepoById(id);
  if (!current) return null;
  const next = {
    approved: patch.approved !== undefined ? patch.approved : current.approved,
    approved_at: patch.approved_at !== undefined ? patch.approved_at : current.approved_at,
    stale: patch.stale !== undefined ? patch.stale : current.stale,
    stale_reason: patch.stale_reason !== undefined ? patch.stale_reason : current.stale_reason,
    cleanup_files: patch.cleanup_files !== undefined ? patch.cleanup_files : current.cleanup_files,
    handoff_summary: patch.handoff_summary !== undefined ? patch.handoff_summary : current.handoff_summary,
    stage_order: patch.stage_order !== undefined ? patch.stage_order : current.stage_order,
    position: patch.position !== undefined ? patch.position : current.position,
  };
  getDb().prepare(`
    UPDATE multitask_repos SET
      approved = ?, approved_at = ?, stale = ?, stale_reason = ?, cleanup_files_json = ?,
      handoff_summary = ?, stage_order = ?, position = ?,
      updated_at = strftime('%Y-%m-%d %H:%M:%f', 'now')
    WHERE id = ?
  `).run(
    +next.approved,
    next.approved_at,
    +next.stale,
    next.stale_reason,
    JSON.stringify(next.cleanup_files),
    next.handoff_summary,
    next.stage_order,
    next.position,
    id,
  );
  return getMultitaskRepoById(id);
}

export function upsertRepoSnapshot(input: RepoSnapshotInput): MultitaskRepoSnapshot {
  const db = getDb();
  db.prepare(`
    INSERT INTO multitask_repo_snapshots (multitask_repo_id, upstream_task_id, tree_hash, head_sha)
    VALUES (?, ?, ?, ?)
    ON CONFLICT(multitask_repo_id, upstream_task_id) DO UPDATE SET
      tree_hash = excluded.tree_hash,
      head_sha = excluded.head_sha,
      updated_at = strftime('%Y-%m-%d %H:%M:%f', 'now')
  `).run(input.multitask_repo_id, input.upstream_task_id, input.tree_hash, input.head_sha);
  return db.prepare('SELECT * FROM multitask_repo_snapshots WHERE multitask_repo_id = ? AND upstream_task_id = ?')
    .get(input.multitask_repo_id, input.upstream_task_id) as MultitaskRepoSnapshot;
}

export function listRepoSnapshots(multitaskRepoId: string): MultitaskRepoSnapshot[] {
  return getDb()
    .prepare('SELECT * FROM multitask_repo_snapshots WHERE multitask_repo_id = ? ORDER BY upstream_task_id ASC')
    .all(multitaskRepoId) as MultitaskRepoSnapshot[];
}

export function findDownstreamReposByUpstreamTask(upstreamTaskId: string): MultitaskRepoRecord[] {
  const rows = getDb().prepare(`
    SELECT mr.* FROM multitask_repos mr
    WHERE EXISTS (
      SELECT 1 FROM multitask_repo_snapshots s
      WHERE s.multitask_repo_id = mr.id AND s.upstream_task_id = ?
    )
    ORDER BY mr.stage_order ASC, mr.position ASC, mr.created_at ASC, mr.rowid ASC
  `).all(upstreamTaskId) as MultitaskRepoRow[];
  return rows.map(parseRow);
}
