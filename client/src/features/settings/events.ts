import { onServerEvent } from '@core/api/events'
import type { SettingsChangedEvent } from '@contracts'

type SettingsChangedHandler = (event: SettingsChangedEvent) => void

const listeners = new Set<SettingsChangedHandler>()
let stopSubscription: (() => void) | undefined

function subscribe() {
  if (stopSubscription) return
  if (typeof location === 'undefined' || typeof WebSocket === 'undefined') return
  try {
    stopSubscription = onServerEvent<SettingsChangedEvent>(event => {
      if (event.type === 'settings_changed') notifySettingsChanged(event)
    })
  } catch {
    stopSubscription = undefined
  }
}

function unsubscribeIfIdle() {
  if (listeners.size || !stopSubscription) return
  const stop = stopSubscription
  stopSubscription = undefined
  stop()
}

/** Delivers WS `settings_changed` to mounted forms and other interested features. */
export function notifySettingsChanged(event: SettingsChangedEvent): void {
  for (const listener of [...listeners]) {
    try {
      listener(event)
    } catch {
      // One broken form must not prevent other mounted forms from refreshing.
    }
  }
}

export function onSettingsChanged(handler: SettingsChangedHandler): () => void {
  listeners.add(handler)
  subscribe()
  return () => {
    listeners.delete(handler)
    unsubscribeIfIdle()
  }
}
