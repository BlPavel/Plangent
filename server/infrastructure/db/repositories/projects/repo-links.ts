import { getDb } from '../../schema';
import type { GroupRepoLink, GroupRepoLinkCopyRule } from '../../../../models';

interface GroupRepoLinkRow {
  id: string;
  group_id: string;
  upstream_project_id: string;
  target_project_id: string;
  position: number;
  copy_files_json: string;
  after_complete: string;
  before_start: string;
  before_finish: string;
  created_at: string;
  updated_at: string;
}

function parseCopyFiles(value: string): GroupRepoLinkCopyRule[] {
  try {
    const parsed: unknown = JSON.parse(value);
    return Array.isArray(parsed) ? parsed as GroupRepoLinkCopyRule[] : [];
  } catch {
    return [];
  }
}

function parseRow(row: GroupRepoLinkRow): GroupRepoLink {
  return {
    id: row.id,
    group_id: row.group_id,
    upstream_project_id: row.upstream_project_id,
    target_project_id: row.target_project_id,
    position: row.position,
    copy_files: parseCopyFiles(row.copy_files_json),
    after_complete: row.after_complete,
    before_start: row.before_start,
    before_finish: row.before_finish,
    created_at: row.created_at,
    updated_at: row.updated_at,
  };
}

export interface NewGroupRepoLink {
  id: string;
  group_id: string;
  upstream_project_id: string;
  target_project_id: string;
  position?: number;
  copy_files: GroupRepoLinkCopyRule[];
  after_complete: string;
  before_start: string;
  before_finish: string;
}

export interface GroupRepoLinkPatch {
  upstream_project_id?: string;
  target_project_id?: string;
  position?: number;
  copy_files?: GroupRepoLinkCopyRule[];
  after_complete?: string;
  before_start?: string;
  before_finish?: string;
}

export function listByGroup(groupId: string): GroupRepoLink[] {
  const rows = getDb()
    .prepare('SELECT * FROM group_repo_links WHERE group_id = ? ORDER BY position ASC, created_at ASC, rowid ASC')
    .all(groupId) as GroupRepoLinkRow[];
  return rows.map(parseRow);
}

export function getById(id: string): GroupRepoLink | null {
  const row = getDb().prepare('SELECT * FROM group_repo_links WHERE id = ?').get(id) as GroupRepoLinkRow | undefined;
  return row ? parseRow(row) : null;
}

export function create(input: NewGroupRepoLink): GroupRepoLink {
  const db = getDb();
  return db.transaction(() => {
    const position = input.position ?? (db
      .prepare('SELECT COALESCE(MAX(position), -1) + 1 AS next FROM group_repo_links WHERE group_id = ?')
      .get(input.group_id) as { next: number }).next;
    db.prepare(`
      INSERT INTO group_repo_links (
        id, group_id, upstream_project_id, target_project_id, position,
        copy_files_json, after_complete, before_start, before_finish
      ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
    `).run(
      input.id,
      input.group_id,
      input.upstream_project_id,
      input.target_project_id,
      position,
      JSON.stringify(input.copy_files),
      input.after_complete,
      input.before_start,
      input.before_finish,
    );
    return getById(input.id)!;
  })();
}

export function update(id: string, patch: GroupRepoLinkPatch): GroupRepoLink | null {
  const current = getById(id);
  if (!current) return null;
  const next = { ...current, ...patch };
  getDb().prepare(`
    UPDATE group_repo_links SET
      upstream_project_id = ?, target_project_id = ?, position = ?, copy_files_json = ?,
      after_complete = ?, before_start = ?, before_finish = ?,
      updated_at = strftime('%Y-%m-%d %H:%M:%f', 'now')
    WHERE id = ?
  `).run(
    next.upstream_project_id,
    next.target_project_id,
    next.position,
    JSON.stringify(next.copy_files),
    next.after_complete,
    next.before_start,
    next.before_finish,
    id,
  );
  return getById(id);
}

export function remove(id: string): boolean {
  return getDb().prepare('DELETE FROM group_repo_links WHERE id = ?').run(id).changes > 0;
}
