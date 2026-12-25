import fs from 'node:fs';
import path from 'node:path';
import type Database from 'better-sqlite3';
import { isTextInstructionType } from '../../../../common/library-registry';

const BACKFILL_MARKER = 'library-content-sqlite-backfill';
const PLAN_REVIEW_LEVELS_MARKER = 'plan-review-levels-to-skills';

const MATERIAL_FILES: Record<string, string> = {
  'interview-instruction': 'INTERVIEW_INSTRUCTION.md',
  'architecture-template': 'ARCHITECTURE_TEMPLATE.md',
  'architecture-review-instruction': 'ARCHITECTURE_REVIEW_INSTRUCTION.md',
  'architecture-review-skill': 'ARCHITECTURE_REVIEW_SKILL.md',
  'qa-template': 'QA_TEMPLATE.md',
  'qa-review-instruction': 'QA_REVIEW_INSTRUCTION.md',
  'qa-review-skill': 'QA_REVIEW_SKILL.md',
};

interface LibraryItemPath {
  id: string;
  type: string;
  slug: string;
  detached_from: string | null;
}

function libraryDir(): string {
  return path.join(process.cwd(), 'data', 'library');
}

function contentDir(item: LibraryItemPath): string {
  return path.join(libraryDir(), `${item.type}s`, item.detached_from ? `${item.slug}~${item.id}` : item.slug);
}

function mainContentDir(item: LibraryItemPath): string {
  return path.join(libraryDir(), 'main', ...(item.detached_from ? [`${item.slug}~${item.id}`] : []));
}

function legacyContentPath(item: LibraryItemPath): string {
  if (item.type === 'main') {
    return path.join(mainContentDir(item), `${item.slug}.md`);
  }
  if (item.type === 'code-fixer-instruction') {
    return path.join(contentDir(item), 'CODE_FIXER_INSTRUCTION.md');
  }
  if (item.type === 'commit-rules') {
    return path.join(libraryDir(), 'commit-ruless', `${item.slug}~${item.id}`, 'COMMIT_RULES.md');
  }
  if (item.type === 'instruction-guide') {
    return path.join(contentDir(item), 'INSTRUCTION_GUIDE.md');
  }
  if (item.type === 'review-skill') {
    return path.join(contentDir(item), 'REVIEW_SKILL.md');
  }
  if (item.type === 'plan-review-skill') {
    return path.join(contentDir(item), 'PLAN_REVIEW_SKILL.md');
  }
  if (item.type === 'mr-rules') {
    return path.join(contentDir(item), 'MR_RULES.md');
  }
  if (item.type === 'mr-review-instruction') {
    return path.join(contentDir(item), 'MR_REVIEW_INSTRUCTION.md');
  }
  if (item.type === 'plan-review-instruction') {
    return path.join(contentDir(item), 'PLAN_REVIEW_INSTRUCTION.md');
  }
  const material = MATERIAL_FILES[item.type];
  if (material) return path.join(contentDir(item), material);
  if (item.type === 'plan-template') {
    return path.join(contentDir(item), 'PLAN_TEMPLATE.md');
  }
  return path.join(contentDir(item), `${item.type === 'skill' ? 'SKILL' : 'COMMAND'}.md`);
}

function getContentPath(item: LibraryItemPath): string {
  const legacy = legacyContentPath(item);
  return (item.type === 'main' || isTextInstructionType(item.type)) && item.type !== 'commit-rules'
    ? path.join(libraryDir(), 'texts', item.id, path.basename(legacy))
    : legacy;
}

function getOverridePath(item: LibraryItemPath, agentType: string): string {
  const dir = item.type === 'main'
    ? path.join(mainContentDir(item), 'overrides')
    : path.join(contentDir(item), 'overrides');
  return path.join(dir, `${agentType}.md`);
}

function isMissingFileError(error: unknown): boolean {
  return (error as NodeJS.ErrnoException | null | undefined)?.code === 'ENOENT';
}

function readExistingFile(filePath: string): string | null {
  try {
    return fs.readFileSync(filePath, 'utf-8');
  } catch (error) {
    if (isMissingFileError(error)) return null;
    throw error;
  }
}

function readItemContent(item: LibraryItemPath): string {
  const own = getContentPath(item);
  const content = readExistingFile(own);
  if (content !== null) return content;
  return readExistingFile(legacyContentPath(item)) ?? '';
}

/** Adds the SQLite content columns once; safe to run on every startup. */
export function addLibraryContentColumns(db: Database.Database): void {
  db.transaction(() => {
    const itemColumns = db.prepare('PRAGMA table_info(library_items)').all() as { name: string }[];
    if (itemColumns.length && !itemColumns.some(column => column.name === 'content')) {
      db.exec("ALTER TABLE library_items ADD COLUMN content TEXT NOT NULL DEFAULT ''");
    }
    const overrideColumns = db.prepare('PRAGMA table_info(library_overrides)').all() as { name: string }[];
    if (overrideColumns.length && !overrideColumns.some(column => column.name === 'content')) {
      db.exec("ALTER TABLE library_overrides ADD COLUMN content TEXT NOT NULL DEFAULT ''");
    }
  })();
}

/**
 * One-time transfer of instruction texts and agent overrides from `data/library/`
 * into SQLite. The marker is written in the same immediate transaction, so a
 * later run leaves newer SQLite edits untouched.
 */
export function backfillLibraryContentToSqlite(db: Database.Database): void {
  db.transaction(() => {
    if (db.prepare('SELECT 1 FROM app_settings WHERE key = ?').get(BACKFILL_MARKER)) return;

    const items = db.prepare(`
      SELECT id, type, slug, detached_from FROM library_items
    `).all() as LibraryItemPath[];
    const itemById = new Map(items.map(item => [item.id, item]));
    const updateItemContent = db.prepare('UPDATE library_items SET content = ? WHERE id = ?');
    for (const item of items) {
      updateItemContent.run(readItemContent(item), item.id);
    }

    const overrides = db.prepare(`
      SELECT item_id, agent_type FROM library_overrides
    `).all() as { item_id: string; agent_type: string }[];
    const updateOverrideContent = db.prepare(`
      UPDATE library_overrides SET content = ? WHERE item_id = ? AND agent_type = ?
    `);
    const deleteOverride = db.prepare(`
      DELETE FROM library_overrides WHERE item_id = ? AND agent_type = ?
    `);
    for (const override of overrides) {
      const item = itemById.get(override.item_id);
      const content = item ? readExistingFile(getOverridePath(item, override.agent_type)) : null;
      if (content === null) {
        deleteOverride.run(override.item_id, override.agent_type);
      } else {
        updateOverrideContent.run(content, override.item_id, override.agent_type);
      }
    }

    if (!db.prepare('SELECT 1 FROM app_settings WHERE key = ?').get(PLAN_REVIEW_LEVELS_MARKER)) {
      db.prepare(`
        UPDATE library_items
        SET type = 'plan-review-skill',
            slug = 'plan_review_' || substr(id, 1, 8),
            title = 'Требования к плану',
            description = ''
        WHERE type = 'plan-review-instruction' AND scope = 'project'
      `).run();
      db.prepare(`
        INSERT INTO app_settings (key, value, updated_at)
        VALUES (?, '1', datetime('now'))
      `).run(PLAN_REVIEW_LEVELS_MARKER);
    }

    db.prepare(`
      INSERT INTO app_settings (key, value, updated_at)
      VALUES (?, '1', datetime('now'))
    `).run(BACKFILL_MARKER);
  }).immediate();
}
