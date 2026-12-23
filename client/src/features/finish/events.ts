import { onServerEvent } from '@core/api/events'
import type { OrchestratorEvent } from '@contracts'

/** Server pushes the chain finish state after every repository step, pause or warning. */
export type MultitaskFinishUpdatedEvent = Extract<OrchestratorEvent, { type: 'multitask:finish_updated' }>

export const onMultitaskFinishUpdated = (handler: (event: MultitaskFinishUpdatedEvent) => void) =>
  onServerEvent(event => { if (event.type === 'multitask:finish_updated') handler(event as MultitaskFinishUpdatedEvent) })
