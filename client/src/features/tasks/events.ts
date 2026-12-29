import { onServerEvent } from '@core/api/events'
import type { IterativeEvent, OrchestratorEvent, WorkEvent, WorkspaceEvent } from '@contracts'
export const onWorkEvent = (handler: (event: WorkEvent) => void) =>
  onServerEvent(event => { if (['work:update', 'work:ready_for_check', 'work:fixes_ready'].includes(event.type)) handler(event as WorkEvent) })
export const onWorkspaceEvent = (handler: (event: WorkspaceEvent) => void) =>
  onServerEvent(event => { if (['workspace:update', 'workspace:viewing'].includes(event.type)) handler(event as WorkspaceEvent) })
/** Server pushes the fresh repository list of a group task after approve/sync/stale changes. */
export type MultitaskReposUpdatedEvent = Extract<OrchestratorEvent, { type: 'multitask:repos_updated' }>
export const onMultitaskReposUpdated = (handler: (event: MultitaskReposUpdatedEvent) => void) =>
  onServerEvent(event => { if (event.type === 'multitask:repos_updated') handler(event as MultitaskReposUpdatedEvent) })
export type MultitaskEvent = Extract<OrchestratorEvent, { type: 'multitask:repos_updated' | 'multitask:finish_updated' }>
export const onMultitaskEvent = (handler: (event: MultitaskEvent) => void) =>
  onServerEvent(event => { if (event.type === 'multitask:repos_updated' || event.type === 'multitask:finish_updated') handler(event as MultitaskEvent) })
/** Server pushes iterative run snapshots, escalations and lifecycle transitions. */
export type IterativeServerEvent = IterativeEvent
const iterativeEventTypes = ['iterative_updated', 'iterative_waiting', 'iterative_finished', 'iterative_failed']
export const onIterativeEvent = (handler: (event: IterativeServerEvent) => void) =>
  onServerEvent(event => { if (iterativeEventTypes.includes(event.type)) handler(event as IterativeServerEvent) })
