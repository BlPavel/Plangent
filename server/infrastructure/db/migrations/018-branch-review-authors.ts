import type Database from 'better-sqlite3';

export function addBranchReviewAuthors(db: Database.Database): void {
  for (const table of ['branch_review_remarks', 'branch_questions']) {
    const columns = db.prepare('PRAGMA table_info(' + table + ')').all() as { name: string }[];
    if (!columns.some(column => column.name === 'session_id')) {
      db.exec('ALTER TABLE ' + table + " ADD COLUMN session_id TEXT NOT NULL DEFAULT ''");
    }
  }
}
