import type Database from 'better-sqlite3';

/** The errand's review roster (JSON array: agent, model, effort, skill and own context) and shared context; NULL for older works. */
export function addTaskReviewReviewers(db: Database.Database): void {
  const columns = db.prepare('PRAGMA table_info(tasks)').all() as { name: string }[];
  if (!columns.length) return;
  if (!columns.some(column => column.name === 'review_reviewers')) db.exec('ALTER TABLE tasks ADD COLUMN review_reviewers TEXT');
  if (!columns.some(column => column.name === 'review_context')) db.exec('ALTER TABLE tasks ADD COLUMN review_context TEXT');
}
