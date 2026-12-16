/** A file link from rendered Markdown: relative paths are project files, URLs stay with the browser. */
export interface CodeLinkFile {
  path: string
  line: number | null
}
export type CodeLinkResolution =
  | { kind: 'external' }
  | ({ kind: 'file' } & CodeLinkFile)
  | ({ kind: 'outside' } & CodeLinkFile)

interface ParsedReference {
  rawPath: string
  line: number | null
  absolute: boolean
}
interface NormalizedPath {
  path: string
  windows: boolean
}

const WINDOWS_DRIVE = /^[A-Za-z]:[\\/]/
const SCHEME = /^([A-Za-z][A-Za-z0-9+.-]*):/

function decode(value: string): string {
  try { return decodeURIComponent(value) } catch { return value }
}
function positiveLine(value: string | null | undefined): number | null {
  if (!value) return null
  const match = value.trim().match(/^L?(\d+)(?:C\d+)?$/i)
  if (!match) return null
  const line = Number(match[1])
  return Number.isSafeInteger(line) && line > 0 ? line : null
}
function hashLine(hash: string): number | null {
  if (!hash) return null
  const match = hash.match(/^L?(\d+)(?:C\d+)?(?:-L?\d+(?:C\d+)?)?$/i)
  if (!match) return null
  const line = Number(match[1])
  return Number.isSafeInteger(line) && line > 0 ? line : null
}
function splitLineSuffix(value: string): { path: string; line: number | null } {
  const column = value.match(/^(.*):(\d+):(\d+)$/)
  if (column) return { path: column[1], line: positiveLine(column[2]) }
  const line = value.match(/^(.*):(\d+)$/)
  if (line) return { path: line[1], line: positiveLine(line[2]) }
  return { path: value, line: null }
}
function normalizeSlashes(value: string): string { return value.replace(/\\/g, '/') }

