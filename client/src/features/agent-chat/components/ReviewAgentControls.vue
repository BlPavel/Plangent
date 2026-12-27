<template>
  <div class="ar-agent">
    <div class="ar-summary">
      <span class="ar-dot" :class="session.status" />
      <div class="ar-identity">
        <span class="ar-name" :title="rangeLabel">{{ agentName }}</span>
        <span class="ar-skill">{{ skill }}</span>
      </div>
      <span class="ar-status" role="status">{{ status }}</span>
    </div>
    <div v-if="!pending" class="ar-actions">
      <AppButton v-if="running" size="xs" variant="ghost" :disabled="stopping" @click="emit('stop')">Остановить</AppButton>
      <AppButton size="xs" variant="ghost" :title="journal === session.id ? journalBackTitle : 'Полный лог агента: рассуждения, команды, настройки модели'" @click="emit('update:journal', journal === session.id ? '' : session.id)">{{ journal === session.id ? '← ' + journalBackLabel : 'Журнал' }}</AppButton>
    </div>
  </div>
  <div class="ar-usage">
    <span>Контекст и лимиты</span>
    <UsageMeter :agent-id="session.agent_id" :model="session.model" :usage="(session.metadata.usage as UsageInfo | undefined) ?? null" placement="below" show-unavailable />
  </div>
</template>

<script setup lang="ts">
import AppButton from '@shared/ui/AppButton.vue'
import UsageMeter, { type UsageInfo } from './UsageMeter.vue'
import type { ChatSession } from '../stores/sessions'

withDefaults(defineProps<{ session: ChatSession; agentName: string; skill: string; status: string; rangeLabel?: string; running: boolean; stopping: boolean; journal: string; journalBackLabel?: string; journalBackTitle?: string; /** The launch is still being prepared: no session to stop or open yet. */ pending?: boolean }>(), { rangeLabel: '', journalBackLabel: 'Замечания', journalBackTitle: 'Вернуться к замечаниям', pending: false })
const emit = defineEmits<{ stop: []; 'update:journal': [id: string] }>()
</script>

<style scoped>
.ar-agent { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); }
.ar-summary { flex: 1 1 10rem; min-width: 0; display: grid; grid-template-columns: auto minmax(0, 1fr); gap: var(--sp-1) var(--sp-2); }
.ar-identity { display: flex; flex-wrap: wrap; align-items: baseline; column-gap: var(--sp-2); }
.ar-actions { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: var(--sp-1); margin-inline-start: auto; }
.ar-usage { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--sp-2); color: var(--text-muted); font-size: var(--fs-xs); }
.ar-name { font-weight: var(--fw-semibold); overflow-wrap: anywhere; }
.ar-skill, .ar-status { color: var(--text-muted); font-size: var(--fs-xs); overflow-wrap: anywhere; }
.ar-status { grid-column: 2; }
.ar-dot { width: 7px; height: 7px; margin-block-start: calc((1lh - 7px) / 2); border-radius: var(--radius-round); background: var(--border-strong); }
.ar-dot.thinking, .ar-dot.starting { background: var(--blue-hover); animation: ar-pulse 1.4s ease-in-out infinite; }
.ar-dot.waiting { background: var(--warning-text); }
.ar-dot.complete, .ar-dot.ready { background: var(--accent-hover); }
.ar-dot.error { background: var(--danger-hover); }
@keyframes ar-pulse { 50% { opacity: 0.35; } }
</style>
