/**
 * Browser development token channel.
 *
 * The developer passes the server token in the URL fragment
 * (`#plangent-developer-token=<token>`) or keeps it in this tab's
 * sessionStorage. A fragment is never sent to Vite or the API, so the token is
 * absent from Vite-served resources and cannot be fetched by a local process.
 */
const STORAGE_KEY = 'plangent.developer-token'
const FRAGMENT_KEY = 'plangent-developer-token'

function consumeFragmentToken(): string | null {
  if (typeof window === 'undefined') return null
  const hash = window.location.hash ?? ''
  if (!hash) return null
  const params = new URLSearchParams(hash.replace(/^#/, ''))
  const token = params.get(FRAGMENT_KEY)?.trim()
  if (!token) return null
  try { window.sessionStorage.setItem(STORAGE_KEY, token) } catch { /* storage unavailable */ }
  try {
    params.delete(FRAGMENT_KEY)
    const rest = params.toString()
    const url = `${window.location.pathname}${window.location.search}${rest ? '#' + rest : ''}`
    window.history.replaceState(window.history.state, '', url)
  } catch { /* address bar rewrite is best effort */ }
  return token
}

export function browserDeveloperToken(): string | null {
  const fromFragment = consumeFragmentToken()
  if (fromFragment) return fromFragment
  try {
    const stored = window.sessionStorage.getItem(STORAGE_KEY)?.trim()
    return stored || null
  } catch {
    return null
  }
}
