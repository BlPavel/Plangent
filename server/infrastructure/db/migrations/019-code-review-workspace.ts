import type Database from 'better-sqlite3';

export function addCodeReviewWorkspace(db: Database.Database): void {
  db.transaction(() => {
    const columns = db.prepare('PRAGMA table_info(code_review)').all() as { name: string }[];
    if (!columns.some(column => column.name === 'workspace_id')) {
      // Keep the original workspace identity even when deleting its task removes the workspace row.
      db.exec(`
        ALTER TABLE code_review ADD COLUMN workspace_id TEXT;
        DROP INDEX IF EXISTS code_review_open_branch;
        DROP INDEX IF EXISTS code_review_open_detached;
      `);
    }
    db.exec(`
      CREATE UNIQUE INDEX IF NOT EXISTS code_review_open_branch
        ON code_review(project_id, coalesce(workspace_id, ''), branch) WHERE status='open' AND branch IS NOT NULL;
      CREATE UNIQUE INDEX IF NOT EXISTS code_review_open_detached
        ON code_review(project_id, coalesce(workspace_id, ''), head_commit) WHERE status='open' AND branch IS NULL;
    `);
  })();
}
