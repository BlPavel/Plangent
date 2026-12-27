import type Database from 'better-sqlite3';

/** Branch choices selected when a group task is created (one per repository). */
export function addTaskRepoBranches(db: Database.Database): void {
  const columns = db.prepare('PRAGMA table_info(tasks)').all() as { name: string }[];
  if (!columns.some(column => column.name === 'repo_branches_json')) {
    db.exec("ALTER TABLE tasks ADD COLUMN repo_branches_json TEXT NOT NULL DEFAULT '[]'");
  }
}
