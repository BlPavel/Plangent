<template>
  <AppItemCard :accent="status === 'applied' ? 'success' : status ? 'muted' : 'blue'">
    <template #title>
      {{ proposal.rule.title }}
      <AppBadge :tone="proposal.rule.action === 'deny' ? 'danger' : 'warning'">{{ ACTION_LABELS[proposal.rule.action] }}</AppBadge>
    </template>
    <template #subtitle>
      {{ KIND_LABELS[proposal.rule.kind] }} · {{ MODE_LABELS[proposal.rule.match_mode] }} · {{ targetLabel }}
    </template>
    <code class="pattern">{{ proposal.rule.pattern }}</code>
    <p class="explanation">{{ proposal.explanation }}</p>
    <p v-if="status" class="explanation" role="status">{{ status === 'applied' ? 'Применено. Сохранённое правило в списке ограничений.' : 'Отклонено' }}</p>
    <p v-else-if="error && !open" class="error" role="alert">{{ error }}</p>
    <div v-if="!status" class="actions">
      <AppButton size="sm" variant="primary" :disabled="busy" @click="review">Проверить и применить</AppButton>
      <AppButton size="sm" variant="danger-ghost" :disabled="busy" @click="resolve({ action: 'reject' })">Отклонить</AppButton>
      <AppButton size="sm" variant="ghost" :disabled="busy" @click="$emit('discuss', `По правилу «${proposal.rule.title}»: `)">Изменить в чате</AppButton>
    </div>
  </AppItemCard>
  <AppModal
    v-if="!status"
    v-model="open"
    size="large"
    title="Проверить ограничение"
    confirm-label="Применить"
    @confirm="resolve({ action: 'apply', rule: form })"
  >
    <p class="explanation">{{ targetLabel }}</p>
    <RestrictionRuleFields v-model="form" :disabled="busy" />
    <p v-if="error" class="error" role="alert">{{ error }}</p>
  </AppModal>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { RestrictionDraft, RestrictionProposal, RestrictionProposalDecision, RestrictionProposalResolution } from '@contracts'
import { AppBadge, AppButton, AppItemCard, AppModal } from '@shared/ui'
import { errorText } from '@shared/utils/errorText'
import { useChatStore } from '@features/agent-chat'
import { settingsEndpoints } from '../api'
import { ACTION_LABELS, KIND_LABELS, MODE_LABELS } from '../utils/restriction-labels'
import RestrictionRuleFields from './RestrictionRuleFields.vue'

const props = defineProps<{ proposal: RestrictionProposal; sessionId: string; seq: number }>()
const emit = defineEmits<{ applied: []; discuss: [text: string] }>()
const chats = useChatStore()
const open = ref(false), busy = ref(false), error = ref('')
const saved = ref<RestrictionProposalResolution>()
const form = ref<RestrictionDraft>({ ...props.proposal.rule })
const status = computed(() => saved.value?.status ?? chats.snapshots[props.sessionId]?.events
  .find(event => event.payload.restrictionResolution?.proposalSeq === props.seq)?.payload.restrictionResolution?.status)
const targetLabel = computed(() => props.proposal.scope === 'global' ? 'Все проекты'
  : props.proposal.scope === 'group' ? `Группа «${props.proposal.targetName}»` : `Проект «${props.proposal.targetName}»`)
watch(status, value => { if (value === 'applied') emit('applied') })

function review() {
  form.value = { ...props.proposal.rule }
  error.value = ''
  open.value = true
}

async function resolve(body: RestrictionProposalDecision) {
  if (busy.value || status.value) return
  busy.value = true
  error.value = ''
  try {
    saved.value = await settingsEndpoints.postRestrictionsProposals({
      params: { sessionId: props.sessionId, seq: String(props.seq) }, body,
    })
    open.value = false
  } catch (cause) {
    error.value = errorText(cause)
  } finally {
    busy.value = false
  }
}
</script>

<style scoped>
.pattern { white-space: pre-wrap; overflow-wrap: anywhere; }
.explanation, .error { margin: 0; overflow-wrap: anywhere; }
.explanation { color: var(--text-muted); }
.error { color: var(--danger-hover); }
.actions { display: flex; flex-wrap: wrap; gap: var(--sp-2); }
</style>
