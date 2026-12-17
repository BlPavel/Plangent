import fs from 'node:fs/promises';

/** Quotes an argument for the user's shell; plain names stay untouched. */
export function quoteArg(value: string): string {
  return /^[A-Za-z0-9_./:@%+=,-]+$/.test(value) ? value : JSON.stringify(value);
}

/** Label inside a nested project directory: `client: dev`. */
export function labelFor(relDir: string, name: string): string {
  return relDir ? `${relDir}: ${name}` : name;
}

/** Rank common development commands first; ties keep provider/file order. */
export function commandRank(name: string, command: string): number {
  const text = `${name} ${command}`.toLowerCase();
  if (/\b(dev|start|serve|server|run|watch)\b/.test(text)) return 0;
  if (/\b(test|check|spec|verify)\b/.test(text)) return 20;
  if (/\b(build|compile|package|bundle)\b/.test(text)) return 30;
  if (/\b(lint|format|fmt|typecheck|clippy)\b/.test(text)) return 40;
  return 50;
}

export async function readText(path: string): Promise<string | null> {
  try {
    return await fs.readFile(path, 'utf8');
  } catch {
    return null;
  }
}

export async function readJson<T>(path: string): Promise<T | null> {
  const text = await readText(path);
  if (text === null) return null;
  try {
    return JSON.parse(text.replace(/^\uFEFF/, '')) as T;
  } catch {
    return null;
  }
}

export async function isFile(path: string): Promise<boolean> {
  try {
    return (await fs.stat(path)).isFile();
  } catch {
    return false;
  }
}

export async function isDirectory(path: string): Promise<boolean> {
  try {
    return (await fs.stat(path)).isDirectory();
  } catch {
    return false;
  }
}
