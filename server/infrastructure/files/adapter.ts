/**
 * Connection of the native files module to the server.
 *
 * The addon exports one `Files` instance per process, so every consumer shares
 * the path search cache and the watcher registry. Requests and results are
 * typed objects encoded as JSON; file bytes cross the boundary as `Buffer`.
 * Native failures are restored as the server's `DomainError` with the same
 * message and HTTP status; a cancelled search or an aborted signal becomes an
 * `AbortError`.
 *
 * Watch events are routed by canonical working tree root to the subscribers
 * registered through `subscribeWatchEvents` (compared without case on Windows).
 */
import path from 'node:path';
import type { CodeFile, SearchEvent } from '@contracts';
import { DomainError } from '../../models/domain-error';
import { loadNativeAddon } from '../native/addon';
import type {
  NativeCallResult,
  NativeError,
  NativeFiles,
  NativeFilesSearchItem,
  NativeWatchEvent,
} from '../native/addon';

// ---------------------------------------------------------------------------
// Public shapes (camelCase JSON of the Rust contract)

/** A validated path inside a project root. */
export interface ResolvedPath {
  /** Absolute host path (without the Windows verbatim prefix). */
  full: string;
  /** POSIX path relative to the root; empty for the root itself. */
  relative: string;
}

/** Result of a bounded file read; `bytes` is omitted when the file is too large. */
export interface ReadBytesResult {
  path: string;
  size: number;
  bytes?: Buffer;
}

/** One element of a directory level (without Git statuses). */
export interface DirectoryEntry {
  name: string;
  path: string;
  directory: boolean;
  ignored: boolean;
}

export interface DirectoryQuery {
  /** Relative directory inside the root; an empty string means the root. */
  directory?: string;
  includeIgnored?: boolean;
}

export interface ListFilesQuery {
  includeIgnored?: boolean;
}

/** Content search query in the native contract shape. */
export interface ContentSearchQuery {
  query: string;
  caseSensitive?: boolean;
  wholeWord?: boolean;
  regex?: boolean;
  mask?: string | null;
  maxMatches?: number | null;
  maxFiles?: number | null;
  maxFileSize?: number | null;
}

export interface PathSearchQuery {
  query?: string;
  /** Maximum number of results (50 by default). */
  limit?: number;
}

export interface PathMatch {
  /** POSIX path; directories end with `/`. */
  path: string;
  dir: boolean;
}

export interface WatchOptions {
  /** Debounce delay for `changed` events (500 ms by default). */
  debounceMs?: number;
  /** Watch the local `.git` or linked worktree metadata (true by default). */
  watchGitMetadata?: boolean;
  /** Additional directories watched non-recursively. */
  extraPaths?: string[];
}

export interface WatchRegistration {
  id: string;
  root: string;
  recursive: boolean;
}

export type WatchEventSubscriber = (event: NativeWatchEvent) => void;

export interface FilesAdapter {
  resolveProjectPath(root: string, target: string): string;
  resolveCodePath(root: string, target: string, allowRoot?: boolean): string;
  isBinary(bytes: Buffer): boolean;
  validateSearchQuery(query: ContentSearchQuery): void;
  relevantChange(relativePath: string): boolean;

  readBytes(root: string, target: string, maxBytes?: number): Promise<ReadBytesResult>;
  readFile(root: string, target: string): Promise<CodeFile>;
  listDirectory(root: string, query?: DirectoryQuery): Promise<DirectoryEntry[]>;
  listFiles(root: string, query?: ListFilesQuery): Promise<string[]>;
  findPaths(root: string, query?: PathSearchQuery): Promise<PathMatch[]>;
  invalidatePathCache(root: string): void;

  search(root: string, query: ContentSearchQuery, signal?: AbortSignal): AsyncIterable<SearchEvent>;

  watch(root: string, options?: WatchOptions): WatchRegistration;
  unwatch(id: string): void;
  subscribeWatchEvents(root: string, subscriber: WatchEventSubscriber): () => void;
  shutdown(): void;
}

// ---------------------------------------------------------------------------
// Results and errors

function abortError(): Error {
  const error = new Error('The operation was aborted');
  error.name = 'AbortError';
  return error;
}

function toDomainError(error: NativeError | null | undefined): Error {
  const failure = error ?? {
    code: 'files_io',
    message: 'Files operation failed',
    status: 500,
  };
  if (failure.code === 'cancelled') return abortError();
  return new DomainError(failure.message, failure.status);
}

function decode<T>(result: NativeCallResult): T {
  if (!result.ok) throw toDomainError(result.error);
  return (result.json ? JSON.parse(result.json) : null) as T;
}

function searchQueryPayload(query: ContentSearchQuery): Record<string, unknown> {
  const payload: Record<string, unknown> = { query: query.query };
  if (query.caseSensitive !== undefined) payload.caseSensitive = query.caseSensitive;
  if (query.wholeWord !== undefined) payload.wholeWord = query.wholeWord;
  if (query.regex !== undefined) payload.regex = query.regex;
  if (query.mask !== undefined) payload.mask = query.mask;
  if (query.maxMatches !== undefined) payload.maxMatches = query.maxMatches;
  if (query.maxFiles !== undefined) payload.maxFiles = query.maxFiles;
  if (query.maxFileSize !== undefined) payload.maxFileSize = query.maxFileSize;
  return payload;
}

