import type { SearchOptions as ContractSearchOptions } from '@contracts';
import type { SearchEvent } from '@contracts';
export type { SearchEvent } from '@contracts';
import type { ContentSearchQuery } from '../../infrastructure/files/adapter';
import { filesAdapter } from '../../infrastructure/files/adapter';
import { MAX_FILE_SIZE } from './files';

export interface SearchOptions extends ContractSearchOptions { signal?: AbortSignal }

export const MAX_MATCHES = 2000;
export const MAX_SEARCH_FILES = 200;

function searchQuery(options: SearchOptions): ContentSearchQuery {
  return {
    query: options.query,
    caseSensitive: Boolean(options.caseSensitive),
    wholeWord: Boolean(options.wholeWord),
    regex: Boolean(options.regex),
    mask: options.mask,
    maxMatches: MAX_MATCHES,
    maxFiles: MAX_SEARCH_FILES,
    maxFileSize: MAX_FILE_SIZE,
  };
}

/** Throws a 400 error for an invalid query, regex or mask before a stream starts. */
export function validateSearchQuery(options: SearchOptions): void {
  filesAdapter.validateSearchQuery(searchQuery(options));
}

export async function* searchCode(root: string, options: SearchOptions): AsyncGenerator<SearchEvent> {
  validateSearchQuery(options);
  for await (const event of filesAdapter.search(root, searchQuery(options), options.signal)) {
    yield event;
  }
}
