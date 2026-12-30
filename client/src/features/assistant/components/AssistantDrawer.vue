<template>
  <aside
    v-if="store.open"
    class="assistant-drawer"
    data-assistant-drawer
    role="complementary"
    aria-label="Помощник по Plangent"
  >
    <header class="assistant-head">
      <div class="assistant-title">
        <strong>Помощник</strong>
        <span class="assistant-subtitle">по Plangent</span>
      </div>
      <div class="assistant-head-actions">
        <AppButton variant="subtle" size="xs" title="Новый чат" data-assistant-new @click="newChat">Новый чат</AppButton>
        <AppButton
          variant="subtle"
          size="xs"
          :pressed="historyOpen"
          :title="`История чатов (${store.history.length})`"
          data-assistant-history
          @click="historyOpen = !historyOpen"
        >История</AppButton>
        <AppButton
          variant="ghost"
          size="xs"
          icon
          title="Закрыть"
          aria-label="Закрыть Помощника"
          data-assistant-close
          @click="close"
        ><IconClose /></AppButton>
      </div>
    </header>

    <div v-if="historyOpen" class="assistant-history" data-assistant-history-list>
      <div v-if="!store.history.length" class="assistant-history-empty">Чатов с Помощником пока нет.</div>
      <AppButton
        v-for="session in store.history"
        :key="session.id"
        variant="subtle"
        block
        start
        @click="selectSession(session.id)"
      >
        <span class="assistant-history-title">{{ session.title || 'Чат Помощника' }}</span>
        <span class="assistant-history-status">{{ statusLabel(session.status) }}</span>
      </AppButton>
    </div>

    <div class="assistant-body">
      <ChatView
        v-if="store.selectedSessionId"
        ref="chatRef"
        :key="store.selectedSessionId"
        :session-id="store.selectedSessionId"
        :initial-content="initial?.id === store.selectedSessionId ? initial.content : undefined"
        :cards="['propose_settings_change', 'propose_restriction_rule']"
        :no-project-context="true"
        :agent-options="chatAgentOptions"
        @session="selectSession"
      >
        <template #card="{ event }">
          <SettingsProposalCard
            v-if="event.type === 'propose_settings_change' && event.payload.settings_proposal_id"
            :key="event.seq"
            :proposal-id="event.payload.settings_proposal_id"
            @discuss="discuss"
          />
          <RestrictionProposalCard
            v-else-if="event.type === 'propose_restriction_rule' && event.payload.restrictionProposal"
            :key="event.seq"
            :proposal="event.payload.restrictionProposal"
            :session-id="event.session_id"
            :seq="event.seq"
            @discuss="discuss"
          />
        </template>
      </ChatView>

      <div v-else class="assistant-start" data-assistant-start>
        <div class="assistant-welcome">
          <h2 class="assistant-welcome-title">Чем помочь?</h2>
          <p class="assistant-welcome-text">
            Спросите, как устроен Plangent или как работает настройка. Можно попросить подготовить изменение — оно применится только после вашего подтверждения.
          </p>
        </div>

        <div class="assistant-examples">
          <AppButton
            v-for="example in EXAMPLES"
            :key="example"
            variant="subtle"
            block
            wrap
            start
            :disabled="creating || !selectedAgentId"
            data-assistant-example
            @click="startExample(example)"
          >{{ example }}</AppButton>
        </div>

        <div class="assistant-start-controls">
          <div class="assistant-field-label">Агент</div>
          <AppSelect
            id="assistant-agent-select"
            :model-value="selectedAgentId"
            :options="agentOptions"
            placeholder="Выберите агента"
            heading="Для Помощника доступны агенты с подтверждённым перехватом файловых операций"
            block
            label="Агент Помощника"
            data-assistant-agent
            @update:model-value="selectedAgentId = $event"
          />
          <p v-if="incompatibleAgents.length" class="assistant-incompatible" data-assistant-incompatible>
            Недоступны, так как адаптер не поддерживает перехват файловых операций: {{ incompatibleAgents.map(agent => agent.name).join(', ') }}.
          </p>
          <p v-if="!hasCompatibleAgent" class="assistant-warning">
            Нет совместимых агентов: добавьте агента с поддерживаемым адаптером.
          </p>
        </div>

        <ChatComposer
          :key="newChatKey"
          ref="newComposer"
          class="assistant-composer"
          project-id=""
          :draft-key="`assistant:new:${newChatKey}`"
          :initial-text="store.pendingPrompt ?? ''"
          :commands="[]"
          :busy="creating"
          :disabled="creating || !selectedAgentId"
          placeholder="Спросите о Plangent или опишите, что настроить…"
          @send="startNewChat"
          @error="startError = $event"
        />
        <AgentSettingsBar
          policy="read-only"
          :selects="resolvedSelects"
          locked
          :busy="creating"
          @change="pick"
        />
        <p v-if="startError" class="assistant-error" role="alert" data-assistant-error>{{ startError }}</p>
        <p v-else-if="store.error" class="assistant-error" role="alert">{{ store.error }}</p>
      </div>
    </div>
  </aside>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import type { AssistantAgentOption } from '@contracts'
