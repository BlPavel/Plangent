<template>
  <div class="additional-reviewers">
    <div v-for="row in rows" :key="row.id" class="reviewer-row">
      <ReviewAgentBar label="Агент проверки" :project-id="projectId" :preferred="row.preferred" :fallback-agent-id="fallbackAgentId" read-only :disabled="disabled"
        @change="setAgent(row, $event)" />
      <AppSelect :model-value="row.choice.skill_id ?? ''" :options="skillOptions" label="Скилл ревью" block size="sm" :disabled="disabled"
        @update:model-value="setSkill(row, $event)" />
      <label v-if="contextEnabled" class="reviewer-context">
        <span>Контекст ревьюера</span>
        <AppTextarea v-model="row.choice.context" block rows="3" size="sm" :disabled="disabled" maxlength="20000"
          placeholder="Что знать агенту и на что обратить внимание" @update:model-value="publish" />
      </label>
      <AppButton size="xs" variant="ghost" :disabled="disabled" @click="remove(row.id)">Убрать ревьюера</AppButton>
    </div>
    <AppButton class="add-reviewer" size="xs" variant="ghost" :disabled="disabled" @click="add">Добавить ревьюера</AppButton>
  </div>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import type { CodeReviewerChoice } from '@contracts'
import AppButton from '@shared/ui/AppButton.vue'
import AppSelect from '@shared/ui/AppSelect.vue'
import AppTextarea from '@shared/ui/AppTextarea.vue'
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
.additional-reviewers, .reviewer-row { display: flex; flex-direction: column; gap: var(--sp-2); }
.reviewer-row { border-top: 1px solid var(--border); padding-top: var(--sp-2); }
.reviewer-context { display: flex; flex-direction: column; gap: var(--sp-1); color: var(--text-muted); font-size: var(--fs-xs); }
.add-reviewer, .reviewer-row > button { align-self: flex-start; }
</style>
