import type Database from 'better-sqlite3';

export function addPlanReviewClosed(db: Database.Database): void {
  const columns = db.prepare('PRAGMA table_info(plan_review_remarks)').all() as { name: string }[];
  if (columns.some(column => column.name === 'closed')) return;
  db.transaction(() => {
    db.exec('ALTER TABLE plan_review_remarks ADD COLUMN closed INTEGER NOT NULL DEFAULT 0 CHECK(closed IN (0,1))');
    db.exec("UPDATE plan_review_remarks SET closed = 1 WHERE status = 'rejected'");
  })();
}
