<template>
  <FormField label="Название" v-slot="{ id }">
    <AppInput :id="id" v-model="form.title" placeholder="Например, Секреты" :disabled="disabled" />
  </FormField>
  <div class="rule-selects">
    <FormField label="Тип" v-slot="{ id }">
      <AppSelect :id="id" :model-value="form.kind" :options="kinds" block :disabled="disabled" @update:model-value="setKind" />
    </FormField>
    <FormField label="Сопоставление" v-slot="{ id }">
      <AppSelect :id="id" :model-value="form.match_mode" :options="modes" block :disabled="disabled" @update:model-value="form.match_mode = $event as RestrictionMatchMode" />
    </FormField>
    <FormField label="Действие" v-slot="{ id }">
      <AppSelect :id="id" :model-value="form.action" :options="actions" block :disabled="disabled" @update:model-value="form.action = $event as RestrictionAction" />
    </FormField>
  </div>
  <FormField label="Шаблон" :hint="patternHint" v-slot="{ id }">
    <AppInput :id="id" v-model="form.pattern" :placeholder="patternPlaceholder" mono block :disabled="disabled" />
  </FormField>
  <FormField v-model="form.description" label="Описание" type="textarea" :rows="2" placeholder="Зачем нужно правило" :disabled="disabled" />
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { RestrictionAction, RestrictionDraft, RestrictionKind, RestrictionMatchMode } from '@contracts'
import { AppInput, AppSelect, FormField } from '@shared/ui'
import { KIND_LABELS, ACTION_LABELS, MODE_LABELS } from '../utils/restriction-labels'

const form = defineModel<RestrictionDraft>({ required: true })
defineProps<{ disabled?: boolean }>()
const kinds = Object.entries(KIND_LABELS).map(([value, label]) => ({ value, label }))
const actions = Object.entries(ACTION_LABELS).map(([value, label]) => ({ value, label }))
const modes = computed(() => Object.entries(MODE_LABELS)
  .filter(([value]) => form.value.kind === 'command' ? value !== 'glob' : value === 'glob')
  .map(([value, label]) => ({ value, label })))
const patternHint = computed(() => {
  if (form.value.kind !== 'command') return 'Маска пути относительно проекта, например .env, **/*.pem или secrets/**'
  return form.value.match_mode === 'regex' ? 'Регулярное выражение, например rm\\s+-rf' : 'Часть текста команды, например curl'
})
const patternPlaceholder = computed(() => form.value.kind !== 'command'
  ? '.env'
  : form.value.match_mode === 'regex' ? 'rm\\s+-rf' : 'curl')

function setKind(value: string) {
  const kind = value as RestrictionKind
  const current = form.value.match_mode
  form.value = { ...form.value, kind, match_mode: kind === 'command' ? (current === 'glob' ? 'substring' : current) : 'glob' }
}
</script>

<style scoped>
.rule-selects { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 180px), 1fr)); gap: var(--sp-3); }
</style>
