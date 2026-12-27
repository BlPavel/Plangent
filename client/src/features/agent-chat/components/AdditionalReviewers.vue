<template>
  <div class="additional-reviewers">
    <div v-for="(row, index) in rows" :key="row.id" class="reviewer-card">
      <div class="reviewer-card-head">
        <span class="reviewer-card-title">Ревьюер {{ index + 2 }}</span>
        <AppButton type="button" size="xs" variant="danger-ghost" icon :disabled="disabled" title="Убрать ревьюера" :aria-label="'Убрать ревьюера ' + (index + 2)" @click="remove(row.id)"><IconTrash /></AppButton>
      </div>
      <ReviewAgentBar label="Агент проверки" :project-id="projectId" :preferred="row.preferred" :fallback-agent-id="fallbackAgentId" read-only :disabled="disabled"
        @change="setAgent(row, $event)" />
      <AppSelect :model-value="row.choice.skill_id ?? ''" :options="skillOptions" label="Скилл ревью" block size="sm" :disabled="disabled"
        @update:model-value="setSkill(row, $event)" />
      <label v-if="contextEnabled" class="reviewer-context">
        <span>Контекст ревьюера</span>
        <AppTextarea v-model="row.choice.context" block rows="3" size="sm" :disabled="disabled" maxlength="20000"
          placeholder="Что знать агенту и на что обратить внимание" @update:model-value="publish" />
      </label>
    </div>
    <AppButton class="add-reviewer" type="button" size="xs" variant="ghost" :disabled="disabled" @click="add">Добавить ревьюера</AppButton>
  </div>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import type { CodeReviewerChoice } from '@contracts'
import AppButton from '@shared/ui/AppButton.vue'
import AppSelect from '@shared/ui/AppSelect.vue'
import AppTextarea from '@shared/ui/AppTextarea.vue'
import IconTrash from '@shared/ui/IconTrash.vue'
import ReviewAgentBar, { type ReviewAgentPick } from './ReviewAgentBar.vue'

type Preferred = { agent_id: string; model?: string; effort?: string }
const props = defineProps<{
  projectId: string
  preferred?: Preferred | null
  fallbackAgentId?: string | null
  defaultSkill: string
  skillOptions: { value: string; label: string }[]
  disabled?: boolean
  contextEnabled?: boolean
  /** Reviewers to show when the form opens (saved with an errand); the parent remounts the component to reset them. */
  initial?: CodeReviewerChoice[]
}>()
const emit = defineEmits<{ change: [choices: CodeReviewerChoice[]] }>()
type Row = { id: number; choice: CodeReviewerChoice; preferred: Preferred | null }
const rows = ref<Row[]>([])
let nextId = 0
const rowOf = (choice: CodeReviewerChoice): Row => ({
  id: nextId++,
  choice: { ...choice },
  preferred: choice.agent_id ? { agent_id: choice.agent_id, model: choice.model, effort: choice.effort } : props.preferred ?? null,
})
rows.value = (props.initial ?? []).map(rowOf)
const publish = () => emit('change', rows.value.map(row => ({ ...row.choice })))
function add() {
  rows.value.push(rowOf({ skill_id: props.defaultSkill }))
  publish()
}
function remove(id: number) {
  rows.value = rows.value.filter(row => row.id !== id)
  publish()
}
function setAgent(row: Row, { agent_id, model, effort, config }: ReviewAgentPick) {
  row.choice = { ...row.choice, agent_id, model, effort, config }
  publish()
}
function setSkill(row: Row, skill_id: string) {
  row.choice.skill_id = skill_id
  publish()
}
</script>

<style scoped>
.additional-reviewers { display: flex; flex-direction: column; gap: var(--sp-2); }
.reviewer-card { display: flex; flex-direction: column; gap: 6px; padding: 6px 8px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg2); }
.reviewer-card-head { display: flex; align-items: center; gap: var(--sp-2); min-width: 0; }
.reviewer-card-title { flex: 1; min-width: 0; color: var(--text-muted); font-size: var(--fs-xs); font-weight: var(--fw-semibold); }
.reviewer-context { display: flex; flex-direction: column; gap: var(--sp-1); color: var(--text-muted); font-size: var(--fs-xs); }
.add-reviewer { align-self: flex-start; }
</style>
