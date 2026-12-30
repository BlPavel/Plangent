import { onServerEvent } from '@core/api/events'
import type {
  ServerEvent,
  SettingsChangedEvent,
  SettingsProposal,
  SettingsProposalEvent,
} from '@contracts'
import { onSettingsChanged } from '@features/settings'
import { useProjectsStore } from '@features/projects'
import { useAgentsStore } from '@features/agents'
import { useFeedbackStore } from '@features/feedback'

export interface AssistantEventHandlers {
  onProposal: (proposal: SettingsProposal) => void
  onSettingsChanged?: (event: SettingsChangedEvent) => void
}

function refreshSettingsStores(event: SettingsChangedEvent): void {
  try {
    const projects = useProjectsStore()
    if (event.areas.some(area => ['projects', 'sources', 'repo_links', 'git_settings', 'roles', 'queue', 'feedback'].includes(area))) {
      void projects.load().catch(() => {})
    }
  } catch {
    // Pinia may be unavailable in isolated unit tests.
  }
  try {
    const agents = useAgentsStore()
    if (event.areas.some(area => area === 'agents' || area === 'roles')) void agents.load().catch(() => {})
  } catch {
    // Pinia may be unavailable in isolated unit tests.
  }
  try {
    const feedback = useFeedbackStore()
    if (event.areas.includes('feedback') && (event.scope === 'global' || event.scope === 'group' || event.scope === 'project')) {
      const key = event.scope === 'global' ? 'global' : `${event.scope}:${event.targetId ?? ''}`
      if (Object.prototype.hasOwnProperty.call(feedback.settings ?? {}, key)) {
        void feedback.loadSettings(
          event.scope === 'global' ? 'global' : event.scope,
          event.scope === 'global' ? undefined : event.targetId ?? undefined,
        ).catch(() => {})
      }
    }
  } catch {
    // Pinia may be unavailable in isolated unit tests.
  }
}

/** Subscribes the Assistant store to proposal cards and shared settings updates. */
export function subscribeAssistantEvents(handlers: AssistantEventHandlers): () => void {
  const stopProposal = onServerEvent<ServerEvent | SettingsProposalEvent>(event => {
    if (event.type !== 'settings_proposal') return
    const proposal = (event as SettingsProposalEvent).proposal
    if (proposal) handlers.onProposal(proposal)
  })
  const stopChanged = onSettingsChanged(event => {
    refreshSettingsStores(event)
    handlers.onSettingsChanged?.(event)
  })
  return () => {
    stopProposal()
    stopChanged()
  }
}
