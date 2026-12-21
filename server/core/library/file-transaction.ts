import fs from 'fs';
import path from 'path';
import { rollbackFiles, type FileBackupEntry } from '../../infrastructure/agent-instructions/adapter';

let journal: FileBackupEntry[] | undefined;

function remember(file: string): void {
  if (!journal) return;
  journal.push({
    path: file,
    previous_bytes_base64: fs.existsSync(file) ? fs.readFileSync(file).toString('base64') : null,
  });
}

export function writeLibraryFile(file: string, content: string): void {
  remember(file);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, content, 'utf-8');
}

export function deleteLibraryFile(file: string): void {
  remember(file);
  fs.unlinkSync(file);
}

/** Adds snapshots returned by native synchronization to the active transaction journal. */
export function recordLibraryBackups(entries: FileBackupEntry[]): void {
  if (journal && entries.length) journal.push(...entries);
}

/** Includes the database commit: commit failures restore disk bytes as well. Synchronous only. */
export function withLibraryFiles<T>(work: () => T): T {
  if (journal) throw new Error('Nested library file transaction');
  const entries: FileBackupEntry[] = [];
  journal = entries;
  try {
    return work();
  } catch (error) {
    try {
      if (entries.length) rollbackFiles(entries);
    } catch (rollbackError) {
      throw new AggregateError([error, rollbackError], 'Library save and file restoration failed');
    }
    throw error;
  } finally {
    journal = undefined;
  }
}
