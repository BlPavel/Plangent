import type { ApiError } from '@contracts'
import { browserDeveloperToken } from './developer-token'

const BASE = '/api'
/** How long a read waits for a server that is (re)starting: `tsx watch` restarts it on every source change. */
const UNREACHABLE_WAIT_MS = 30000
const UNREACHABLE = 'Сервер недоступен. Повторите, когда он запустится'

/** No server behind the address: a network failure, or the dev proxy's bodiless 5xx (the server's own errors are JSON or HTML). */
async function unreachable(result: Response) {
  return [502, 503, 504].includes(result.status)
    || result.status >= 500 && !result.headers.get('content-type')?.includes('json') && !(await result.clone().text().catch(() => '')).trim()
}
function pause(ms: number, signal?: AbortSignal) {
  return new Promise<void>((resolve, reject) => {
    if (signal?.aborted) return reject(signal.reason)
    const timer = setTimeout(() => { signal?.removeEventListener('abort', abort); resolve() }, ms)
    const abort = () => { clearTimeout(timer); reject(signal!.reason) }
    signal?.addEventListener('abort', abort, { once: true })
  })
}

async function developerToken(): Promise<string | null> {
  const electronAPI = typeof window !== 'undefined'
    ? (window as unknown as { electronAPI?: { getDeveloperToken?: () => Promise<string | null> } }).electronAPI
    : undefined
  if (electronAPI?.getDeveloperToken) {
    try {
      const token = await electronAPI.getDeveloperToken()
      if (token) return token
    } catch {
      // Fall back to the browser development token when the shell cannot provide one.
    }
  }
  return browserDeveloperToken()
}

async function response(method: string, path: string, body?: unknown, signal?: AbortSignal, keepalive?: boolean): Promise<Response> {
  const headers: Record<string, string> = { 'Content-Type': 'application/json' }
  if (/^\/(?:api\/)?(?:settings\/restrictions|assistant\/proposals\/[^/?#]+\/(?:apply|reject))(?:[/?#]|$)/.test(path)) {
    const token = await developerToken()
    if (token) headers['X-Plangent-Developer-Token'] = token
  }
  const opts: RequestInit = { method, headers, signal, keepalive }
  if (body !== undefined) opts.body = JSON.stringify(body)
  // Reads wait for a restarting server; changes are never repeated (the first one may have arrived), they fail with a clear reason.
  const started = Date.now()
  for (let attempt = 0; ; attempt++) {
    let result: Response | undefined
    try { result = await fetch(BASE + path, opts) }
    catch (cause) { if (signal?.aborted) throw signal.reason ?? cause }
    const down = !result || await unreachable(result)
    if (down && method === 'GET' && Date.now() - started < UNREACHABLE_WAIT_MS) { await pause(Math.min(250 * 2 ** attempt, 2000), signal); continue }
    if (!result || down) throw Object.assign(new Error(UNREACHABLE), { status: result?.status ?? 0, unreachable: true })
    if (!result.ok) {
      const data: ApiError | null = await result.json().catch(() => null)
      throw Object.assign(new Error(data?.error || result.statusText), data, { status: result.status })
    }
    return result
  }
}

async function request<T>(method: string, path: string, body?: unknown, signal?: AbortSignal, keepalive?: boolean): Promise<T> {
  const result = await response(method, path, body, signal, keepalive)
  return result.status === 204 ? null as T : result.json()
}

/** NDJSON consumed incrementally, including records split across network chunks. */
async function* stream<T>(path: string, signal?: AbortSignal): AsyncGenerator<T> {
  const result = await response('GET', path, undefined, signal)
  if (!result.body) throw new Error('Missing response stream')
  const reader = result.body.getReader()
  const decoder = new TextDecoder()
  let pending = ''
  const parse = (line: string): T => {
    const event = JSON.parse(line)
    if (event.type === 'error') throw new Error(event.error || 'Stream failed')
    return event as T
  }
  try {
    while (true) {
      const { value, done } = await reader.read()
      pending += decoder.decode(value, { stream: !done })
      let end: number
      while ((end = pending.indexOf('\n')) >= 0) {
        const line = pending.slice(0, end).trim()
        pending = pending.slice(end + 1)
        if (line) yield parse(line)
      }
      if (done) break
    }
    if (pending.trim()) yield parse(pending)
  } finally {
    await reader.cancel().catch(() => {})
    reader.releaseLock()
  }
}

export const api = {
  get: <T>(path: string, signal?: AbortSignal) => request<T>('GET', path, undefined, signal),
  post: <T>(path: string, body?: unknown) => request<T>('POST', path, body),
  patch: <T>(path: string, body?: unknown) => request<T>('PATCH', path, body),
  put: <T>(path: string, body?: unknown, keepalive?: boolean) => request<T>('PUT', path, body, undefined, keepalive),
  delete: <T>(path: string) => request<T>('DELETE', path),
  stream,
  text: async (path: string) => (await response('GET', path)).text(),
}

/** Append workspace without changing the existing query or callers' cancellation signals. */
export function workspaceApi(workspaceId?: string) {
  const scoped = (path: string) => workspaceId === undefined ? path : path + (path.includes('?') ? '&' : '?') + 'workspace=' + encodeURIComponent(workspaceId)
  return {
    get: <T>(path: string, signal?: AbortSignal) => api.get<T>(scoped(path), signal),
    post: <T>(path: string, body?: unknown) => api.post<T>(scoped(path), body),
    patch: <T>(path: string, body?: unknown) => api.patch<T>(scoped(path), body),
    put: <T>(path: string, body?: unknown) => api.put<T>(scoped(path), body),
    delete: <T>(path: string) => api.delete<T>(scoped(path)),
    stream: <T>(path: string, signal?: AbortSignal) => api.stream<T>(scoped(path), signal),
  }
}