// ---------------------------------------------------------------------------
// Native instance and watch event routing

function rootKey(root: string): string {
  const resolved = path.resolve(root);
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
}

const watchSubscribers = new Map<string, Set<WatchEventSubscriber>>();

function routeWatchEvent(event: NativeWatchEvent): void {
  const subscribers = watchSubscribers.get(rootKey(event.root));
  if (!subscribers) return;
  for (const subscriber of [...subscribers]) subscriber(event);
}

let instance: NativeFiles | undefined;

/** The single native `Files` instance of this process. */
function nativeFiles(): NativeFiles {
  instance ??= new (loadNativeAddon().Files)(routeWatchEvent);
  return instance;
}

// ---------------------------------------------------------------------------
// Adapter

function createFilesAdapter(): FilesAdapter {
  return {
    resolveProjectPath(root, target) {
      return decode<ResolvedPath>(nativeFiles().resolveProjectPath(root, target)).full;
    },

    resolveCodePath(root, target, allowRoot = false) {
      return decode<ResolvedPath>(nativeFiles().resolveCodePath(root, target, allowRoot)).full;
    },

    isBinary(bytes) {
      return nativeFiles().isBinary(bytes);
    },

    validateSearchQuery(query) {
      decode<null>(nativeFiles().validateSearchQuery(searchQueryPayload(query)));
    },

    relevantChange(relativePath) {
      return nativeFiles().relevantChange(relativePath);
    },

    async readBytes(root, target, maxBytes) {
      const result = await nativeFiles().readBytes(root, target, maxBytes ?? null);
      if (!result.ok) throw toDomainError(result.error);
      const header = (result.json ? JSON.parse(result.json) : {}) as {
        path?: string;
        size?: number;
      };
      const read: ReadBytesResult = {
        path: header.path ?? target,
        size: header.size ?? 0,
      };
      if (result.bytes !== null && result.bytes !== undefined) read.bytes = result.bytes;
      return read;
    },

    async readFile(root, target) {
      return decode<CodeFile>(await nativeFiles().readFile(root, target));
    },

    async listDirectory(root, query = {}) {
      return decode<DirectoryEntry[]>(await nativeFiles().listDirectory(root, {
        directory: query.directory ?? '',
        includeIgnored: query.includeIgnored ?? false,
      }));
    },

    async listFiles(root, query = {}) {
      return decode<string[]>(await nativeFiles().listFiles(root, {
        includeIgnored: query.includeIgnored ?? false,
      }));
    },

    async findPaths(root, query = {}) {
      const payload: Record<string, unknown> = { query: query.query ?? '' };
      if (query.limit !== undefined) payload.limit = query.limit;
      return decode<PathMatch[]>(await nativeFiles().findPaths(root, payload));
    },

    invalidatePathCache(root) {
      nativeFiles().invalidatePathCache(root);
    },

    search(root, query, signal) {
      return {
        async *[Symbol.asyncIterator](): AsyncIterator<SearchEvent> {
          if (signal?.aborted) throw abortError();
          const files = nativeFiles();
          const operation = files.beginOperation();
          const onAbort = () => files.cancelOperation(operation);
          signal?.addEventListener('abort', onAbort, { once: true });
          let stream: string | undefined;
          try {
            const started = decode<{ stream: string }>(
              await files.searchStart(operation, root, searchQueryPayload(query)),
            );
            stream = started.stream;
            for (;;) {
              if (signal?.aborted) throw abortError();
              const item: NativeFilesSearchItem = await files.searchNext(stream);
              if (item.error) throw toDomainError(item.error);
              if (item.event) yield JSON.parse(item.event) as SearchEvent;
              if (item.done) return;
            }
          } finally {
            signal?.removeEventListener('abort', onAbort);
            if (stream !== undefined) files.searchClose(stream);
            files.endOperation(operation);
          }
        },
      };
    },

    watch(root, options = {}) {
      const payload: Record<string, unknown> = {};
      if (options.debounceMs !== undefined) payload.debounceMs = options.debounceMs;
      if (options.watchGitMetadata !== undefined) payload.watchGitMetadata = options.watchGitMetadata;
      if (options.extraPaths !== undefined) payload.extraPaths = options.extraPaths;
      return decode<WatchRegistration>(nativeFiles().watch(root, payload));
    },

    unwatch(id) {
      nativeFiles().unwatch(id);
    },

    subscribeWatchEvents(root, subscriber) {
      const key = rootKey(root);
      let subscribers = watchSubscribers.get(key);
      if (!subscribers) {
        subscribers = new Set();
        watchSubscribers.set(key, subscribers);
      }
      subscribers.add(subscriber);
      let released = false;
      return () => {
        if (released) return;
        released = true;
        subscribers.delete(subscriber);
        if (!subscribers.size && watchSubscribers.get(key) === subscribers) {
          watchSubscribers.delete(key);
        }
      };
    },

    shutdown() {
      instance?.shutdown();
    },
  };
}

/** The single files adapter of this process; it wraps the single native instance. */
export const filesAdapter: FilesAdapter = createFilesAdapter();
