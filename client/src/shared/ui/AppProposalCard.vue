<template>
  <AppItemCard class="proposal-card" :class="status" :accent="accent ?? DEFAULT_ACCENT[status]">
    <template #title>
      <span v-if="kind" class="kind">{{ kind }}</span>
      <span v-if="title" class="title">{{ title }}</span>
      <code v-if="target" class="target">{{ target }}</code>
      <span class="status" :class="status" data-proposal-status>{{ STATUS_LABELS[status] }}</span>
    </template>

    <div v-if="explanation" class="explanation">{{ explanation }}</div>
    <slot name="notes" />

    <div v-if="fields.length" class="fields">
      <div v-for="field in fields" :key="field.label" class="field">
        <span class="field-label">{{ field.label }}</span>
        <span class="field-value">
          <del v-if="field.before !== undefined">{{ field.before || '—' }}</del>
          <span>{{ field.after || '—' }}</span>
        </span>
      </div>
    </div>

    <details v-if="diff" class="diff" :open="diffOpen" @toggle="onDiffToggle">
      <summary>
        {{ diffLabel }}
        <span class="stat"><span class="plus">+{{ stats.add }}</span><span v-if="hasBase" class="minus">−{{ stats.del }}</span></span>
        <span v-if="hasBase && !stats.add && !stats.del" class="stat-none">текст не меняется</span>
      </summary>
      <div class="diff-body"><slot name="diff" :diff="diff" :has-base="hasBase" :stats="stats" /></div>
    </details>

    <slot name="after-diff" />

    <div v-if="status === 'stale'" class="state-note stale" data-proposal-state="stale">
      {{ staleMessage }}
      <AppButton variant="link" size="md" type="button" data-action="refresh" @click="emit('refresh')">Попросить агента обновить</AppButton>
    </div>
    <div v-else-if="status === 'applied'" class="state-note applied" data-proposal-state="applied">{{ appliedMessage }}</div>
    <div v-else-if="status === 'rejected'" class="state-note" data-proposal-state="rejected">{{ rejectedMessage }}</div>

    <div v-if="error" class="error" role="alert">{{ error }}</div>

    <div v-if="status === 'pending'" class="actions">
      <AppButton size="sm" variant="primary" :disabled="busy || applyDisabled" data-action="apply" @click="emit('apply')">{{ busy ? 'Применяю…' : 'Применить' }}</AppButton>
      <AppButton size="sm" variant="danger-ghost" :disabled="busy" data-action="reject" @click="emit('reject')">Отклонить</AppButton>
      <AppButton size="sm" variant="ghost" :disabled="busy" data-action="discuss" @click="emit('discuss')">Изменить в чате</AppButton>
      <span v-if="hint" class="hint">{{ hint }}</span>
    </div>
  </AppItemCard>
</template>

<script lang="ts">
export type ProposalStatus = 'pending' | 'applied' | 'rejected' | 'stale'
export type ProposalAccent = 'blue' | 'warning' | 'success' | 'danger' | 'muted'

/** One «было → станет» row; omit `before` for a new field. */
export interface ProposalField {
  label: string
  before?: string
  after: string
}

/** Optional detailed diff block; the body is supplied through the `diff` slot. */
export interface ProposalDiff {
  /** Previous text. A non-empty value turns on change mode. */
  before?: string
  after: string
  /** Force change mode when the previous version was empty (e.g. updating an empty document). */
  hasBase?: boolean
  /** Summary label; defaults to «Изменения» in change mode and «Текст» otherwise. */
  label?: string
  /** Initial expanded state. */
  open?: boolean
}
</script>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { diffLines } from '@shared/code-viewer/text-diff'
import AppButton from './AppButton.vue'
import AppItemCard from './AppItemCard.vue'

