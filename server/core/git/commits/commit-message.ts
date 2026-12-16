import type { GitSettings } from '../../settings';
import { gitAdapter } from '../../../infrastructure/git/adapter';

import type { Coauthor, CommitMessageInput, CommitViolation } from '@contracts';
export type { Coauthor, CommitMessageInput, CommitViolation } from '@contracts';

function messagePolicy(settings: Pick<GitSettings, 'forbidden_patterns' | 'commit_pattern'>) {
  return { forbiddenPatterns: settings.forbidden_patterns, commitPattern: settings.commit_pattern };
}
const trailer = /^\s*co-authored-by\s*:/i;
function removeCoauthorTrailers(text: string): string {
  const lines = text.replace(/\r\n?/g, '\n').split('\n');
  let continuation = false;
  return lines.filter(line => {
    if (trailer.test(line)) { continuation = true; return false; }
    if (continuation && /^\s+\S/.test(line)) return false;
    continuation = false; return true;
  }).join('\n').trimEnd();
}
export function assembleCommitMessage(input: CommitMessageInput): string {
  if (!input || typeof input.title !== 'string' || /[\r\n\0]/.test(input.title) || !input.title.trim()) throw new Error('Enter a single-line commit title');
  if (input.body !== undefined && (typeof input.body !== 'string' || input.body.includes('\0'))) throw new Error('Invalid commit description');
  if (input.includeDescription !== undefined && typeof input.includeDescription !== 'boolean') throw new Error('Invalid description flag');
  if (input.includeCoauthors !== undefined && typeof input.includeCoauthors !== 'boolean') throw new Error('Invalid coauthor flag');
  const title = removeCoauthorTrailers(input.title.trim());
  if (!title) throw new Error('Enter a commit title');
  const body = input.includeDescription ? removeCoauthorTrailers(input.body ?? '').trim() : '';
  const authors: string[] = [];
  if (input.includeCoauthors) {
    if (!Array.isArray(input.coauthors) || !input.coauthors.length || input.coauthors.length > 100) throw new Error('Specify coauthors');
    for (const author of input.coauthors) {
      if (!author || typeof author.name !== 'string' || !author.name.trim() || /[\r\n<>\0]/.test(author.name) || typeof author.email !== 'string' || !/^[^\s<>@]+@[^\s<>@]+$/.test(author.email)) throw new Error('Invalid coauthor name or email');
      authors.push('Co-authored-by: ' + author.name.trim() + ' <' + author.email + '>');
    }
  }
  return [title, body, [...new Set(authors)].join('\n')].filter(Boolean).join('\n\n');
}
export function validateCommitMessage(message: string, settings: Pick<GitSettings, 'forbidden_patterns' | 'commit_pattern'>): CommitViolation[] {
  return gitAdapter().changes.validateCommitMessage(message, messagePolicy(settings));
}
/** Strip complete matching lines and all embedded coauthor trailers before showing generated text. */
export function cleanCommitMessage(message: string, settings: Pick<GitSettings, 'forbidden_patterns'>): string {
  return gitAdapter().changes.cleanCommitMessage(
    message,
    { forbiddenPatterns: settings.forbidden_patterns, commitPattern: '' },
  );
}

/** Check the text the user typed as well as explicit coauthors, before assembly strips trailers. */
export function inspectCommitMessage(input: CommitMessageInput, settings: Pick<GitSettings, 'forbidden_patterns' | 'commit_pattern'>) {
  const message = assembleCommitMessage(input);
  const raw = [input.title.trim(), input.includeDescription ? (input.body ?? '').trim() : ''].filter(Boolean).join('\n\n');
  const rawViolations = validateCommitMessage(raw, settings);
  const addedViolations = validateCommitMessage(message, { ...settings, commit_pattern: '' }).filter(item =>
    !rawViolations.some(existing => existing.pattern === item.pattern && existing.text === item.text));
  const cleanedCoauthors = input.includeCoauthors ? (input.coauthors ?? []).filter(author =>
    !validateCommitMessage('Co-authored-by: ' + author.name + ' <' + author.email + '>', { ...settings, commit_pattern: '' }).length) : [];
  return { message, violations: [...rawViolations, ...addedViolations], cleaned: cleanCommitMessage(raw, settings), cleanedCoauthors };
}
