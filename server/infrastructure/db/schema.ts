import Database from 'better-sqlite3';
import path from 'path';
import fs from 'fs';

import { DATA_DIR } from '../paths';
export { DATA_DIR } from '../paths';
export const DB_PATH = path.join(DATA_DIR, 'plangent.db');

let _db: Database.Database | null = null;
const closeHandlers = new Set<() => void>();

/**
 * Runs work synchronously before `better-sqlite3` closes the file.
 *
 * Native modules that hold their own SQLite connection register here (on the
 * `plangent-node` side), so `closeDb()` releases their file descriptor first
 * and the data directory can be removed on Windows. Returns an unsubscribe.
 */
export function onDbClose(handler: () => void): () => void {
  closeHandlers.add(handler);
  return () => closeHandlers.delete(handler);
}

export function closeDb(): void {
  const db = _db;
  _db = null;
  for (const handler of closeHandlers) {
    try {
      handler();
    } catch {
      // Releasing the native handle must not block the JS database from closing.
    }
  }
  if (db?.open) db.close();
}

export function getDb(): Database.Database {
  if (_db) return _db;
  fs.mkdirSync(DATA_DIR, { recursive: true });
  _db = new Database(DB_PATH);
  _db.pragma('journal_mode = WAL');
  _db.pragma('foreign_keys = ON');
  _db.pragma('busy_timeout = 5000');
  migrate(_db);
  return _db;
}

export { migrate } from './migrations/001-schema';
import { migrate } from './migrations/001-schema';

/** Run synchronous work atomically; nested calls use SQLite savepoints. */
export function inTransaction<T>(work: () => T): T { return getDb().transaction(work)(); }
