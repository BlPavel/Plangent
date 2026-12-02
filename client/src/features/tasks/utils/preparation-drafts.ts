import type { MaterialType, PreparationStage } from '@contracts'

export const analysisDraftKey = (taskId: string, field: 'kind' | 'title' | 'description') => `task:${taskId}:section-new:${field}`
export const materialDraftKey = (taskId: string, type: MaterialType) => `task:${taskId}:material:${type}`
export const planDraftKey = (taskId: string) => `task:${taskId}:plan-edit`

/** Only document drafts contribute to the stage displayed in the task list. */
export function preparationStagesWithDrafts(taskId: string, drafts: Record<string, unknown>): PreparationStage[] {
  const nonBlank = (value: unknown) => typeof value === 'string' && !!value.trim()
  const hasDocument = (key: string) => {
    const draft = drafts[key] as { active: boolean; text: string } | undefined
    return draft?.active && nonBlank(draft.text)
  }
  const stages: PreparationStage[] = []
  if (drafts[analysisDraftKey(taskId, 'kind')] && (nonBlank(drafts[analysisDraftKey(taskId, 'title')]) || nonBlank(drafts[analysisDraftKey(taskId, 'description')]))) stages.push('analysis')
  for (const type of ['architecture', 'qa'] as const) {
    if (hasDocument(materialDraftKey(taskId, type))) stages.push(type)
  }
  if (hasDocument(planDraftKey(taskId))) stages.push('plan')
  return stages
}
