<template>
  <AppModal
    :model-value="modelValue"
    :title="cycle ? `Паспорт цикла ${cycle.cycle_number}` : 'Паспорт цикла'"
    size="large"
    @update:model-value="close"
  >
    <p class="modal-note">
      Принятые правки инструкций и скиллов заполняются автоматически. Внешние правки — например, правило линтера или шаг CI — добавьте вручную.
      Новый цикл закроет текущий с этим паспортом и откроет следующий.
    </p>

    <div v-if="!entries.length" class="empty-note">Паспорт пока пуст.</div>
    <div v-else class="entries">
      <template v-for="(entry, index) in entries" :key="entry.key">
        <AppItemCard v-if="entry.source === 'proposal'" compact nested class="passport-entry">
          <template #title>
            <span>{{ entry.summary || entry.target_ref }}</span>
            <AppBadge tone="done">Принято предложение</AppBadge>
          </template>
          <div class="entry-meta">
            {{ entryKindLabel(entry.target_kind) }} · {{ entry.target_ref }}<template v-if="entry.target_categories"> · {{ entry.target_categories }}</template>
          </div>
        </AppItemCard>
        <AppItemCard v-else compact nested class="passport-entry" :data-manual-entry="index">
          <template #title>
            <span>Внешняя правка</span>
            <AppBadge tone="blue">Вручную</AppBadge>
          </template>
          <template #actions>
            <AppButton size="xs" variant="danger-subtle" :disabled="busy" aria-label="Удалить правку" @click="removeEntry(index)">Удалить</AppButton>
          </template>
          <div class="manual-fields">
            <FormField v-model="entry.target_ref" label="Правка" placeholder="Например: ESLint · правило no-explicit-any" size="sm" :disabled="busy" />
            <FormField v-model="entry.summary" label="Описание" type="textarea" :rows="2" placeholder="Что сделано и зачем" size="sm" :disabled="busy" />
            <FormField v-model="entry.target_categories" label="Категории" placeholder="Через запятую: code-style, api-contract" size="sm" :disabled="busy" />
          </div>
        </AppItemCard>
      </template>
    </div>

    <div class="add-row">
      <AppButton size="sm" variant="ghost" data-passport-add :disabled="busy" @click="addManual">+ Добавить правку</AppButton>
    </div>
    <p v-if="invalidManual" class="hint" role="status">Заполните поле «Правка» у каждой добавленной внешней правки.</p>
    <p v-if="notice" class="notice" role="status">{{ notice }}</p>
    <p v-if="error" class="error" role="alert">{{ error }}</p>

    <template #actions>
      <AppButton variant="ghost" :disabled="busy" @click="close">Отмена</AppButton>
      <AppButton variant="ghost" data-passport-save :disabled="!canSubmit" @click="save">{{ busy ? 'Сохранение…' : 'Сохранить паспорт' }}</AppButton>
      <AppButton variant="primary" data-passport-close :disabled="!canSubmit" @click="closeCycle">{{ busy ? 'Закрытие…' : 'Начать новый цикл' }}</AppButton>
    </template>
  </AppModal>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { CyclePassportEntry, FeedbackCycle } from '@contracts'
import AppBadge from '@shared/ui/AppBadge.vue'
import AppButton from '@shared/ui/AppButton.vue'
import AppItemCard from '@shared/ui/AppItemCard.vue'
import AppModal from '@shared/ui/AppModal.vue'
import FormField from '@shared/ui/FormField.vue'
import type { PassportEntryInput } from '../stores/feedback'

interface DraftEntry {
  key: string
  source: 'proposal' | 'manual'
  proposal_id: string | null
  target_kind: 'instruction' | 'skill' | 'external'
  target_ref: string
  summary: string
  target_categories: string
}

const props = withDefaults(defineProps<{
  modelValue: boolean
  cycle: FeedbackCycle | null
  busy?: boolean
  error?: string
  notice?: string
}>(), { busy: false, error: '', notice: '' })
const emit = defineEmits<{
  'update:modelValue': [value: boolean]
  save: [entries: PassportEntryInput[]]
  'close-cycle': [entries: PassportEntryInput[]]
}>()

let nextKey = 0
const entries = ref<DraftEntry[]>([])

function toDraft(entry: CyclePassportEntry): DraftEntry {
  return {
    key: `passport-${++nextKey}`,
    source: entry.source,
    proposal_id: entry.proposal_id ?? null,
    target_kind: entry.target_kind,
    target_ref: entry.target_ref,
    summary: entry.summary,
    target_categories: entry.target_categories.join(', '),
  }
}

function seed() {
  entries.value = (props.cycle?.passport ?? []).map(toDraft)
}

// Re-seed only when the dialog opens or another cycle starts; background dashboard
// refreshes must not erase the developer's unsaved edits.
watch([() => props.modelValue, () => props.cycle?.id], ([visible, cycleId], previous) => {
  if (!visible) return
  if (!previous || !previous[0] || previous[1] !== cycleId) seed()
}, { immediate: true })

function addManual() {
  entries.value.push({
    key: `passport-${++nextKey}`,
    source: 'manual',
    proposal_id: null,
    target_kind: 'external',
    target_ref: '',
    summary: '',
    target_categories: '',
  })
}

function removeEntry(index: number) {
  entries.value.splice(index, 1)
}

function parseCategories(value: string): string[] {
  return [...new Set(value.split(/[,;\n]/).map(item => item.trim()).filter(Boolean))]
}

const invalidManual = computed(() => entries.value.some(entry => entry.source === 'manual' && !entry.target_ref.trim()))
const canSubmit = computed(() => !props.busy && !invalidManual.value)

function payload(): PassportEntryInput[] {
  return entries.value.map(entry => ({
    source: entry.source,
    proposal_id: entry.source === 'proposal' ? entry.proposal_id : null,
    target_kind: entry.target_kind,
    target_ref: entry.source === 'manual' ? entry.target_ref.trim() : entry.target_ref,
    summary: entry.source === 'manual' ? entry.summary.trim() : entry.summary,
    target_categories: parseCategories(entry.target_categories),
  }))
}

function save() {
  if (!canSubmit.value) return
  emit('save', payload())
}

function closeCycle() {
  if (!canSubmit.value) return
  emit('close-cycle', payload())
}

function close() {
  if (!props.busy) emit('update:modelValue', false)
}

const ENTRY_KIND_LABEL: Record<CyclePassportEntry['target_kind'], string> = {
  instruction: 'Инструкция',
  skill: 'Скилл',
  external: 'Внешняя правка',
}
function entryKindLabel(kind: CyclePassportEntry['target_kind']): string { return ENTRY_KIND_LABEL[kind] ?? kind }
</script>

<style scoped>
.modal-note { font-size: var(--fs-sm); line-height: 1.45; color: var(--text-muted); }
.empty-note { font-size: var(--fs-sm); color: var(--text-faint); }
.entries { display: flex; flex-direction: column; gap: var(--sp-2); }
.passport-entry { min-width: 0; }
.entry-meta { font-size: var(--fs-xs); color: var(--text-muted); overflow-wrap: anywhere; }
.manual-fields { display: flex; flex-direction: column; gap: var(--sp-2); }
.add-row { display: flex; justify-content: flex-start; }
.hint { font-size: var(--fs-xs); color: var(--warning-text); }
.notice { font-size: var(--fs-sm); color: var(--accent-hover); }
.error { font-size: var(--fs-sm); color: var(--danger-hover); overflow-wrap: anywhere; }
</style>
