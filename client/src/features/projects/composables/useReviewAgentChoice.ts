import { ref, watch, type Ref } from 'vue'
import { projectsEndpoints } from '../api'

/** Who the settings pick for review, fixes or conflicts: the project's own choice, else its group's, else the global one. */
export interface ReviewAgentChoice { agentId: string; model: string; effort: string; policy: string }
export type ReviewAgentPurpose = 'review' | 'fixer' | 'conflict'

/**
 * Agent of a project's settings for the given role; `choice` is null when none is named there,
 * `loaded` — once the answer is known. An unset fixer agent falls back to the review agent,
 * and an unset conflict agent falls back to the git agent.
 */
export function useReviewAgentChoice(
  projectId: () => string,
  purpose: () => ReviewAgentPurpose = () => 'review',
): { choice: Ref<ReviewAgentChoice | null>; loaded: Ref<boolean>; load: () => Promise<void> } {
  const choice = ref<ReviewAgentChoice | null>(null), loaded = ref(false)
  async function load() {
    const id = projectId(), role = purpose()
    const current = () => id === projectId() && role === purpose()
    try {
      const { values } = await projectsEndpoints.gitSettings({ params: { id } })
      if (!current()) return
      const selected = role === 'conflict'
        ? values.conflict_agent_id
          ? { agentId: values.conflict_agent_id, model: values.conflict_agent_model, effort: values.conflict_agent_effort }
          : { agentId: values.git_agent_id, model: values.git_agent_model, effort: values.git_agent_effort }
        : role === 'fixer' && values.fixer_agent_id
          ? { agentId: values.fixer_agent_id, model: values.fixer_agent_model, effort: values.fixer_agent_effort }
          : { agentId: values.review_agent_id, model: values.review_agent_model, effort: values.review_agent_effort }
      choice.value = selected.agentId
        ? { ...selected, policy: role === 'fixer' ? values.fixer_agent_policy : '' }
        : null
    } catch { if (current()) choice.value = null }
    if (current()) loaded.value = true
  }
  watch([projectId, purpose], () => { choice.value = null; loaded.value = false; void load() }, { immediate: true })
  return { choice, loaded, load }
}