import AppButton from '@shared/ui/AppButton.vue'
import AppSelect, { type SelectOption } from '@shared/ui/AppSelect.vue'
import { IconClose } from '@shared/ui/icons'
import {
  AgentSettingsBar,
  ChatComposer,
  ChatView,
  statusLabel,
  useAgentLaunchOptions,
  type ContentBlock,
} from '@features/agent-chat'
import { RestrictionProposalCard } from '@features/settings'
import { useAssistantStore } from '../stores/assistant'
import SettingsProposalCard from './SettingsProposalCard.vue'

const EXAMPLES = [
  'Как устроены проекты и группы Plangent?',
  'Как настроить агента для ревью и какие настройки наследуются?',
  'Помоги настроить связи репозиториев в группе.',
  'Как ограничить опасные команды и чтение файлов?',
]
const INCOMPATIBLE_REASON = 'Недоступен: адаптер не поддерживает перехват файловых операций'
const INACTIVE_REASON = 'Недоступен: агент неактивен'

const store = useAssistantStore()
const chatRef = ref<InstanceType<typeof ChatView> | null>(null)
const newComposer = ref<InstanceType<typeof ChatComposer> | null>(null)
const historyOpen = ref(false)
const startError = ref('')
const creating = ref(false)
const newChatKey = ref(0)
const initial = ref<{ id: string; content: ContentBlock[] } | null>(null)
const selectedAgentId = ref('')

const agentOptions = computed<SelectOption[]>(() => store.agents.map(agent => agentSelectOption(agent)))
const incompatibleAgents = computed(() => store.agents.filter(agent => !agent.verified_tool_interception))
const hasCompatibleAgent = computed(() => store.agents.some(agent => agent.verified_tool_interception && agent.active))
const chatAgentOptions = computed<SelectOption[]>(() => {
  const options = agentOptions.value
  const current = store.selectedSession?.agent_id
  if (current && !options.some(option => option.value === current)) {
    return [...options, { value: current, label: current }]
  }
  return options
})

function agentSelectOption(agent: AssistantAgentOption): SelectOption {
  const compatible = agent.verified_tool_interception
  const disabled = !compatible || !agent.active
  const description = !compatible ? INCOMPATIBLE_REASON : !agent.active ? INACTIVE_REASON : undefined
  return {
    value: agent.id,
    label: agent.name,
    disabled,
    ...(description ? { description } : {}),
  }
}

watch(() => store.agents, list => {
  const current = list.find(agent => agent.id === selectedAgentId.value)
  if (current?.verified_tool_interception && current.active) return
  const preferred = list.find(agent => agent.verified_tool_interception && agent.active)
  selectedAgentId.value = preferred?.id ?? ''
}, { immediate: true, deep: true })

const { resolvedSelects, launch, pick } = useAgentLaunchOptions(selectedAgentId)

let stopEvents: (() => void) | undefined
onMounted(() => {
  stopEvents = store.startEvents()
  void store.initialize()
})
onBeforeUnmount(() => {
  stopEvents?.()
})

watch(() => store.promptAt, () => {
  if (store.pendingPrompt == null) return
  initial.value = null
  newChatKey.value++
  void nextTick(() => newComposer.value?.focus?.())
}, { immediate: true })

function selectSession(id: string) {
  initial.value = null
  historyOpen.value = false
  store.selectSession(id)
}

