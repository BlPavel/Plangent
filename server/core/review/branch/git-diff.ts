import { gitAdapter, type ChangeKind } from '../../../infrastructure/git/adapter';
import { branches, diffFile, oldFile, type GitBranch, type LineStat } from '../../../infrastructure/git/operations';

const SHA = /^[a-f0-9]{40,64}$/;
const sha = (value: string) => SHA.test(value) ? value : (() => { throw new Error('Invalid commit'); })();

export interface ReviewFile {
  path: string;
  old_path?: string;
  status: string;
  added: number;
  deleted: number;
  binary: boolean;
  /** Blob pair of the file in this range; a viewed mark is valid only while it is unchanged. */
  sig: string;
}
export interface ReviewCommit { sha: string; subject: string; author: string; date: string }

/** Only refs that exist in the repository may be reviewed; the name never reaches git as an option. */
export async function resolveRef(root: string, ref: unknown): Promise<GitBranch> {
  const found = typeof ref === 'string' ? (await branches(root)).find(b => b.ref === ref) : undefined;
  if (!found) throw new Error('Ветка не найдена. Обновите список веток.');
  return found;
}
export async function commitOf(root: string, ref: string): Promise<string> {
  return gitAdapter().repository.resolveRef(root, ref);
}
export async function mergeBase(root: string, base: string, head: string): Promise<string> {
  const result = await gitAdapter().repository.mergeBase(root, { base: sha(base), head: sha(head) });
  if (!result) throw new Error('No merge base');
  return result;
}
export async function isAncestor(root: string, ancestor: string, head: string): Promise<boolean> {
  return gitAdapter().repository.isAncestor(root, { base: sha(ancestor), head: sha(head) });
}

/** `:old new oldsha newsha status\0path[\0path]` records of a raw diff, keyed by the new path. */
export function parseRaw(output: string): Map<string, string> {
  const fields = output.split('\0'), result = new Map<string, string>();
  for (let i = 0; i < fields.length; i++) {
    const match = /^:\d+ \d+ ([0-9a-f]+) ([0-9a-f]+) ([A-Z])\d*$/.exec(fields[i]);
    if (!match) continue;
    const renamed = match[3] === 'R' || match[3] === 'C';
    if (renamed) i++;
    result.set(fields[++i], match[1] + ':' + match[2]);
  }
  return result;
}

const statusLetter: Record<ChangeKind, string> = {
  modified: 'M', added: 'A', deleted: 'D', renamed: 'R', copied: 'C', unmerged: 'U', untracked: '?',
};

export async function rangeFiles(root: string, from: string, to: string): Promise<ReviewFile[]> {
  const diff = await gitAdapter().repository.diff(root, {
    range: { commits: { from: sha(from), to: sha(to) } }, paths: [], originalPath: null,
    ignoreWhitespace: false, detectRenames: true, includeText: false, includeStats: true, includeObjects: true,
  });
  return diff.files.map(file => {
    const stat: LineStat = file.binary ? { added: 0, deleted: 0, binary: true } : { added: file.added, deleted: file.deleted };
    return {
      path: file.path,
      ...(file.originalPath ? { old_path: file.originalPath } : {}),
      status: statusLetter[file.status],
      added: stat.added, deleted: stat.deleted, binary: !!stat.binary,
      sig: (file.oldObject ?? '') + ':' + (file.newObject ?? ''),
    };
  }).sort((a, b) => a.path.localeCompare(b.path));
}
export async function rangeCommits(root: string, from: string, to: string, limit = 200): Promise<ReviewCommit[]> {
  const commits = await gitAdapter().repository.history(root, { range: { base: sha(from), head: sha(to) }, limit });
  return commits.map(commit => ({ sha: commit.id, subject: commit.subject, author: commit.authorName, date: commit.authoredAt }));
}
export async function rangeCount(root: string, from: string, to: string): Promise<number> {
  return gitAdapter().repository.historyCount(root, { base: sha(from), head: sha(to) });
}
export const fileDiff = (root: string, from: string, to: string, file: ReviewFile) =>
  diffFile(root, file.path, { base: sha(from), end: sha(to), originalPath: file.old_path });
export const fileAt = (root: string, commit: string, file: string) => oldFile(root, file, sha(commit));