function parseFileReference(raw: string): ParsedReference | null {
  let url: URL
  try { url = new URL(raw) } catch { return null }
  let path = decode(url.pathname)
  if (/^\/[A-Za-z]:\//.test(path)) path = path.slice(1)
  if (url.hostname && url.hostname !== 'localhost') path = '//' + url.hostname + path
  let line = positiveLine(url.searchParams.get('line')) ?? positiveLine(url.searchParams.get('L')) ?? hashLine(url.hash.replace(/^#/, ''))
  const suffix = splitLineSuffix(path)
  path = suffix.path
  line ??= suffix.line
  return { rawPath: path, line, absolute: true }
}
function parsePathReference(input: string): ParsedReference | null {
  let value = input.trim()
  if (!value) return null
  const hashAt = value.indexOf('#')
  const hash = hashAt >= 0 ? value.slice(hashAt + 1) : ''
  if (hashAt >= 0) value = value.slice(0, hashAt)
  const queryAt = value.indexOf('?')
  let query = ''
  if (queryAt >= 0) { query = value.slice(queryAt + 1); value = value.slice(0, queryAt) }
  let path = decode(value)
  if (!path) return null
  const params = new URLSearchParams(query)
  let line = positiveLine(params.get('line')) ?? positiveLine(params.get('L')) ?? hashLine(hash)
  const suffix = splitLineSuffix(path)
  path = suffix.path
  line ??= suffix.line
  const absolute = WINDOWS_DRIVE.test(path) || path.startsWith('/') || path.startsWith('\\\\')
  return { rawPath: path, line, absolute }
}
function parseCodeLink(href: string): ParsedReference | 'external' | null {
  const raw = href.trim()
  if (!raw || raw.startsWith('#') || raw.startsWith('?') || raw.startsWith('//')) return 'external'
  const scheme = raw.match(SCHEME)
  // Markdown-it encodes backslashes, so `C:\repo\a.ts` arrives as `C:%5Crepo%5Ca.ts`.
  if (scheme && !WINDOWS_DRIVE.test(raw) && !WINDOWS_DRIVE.test(decode(raw))) {
    if (scheme[1].toLowerCase() !== 'file') return 'external'
    return parseFileReference(raw)
  }
  return parsePathReference(raw)
}

function collapse(parts: string[]): string[] {
  const result: string[] = []
  for (const part of parts) {
    if (!part || part === '.') continue
    if (part === '..') { result.pop(); continue }
    result.push(part)
  }
  return result
}
function normalizeAbsolutePath(input: string): NormalizedPath | null {
  let path = normalizeSlashes(input.trim())
  if (/^\/[A-Za-z]:\//.test(path)) path = path.slice(1)
  if (/^[A-Za-z]:/.test(path)) {
    const drive = path.slice(0, 2).toUpperCase()
    const parts = collapse(path.slice(2).replace(/^\/+/, '').split('/'))
    return { path: parts.length ? drive + '/' + parts.join('/') : drive, windows: true }
  }
  if (path.startsWith('//')) {
    const parts = collapse(path.slice(2).split('/'))
    return parts.length >= 2 ? { path: '//' + parts.join('/'), windows: true } : null
  }
  if (path.startsWith('/')) {
    const parts = collapse(path.slice(1).split('/'))
    return { path: '/' + parts.join('/'), windows: false }
  }
  return null
}
function normalizeRelative(input: string): string | null {
  const parts: string[] = []
  for (const part of normalizeSlashes(input).split('/')) {
    if (!part || part === '.') continue
    if (part === '..') {
      if (!parts.length) return null
      parts.pop()
      continue
    }
    parts.push(part)
  }
  return parts.length ? parts.join('/') : null
}
function relativeToRoot(root: NormalizedPath, target: NormalizedPath): string | null {
  if (root.windows !== target.windows) return null
  const key = (value: NormalizedPath) => value.windows ? value.path.toLowerCase() : value.path
  const rootKey = key(root)
  const targetKey = key(target)
  if (targetKey === rootKey) return null
  const prefix = rootKey.endsWith('/') ? rootKey : rootKey + '/'
  if (!targetKey.startsWith(prefix)) return null
  return target.path.slice(prefix.length) || null
}
function resolveRelative(rawPath: string, basePath?: string): string | null {
  const path = normalizeSlashes(rawPath)
  let base = ''
  if (basePath) {
    const normalizedBase = normalizeSlashes(basePath)
    const slash = normalizedBase.lastIndexOf('/')
    base = slash >= 0 ? normalizedBase.slice(0, slash) : ''
  }
  return normalizeRelative(base ? base + '/' + path : path)
}

/**
 * Classify a Markdown link. URLs (`http`, `https`, `mailto`, protocol-relative and other schemes)
 * stay external; relative paths, project-rooted paths and `file:` URLs resolve to a project file.
 * `basePath` is the Markdown document's own path for relative document links.
 */
export function resolveCodeLink(href: string, root?: string | null, basePath?: string): CodeLinkResolution {
  const parsed = parseCodeLink(href)
  if (parsed === 'external') return { kind: 'external' }
  if (!parsed) return { kind: 'outside', path: href.trim(), line: null }
  if (parsed.absolute) {
    const target = normalizeAbsolutePath(parsed.rawPath)
    if (!target) return { kind: 'outside', path: parsed.rawPath, line: parsed.line }
    const normalizedRoot = root ? normalizeAbsolutePath(root) : null
    if (!normalizedRoot) return { kind: 'outside', path: target.path, line: parsed.line }
    const relative = relativeToRoot(normalizedRoot, target)
    if (!relative) return { kind: 'outside', path: target.path, line: parsed.line }
    return { kind: 'file', path: relative, line: parsed.line }
  }
  const relative = resolveRelative(parsed.rawPath, basePath)
  if (!relative) return { kind: 'outside', path: parsed.rawPath, line: parsed.line }
  return { kind: 'file', path: relative, line: parsed.line }
}