function newChat() {
  initial.value = null
  startError.value = ''
  newChatKey.value++
  store.newChat()
  void nextTick(() => newComposer.value?.focus?.())
}

function close() {
  store.closeDrawer()
}

function discuss(text: string) {
  chatRef.value?.setText?.(text)
}

function startExample(example: string) {
  void startNewChat([{ type: 'text', text: example }])
}

async function startNewChat(content: ContentBlock[]) {
  if (creating.value) return
  if (!selectedAgentId.value) {
    startError.value = 'Выберите совместимого агента для Помощника'
    return
  }
  creating.value = true
  startError.value = ''
  try {
    const options = launch()
    const session = await store.createSession({
      agent_id: selectedAgentId.value,
      ...(options.model ? { model: options.model } : {}),
      ...(options.mode ? { mode: options.mode } : {}),
      ...(Object.keys(options.config).length ? { config: options.config } : {}),
    })
    initial.value = { id: session.id, content }
    await nextTick()
  } catch (cause) {
    startError.value = cause instanceof Error ? cause.message : String(cause)
  } finally {
    creating.value = false
  }
}
</script>

<style scoped>
.assistant-drawer {
  position: fixed;
  top: 0;
  right: 0;
  bottom: 0;
  width: min(460px, 100vw);
  max-width: 100vw;
  display: flex;
  flex-direction: column;
  background: var(--bg);
  border-left: 1px solid var(--border);
  box-shadow: var(--shadow-lg);
  z-index: var(--z-banner);
  overflow: hidden;
}
.assistant-head { flex-shrink: 0; display: flex; align-items: center; gap: var(--sp-2); min-height: 48px; padding: var(--sp-2) var(--sp-3) var(--sp-2) var(--sp-4); border-bottom: 1px solid var(--border); background: var(--bg2); }
.assistant-title { flex: 1; min-width: 0; display: flex; align-items: baseline; gap: var(--sp-2); }
.assistant-title strong { font-size: var(--fs-base); font-weight: var(--fw-semibold); }
.assistant-subtitle { font-size: var(--fs-sm); color: var(--text-faint); white-space: nowrap; }
.assistant-head-actions { display: flex; align-items: center; gap: var(--sp-1); flex-shrink: 0; }

.assistant-history { flex-shrink: 0; max-height: 220px; overflow-y: auto; padding: var(--sp-2); display: flex; flex-direction: column; gap: var(--sp-1); border-bottom: 1px solid var(--border); background: var(--bg2); }
.assistant-history-empty { padding: var(--sp-2); font-size: var(--fs-sm); color: var(--text-faint); }
.assistant-history-title { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-sm); text-align: left; }
.assistant-history-status { flex-shrink: 0; font-size: var(--fs-xs); color: var(--text-faint); }

.assistant-body { flex: 1; min-height: 0; display: flex; flex-direction: column; }

.assistant-start { flex: 1; min-height: 0; overflow-y: auto; display: flex; flex-direction: column; gap: var(--sp-4); padding: var(--sp-5); }
.assistant-welcome { display: flex; flex-direction: column; gap: var(--sp-2); }
.assistant-welcome-title { margin: 0; font-size: var(--fs-xl); font-weight: var(--fw-semibold); }
.assistant-welcome-text { margin: 0; font-size: var(--fs-md); line-height: var(--lh-prose); color: var(--text-muted); }
.assistant-examples { display: flex; flex-direction: column; gap: var(--sp-1); }
.assistant-start-controls { display: flex; flex-direction: column; gap: var(--sp-1); }
.assistant-field-label { font-size: var(--fs-sm); font-weight: var(--fw-medium); color: var(--text-muted); }
.assistant-incompatible, .assistant-warning { margin: 0; font-size: var(--fs-sm); line-height: var(--lh-normal); color: var(--warning-text); }
.assistant-composer { flex-shrink: 0; }
.assistant-error { margin: 0; font-size: var(--fs-sm); color: var(--danger-hover); overflow-wrap: anywhere; }
@media (prefers-reduced-motion: no-preference) {
  .assistant-drawer { animation: assistant-slide var(--motion-normal) ease-out; }
}
@keyframes assistant-slide {
  from { transform: translateX(16px); opacity: 0; }
  to { transform: translateX(0); opacity: 1; }
}
</style>
