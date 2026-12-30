<template>
  <AppProposalCard
    v-if="proposal"
    class="settings-proposal"
    :status="proposal.status"
    kind="Изменение настроек"
    :title="targetLabel"
    :accent="accent"
    :explanation="proposal.explanation"
    :fields="fields"
    :diff="diff"
    :stale-message="staleMessage"
    applied-message="✓ Применено — настройки обновлены."
    rejected-message="Отклонено, настройки не менялись."
    :error="error"
    :busy="busy"
    data-settings-proposal
    @apply="apply"
    @reject="reject"
    @discuss="discuss"
    @refresh="refresh"
  >
    <template #diff="{ diff: current }">
      <div class="diff-columns">
        <div class="diff-column">
          <div class="diff-head">Было</div>
          <pre class="diff-text">{{ current.before || '—' }}</pre>
        </div>
        <div class="diff-column">
          <div class="diff-head">Стало</div>
          <pre class="diff-text">{{ current.after || '—' }}</pre>
        </div>
      </div>
    </template>
  </AppProposalCard>
  <AppItemCard v-else accent="muted"><span class="missing">Предложение не найдено.</span></AppItemCard>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import type { SettingsProposal } from '@contracts'
import { AppItemCard, AppProposalCard, type ProposalDiff, type ProposalField } from '@shared/ui'
import { useAppStore } from '@core/stores/app'
import { assistantEndpoints } from '../api'
import { useAssistantStore } from '../stores/assistant'

const props = defineProps<{ proposalId?: string; proposal?: SettingsProposal }>()
const emit = defineEmits<{ discuss: [text: string] }>()

let store: ReturnType<typeof useAssistantStore> | undefined
try {
  store = useAssistantStore()
} catch {
  store = undefined
}
let app: ReturnType<typeof useAppStore> | undefined
try {
  app = useAppStore()
} catch {
  app = undefined
}

const proposal = computed<SettingsProposal | undefined>(() =>
  props.proposal ?? (props.proposalId && store ? store.proposals[props.proposalId] : undefined))

const targetLabel = computed(() => {
  const current = proposal.value
  if (!current) return ''
  const name = current.target_name || current.target_id || ''
  switch (current.scope) {
    case 'global': return 'Глобально'
    case 'group': return `Группа «${name}»`
    case 'project': return `Проект «${name}»`
    case 'source': return `Справочник «${name}»`
    case 'agent': return `Агент «${name}»`
    default: return name
  }
})

const accent = computed(() => {
  const status = proposal.value?.status
  return status === 'applied' ? 'success' : status === 'rejected' || status === 'stale' ? 'muted' : 'blue'
})

function formatValue(value: unknown): string {
  if (value === null || value === undefined) return ''
  if (typeof value === 'string') return value
  if (typeof value === 'number' || typeof value === 'boolean') return String(value)
  try {
    return JSON.stringify(value, null, 2)
  } catch {
    return String(value)
  }
}

const fields = computed<ProposalField[]>(() => (proposal.value?.diff ?? []).map((entry, index) => {
  const beforeText = formatValue(entry.before)
  return {
    label: entry.label || entry.path || `Изменение ${index + 1}`,
    before: entry.before === null || entry.before === undefined ? undefined : beforeText,
    after: formatValue(entry.after),
  }
}))

const beforeText = computed(() => (proposal.value?.diff ?? [])
  .map(entry => `${entry.path || entry.label}: ${formatValue(entry.before) || '—'}`)
  .join('\n'))
const afterText = computed(() => (proposal.value?.diff ?? [])
  .map(entry => `${entry.path || entry.label}: ${formatValue(entry.after) || '—'}`)
  .join('\n'))
const diff = computed<ProposalDiff | undefined>(() => {
  const current = proposal.value
  if (!current || !current.diff.length) return undefined
  return {
    before: beforeText.value,
    after: afterText.value,
    hasBase: beforeText.value.length > 0,
    label: 'Подробный diff',
    open: false,
  }
})

const staleMessage = computed(() => {
  const reason = proposal.value?.stale_reason?.trim()
  return reason
    ? `Настройки изменились после того, как Помощник подготовил предложение, поэтому применять его небезопасно: ${reason}`
    : 'Настройки изменились после того, как Помощник подготовил предложение, поэтому применять его небезопасно.'
})

const busy = ref(false)
const error = ref('')

async function apply() {
  const current = proposal.value
  if (!current || busy.value) return
  busy.value = true
  error.value = ''
  try {
    if (store) await store.applyProposal(current.id)
    else await assistantEndpoints.applyProposal({ params: { id: current.id } })
    app?.toast?.('Настройки применены', 'success')
  } catch (cause) {
    error.value = cause instanceof Error ? cause.message : String(cause)
  } finally {
    busy.value = false
  }
}

async function reject() {
  const current = proposal.value
  if (!current || busy.value) return
  busy.value = true
  error.value = ''
  try {
    if (store) await store.rejectProposal(current.id)
    else await assistantEndpoints.rejectProposal({ params: { id: current.id } })
  } catch (cause) {
    error.value = cause instanceof Error ? cause.message : String(cause)
  } finally {
    busy.value = false
  }
}

function discuss() {
  if (proposal.value) emit('discuss', `По предложению настроек «${targetLabel.value}»: `)
}

function refresh() {
  if (proposal.value) {
    emit('discuss', `Настройки изменились после подготовки предложения «${targetLabel.value}». Перечитай актуальные настройки и подготовь предложение заново.`)
  }
}
</script>

<style scoped>
.missing { font-size: var(--fs-sm); color: var(--text-muted); }
.diff-columns { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: var(--sp-3); }
.diff-column { min-width: 0; display: flex; flex-direction: column; gap: var(--sp-1); }
.diff-head { font-size: var(--fs-xs); font-weight: var(--fw-semibold); text-transform: uppercase; letter-spacing: 0.04em; color: var(--text-muted); }
.diff-text { margin: 0; padding: var(--sp-2); background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-sm); font-family: var(--font-mono); font-size: var(--fs-sm); line-height: var(--lh-normal); white-space: pre-wrap; overflow-wrap: anywhere; max-height: 260px; overflow: auto; }
</style>
