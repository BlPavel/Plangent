import { onServerEvent } from '@core/api/events'
import type { FeedbackEvent } from '@contracts'

/** Server pushes feedback updates after raw signals, runs, passport edits and cycle closures. */
export const onFeedbackEvent = (handler: (event: FeedbackEvent) => void): (() => void) =>
  onServerEvent<FeedbackEvent>(event => {
    if (event.type === 'feedback_updated') handler(event)
  })
