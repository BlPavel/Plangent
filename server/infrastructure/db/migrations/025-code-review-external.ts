import type Database from 'better-sqlite3';

/** GitLab MR discussions imported as full review cards, with reply drafts and sync state. */
export function addCodeReviewExternal(db: Database.Database): void {
  const rows = db.prepare('PRAGMA table_info(code_review_item)').all() as { name: string }[];
  if (!rows.length) return;
  const columns = new Set(rows.map(column => column.name));
  const additions: [string, string][] = [
    ['external_source', "TEXT CHECK(external_source IN ('gitlab'))"],
    ['external_discussion_id', 'TEXT'],
    ['external_mr_iid', 'INTEGER'],
    ['external_mr_url', 'TEXT'],
    ['external_path', 'TEXT'],
    ['external_line', 'INTEGER'],
    ['external_notes', "TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(external_notes) AND json_type(external_notes)='array')"],
    ['external_resolved', 'INTEGER NOT NULL DEFAULT 0 CHECK(external_resolved IN (0,1))'],
    ['external_reply_draft', 'TEXT'],
  ];
  db.transaction(() => {
    for (const [name, definition] of additions) {
      if (!columns.has(name)) db.exec(`ALTER TABLE code_review_item ADD COLUMN ${name} ${definition}`);
    }
    db.exec(`CREATE UNIQUE INDEX IF NOT EXISTS code_review_item_external_discussion
      ON code_review_item(review_id, external_discussion_id) WHERE external_discussion_id IS NOT NULL`);
  })();
}
