import type Database from 'better-sqlite3';

/** The auto-fix configuration of a work's review (JSON CodeReviewAutoFixConfig); NULL for older works. */
export function addTaskReviewAutoFix(db: Database.Database): void {
  const columns = db.prepare('PRAGMA table_info(tasks)').all() as { name: string }[];
  if (!columns.length) return;
  if (!columns.some(column => column.name === 'review_auto_fix')) db.exec('ALTER TABLE tasks ADD COLUMN review_auto_fix TEXT');
}