const props = withDefaults(defineProps<{
  status: ProposalStatus
  kind?: string
  title?: string
  target?: string
  accent?: ProposalAccent
  explanation?: string
  fields?: ProposalField[]
  diff?: ProposalDiff
  staleMessage?: string
  appliedMessage?: string
  rejectedMessage?: string
  error?: string
  busy?: boolean
  applyDisabled?: boolean
  hint?: string
}>(), {
  kind: '',
  title: '',
  target: '',
  accent: undefined,
  explanation: '',
  fields: () => [],
  diff: undefined,
  staleMessage: 'Данные изменились после того, как агент подготовил предложение, поэтому применять его небезопасно.',
  appliedMessage: '✓ Применено.',
  rejectedMessage: 'Отклонено.',
  error: '',
  busy: false,
  applyDisabled: false,
  hint: '',
})

const emit = defineEmits<{
  apply: []
  reject: []
  discuss: []
  refresh: []
}>()

const STATUS_LABELS: Record<ProposalStatus, string> = {
  pending: 'ждёт решения',
  applied: 'применено',
  rejected: 'отклонено',
  stale: 'устарело',
}
const DEFAULT_ACCENT: Record<ProposalStatus, ProposalAccent> = {
  pending: 'blue',
  applied: 'success',
  rejected: 'muted',
  stale: 'muted',
}

const baseContent = computed(() => props.diff?.before ?? '')
const hasBase = computed(() => props.diff?.hasBase ?? baseContent.value.length > 0)
const lines = computed(() => props.diff ? diffLines(baseContent.value, props.diff.after) : [])
const stats = computed(() => ({
  add: lines.value.filter(line => line.kind === 'add').length,
  del: lines.value.filter(line => line.kind === 'del').length,
}))
const diffLabel = computed(() => props.diff?.label ?? (hasBase.value ? 'Изменения' : 'Текст'))
const diffOpen = ref(props.diff ? props.diff.open ?? (hasBase.value || lines.value.length <= 40) : true)

function onDiffToggle(event: Event) {
  diffOpen.value = (event.target as HTMLDetailsElement).open
}
</script>

<style scoped>
.rejected .fields,
.rejected .diff { opacity: 0.6; }

.kind { font-size: var(--fs-xs); font-weight: var(--fw-semibold); text-transform: uppercase; letter-spacing: 0.04em; color: var(--text-muted); }
.title { font-size: var(--fs-base); }
.target { font-family: var(--font-mono); font-size: var(--fs-sm); color: var(--text-muted); }
.status { margin-left: auto; font-size: var(--fs-xs); padding: 1px 8px; border-radius: var(--radius-pill); border: 1px solid var(--border); color: var(--text-muted); white-space: nowrap; }
.status.pending { color: var(--blue-hover); border-color: var(--blue-soft); background: var(--blue-soft); }
.status.applied { color: var(--accent-hover); border-color: var(--accent-soft); background: var(--accent-soft); }
.status.stale { color: var(--warning-text); border-color: var(--warning-soft); background: var(--warning-soft); }

.explanation { font-size: var(--fs-md); line-height: 1.5; white-space: pre-wrap; overflow-wrap: anywhere; }

.fields { display: flex; flex-direction: column; gap: 4px; }
.field { display: flex; gap: 10px; font-size: var(--fs-md); }
.field-label { flex: 0 0 120px; color: var(--text-muted); }
.field-value { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; overflow-wrap: anywhere; }
.field-value del { color: var(--danger-hover); opacity: 0.8; }

.diff summary { font-size: var(--fs-sm); font-weight: 600; color: var(--text-muted); cursor: pointer; user-select: none; display: flex; align-items: center; gap: 8px; }
.diff summary:hover { color: var(--text); }
.stat { display: inline-flex; gap: 6px; font-family: var(--font-mono); font-weight: 500; }
.plus { color: var(--accent-hover); }
.minus { color: var(--danger-hover); }
.stat-none { font-weight: 400; color: var(--text-faint); }
.diff-body { margin-top: var(--sp-2); max-height: 420px; overflow: hidden; }

.state-note { font-size: var(--fs-md); color: var(--text-muted); }
.state-note.stale { color: var(--warning-text); }
.state-note.applied { color: var(--accent-hover); }
.error { font-size: var(--fs-sm); color: var(--danger-hover); overflow-wrap: anywhere; }
.actions { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.hint { font-size: var(--fs-sm); color: var(--text-faint); }
</style>
