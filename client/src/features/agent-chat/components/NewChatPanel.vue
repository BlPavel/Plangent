<template>
  <div class="new-chat" :class="{ compact }">
    <div v-if="!compact" class="new-chat-center">
      <h2 class="new-chat-title">{{ title }}</h2>
      <p class="new-chat-text">{{ text }}</p>
      <div class="new-chat-options">
        <AppSelect :model-value="agentId" :options="agentList" placeholder="Агент" block @update:model-value="setAgent" />
      </div>
    </div>
    <div class="new-chat-dock">
      <template v-if="compact">
        <div class="new-chat-row">
          <span class="new-chat-label">{{ title }}</span>
          <AppSelect :model-value="agentId" :options="agentList" placeholder="Агент" size="sm" block @update:model-value="setAgent" />
          <slot name="actions" />
        </div>
        <p v-if="text" class="new-chat-hint">{{ text }}</p>
      </template>
      <ChatComposer v-if="!compact" :draft-key="draftKey!" :initial-text="initialText" :commands="availableCommands" :project-id="projectId" :workspace-id="workspaceId" :placeholder="placeholder" :disabled="!agentId || busy || starting" @send="start" @error="localError = $event">
        <template v-if="git" #tools>
          <AppButton type="button" variant="subtle" size="xs" :pressed="gitForTurn" title="Разрешить Git-действия на один ход" @click="gitForTurn = !gitForTurn">Git</AppButton>
        </template>
        <template #status><UsageMeter v-if="agentId" :agent-id="agentId" :model="usageModel" /></template>
      </ChatComposer>
      <AgentSettingsBar :policy="fixedPolicy ?? policy" :selects="resolvedSelects" :locked="!!fixedPolicy" @policy="policy = $event" @change="pick">
        <span v-if="optionsState === 'loading'" class="options-note">Загружаю модели агента…</span>
        <span v-else-if="installRequired && installMode === 'never'" class="options-note">Агент не установлен · установите вручную<template v-if="installRequired.install?.package">: <code>npm install -g {{ installRequired.install.package }}</code></template></span>
        <span v-else-if="installRequired" class="options-note">Агент не установлен · <AppButton variant="link" size="xs" :disabled="installing" @click="installAgent">{{ installing ? 'Установка…' : 'Установить' }}</AppButton></span>
        <span v-else-if="optionsState" class="options-note" :title="optionsState">Не удалось получить настройки агента · <AppButton variant="link" size="xs" @click="retry">повторить</AppButton></span>
      </AgentSettingsBar>
      <!-- Compact: no message to write, the first message is `initialText` as is. -->
      <div v-if="compact" class="new-chat-foot">
        <UsageMeter v-if="agentId" :agent-id="agentId" :model="usageModel" />
        <AppButton class="new-chat-send" variant="blue" size="sm" :disabled="!agentId || busy || starting" @click="start([{ type: 'text', text: initialText ?? '' }])">{{ starting ? 'Подготовка…' : busy ? 'Отправка…' : sendLabel || 'Начать' }}</AppButton>
      </div>
      <div v-if="error || localError" class="new-chat-error">{{ error || localError }}</div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { ref, computed, watch } from 'vue'
import { ensureAgentCli, useAgentsStore, permissionPolicy } from '@features/agents'
import AppSelect from '@shared/ui/AppSelect.vue'
import AppButton from '@shared/ui/AppButton.vue'
import ChatComposer, { type ContentBlock } from './ChatComposer.vue'
import UsageMeter from './UsageMeter.vue'
import AgentSettingsBar from './AgentSettingsBar.vue'
import { useAgentLaunchOptions } from '../composables/useAgentLaunchOptions'
import { useNewChatSelectionStore } from '../stores/new-chat'
import { mergeCommands } from '../utils/commands'

/** What a new agent session starts with — the body of POST /agent-sessions (and of a planning run). */
export interface NewChatRequest {
  agent_id: string
  policy: import('@contracts').PermissionPolicy
  model: string
  mode: string
  config: Record<string, string>
  content: ContentBlock[]
}

/**
 * Start screen of an agent chat: agent, its limits, model/mode/reasoning and the first message.
 * `fixedPolicy` pins the permission policy (e.g. a planner is always read-only).
 */
const props = defineProps<({ compact: true; draftKey?: string } | { compact?: false; draftKey: string }) & {
  projectId: string
  workspaceId?: string | null
  draftKey?: string
  defaultAgentId?: string | null
  /** Model and reasoning preselected for the default agent (the agent's own settings otherwise). */
  defaultModel?: string
  defaultEffort?: string
  /** Permission policy preselected (the settings' choice for the review agent). */
  defaultPolicy?: string
  title: string
  text: string
  initialText?: string
  placeholder?: string
  fixedPolicy?: string
  busy?: boolean
  error?: string
  /** Only the dock (agent, message, settings) for a narrow side panel, without the chat start screen. */
  compact?: boolean
  /** The start button of the compact panel. */
  sendLabel?: string
  /** Offers «Git»: Git actions allowed for the first message. */
  git?: boolean
  /** Preparation chats can start with the Plangent clarification interview. */
  interview?: boolean
}>()
const emit = defineEmits<{ start: [request: NewChatRequest, gitForTurn: boolean] }>()
const agents = useAgentsStore()
const selectionStore = useNewChatSelectionStore()
const selectionKey = computed(() => props.draftKey || `new-chat:${props.projectId}`)
const agentList = computed(() => agents.agents.map(a => ({ value: a.id, label: a.name })))
const fallbackAgent = () => props.defaultAgentId || agents.agents[0]?.id || ''
const agentKnown = (id: string) => !agents.agents.length || agents.agents.some(a => a.id === id)
function resolveAgent() {
  const saved = selectionStore.get(selectionKey.value)?.agentId
  if (saved && agentKnown(saved)) return saved
  if (saved) selectionStore.clearAgent(selectionKey.value)
  return fallbackAgent()
}
const agentId = ref(resolveAgent())
function setAgent(id: string) {
  selectionStore.selectAgent(selectionKey.value, id)
  agentId.value = id
}
const gitForTurn = computed({
  get: () => selectionStore.get(selectionKey.value)?.gitForTurn ?? false,
  set: (value: boolean) => { selectionStore.setGitForTurn(selectionKey.value, value) },
})
const policy = computed({
  get: () => selectionStore.get(selectionKey.value)?.policy ?? (props.defaultPolicy || 'ask'),
  set: (value: string) => { selectionStore.setPolicy(selectionKey.value, value) },
})
const localError = ref('')
const { resolvedSelects, commands, state: optionsState, installRequired, installMode, installing, install, launch, pick, retry } = useAgentLaunchOptions(agentId, () => ({ agentId: props.defaultAgentId, model: props.defaultModel, effort: props.defaultEffort }), {
  key: () => selectionKey.value,
  load: (key, id) => selectionStore.choicesFor(key, id),
  save: (key, id, choices) => selectionStore.saveChoices(key, id, choices),
})
const usageModel = computed(() => {
  const select = resolvedSelects.value.find(s => s.kind === 'model')
  return select?.options.find(o => o.value === select.current)?.label ?? select?.current
})
const starting = ref(false)
async function installAgent() {
  localError.value = ''
  try { await install() }
  catch (e) { localError.value = e instanceof Error ? e.message : String(e) }
}

const availableCommands = computed(() => mergeCommands(commands?.value ?? [], props.interview
  ? [{ name: 'interview', description: 'Уточнить решения небольшими раундами вопросов', source: 'plangent' }] : []))

watch(selectionKey, () => { agentId.value = resolveAgent() })
watch(() => agents.agents.length, () => { if (!agentId.value || !agentKnown(agentId.value)) agentId.value = resolveAgent() })
// The default may arrive late (settings are fetched); it replaces only a pick that is still the old default, never a stored one.
watch(() => props.defaultAgentId, (_, old) => {
  const saved = selectionStore.get(selectionKey.value)?.agentId
  if (saved && agentKnown(saved)) { if (agentId.value !== saved) agentId.value = saved; return }
  if (!agentId.value || agentId.value === (old || agents.agents[0]?.id)) agentId.value = fallbackAgent()
})

async function start(content: ContentBlock[]) {
  localError.value = ''
  if (!agentId.value || starting.value) return
  // Ask the CLI to install itself before the first turn, so the server never starts a half-configured agent.
  starting.value = true
  try { await ensureAgentCli(agentId.value) }
  catch (e) { localError.value = e instanceof Error ? e.message : String(e); return }
  finally { starting.value = false }
  emit('start', { agent_id: agentId.value, policy: permissionPolicy(props.fixedPolicy ?? policy.value), ...launch(), content }, !!props.git && gitForTurn.value)
}
</script>

<style scoped>
.new-chat { flex: 1; display: flex; flex-direction: column; min-height: 0; height: 100%; }
.new-chat-center { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: var(--sp-2); padding: var(--sp-6); text-align: center; }
.new-chat-title { font-size: var(--fs-2xl); font-weight: 700; letter-spacing: -0.01em; }
.new-chat-text { font-size: var(--fs-md); color: var(--text-muted); max-width: 420px; }
.new-chat-options { display: flex; flex-wrap: wrap; justify-content: center; gap: var(--sp-2); margin-top: var(--sp-3); }
.new-chat-options .select.block { width: 220px; }
.new-chat-dock { width: 100%; max-width: 820px; margin: 0 auto; padding: 0 var(--sp-5) var(--sp-4); container: chat-dock / inline-size; }
.options-note { min-width: 0; overflow: hidden; text-overflow: ellipsis; font-size: var(--fs-sm); color: var(--text-faint); padding: 0 6px; white-space: nowrap; }
.new-chat.compact { flex: none; height: auto; }
.compact .new-chat-dock { max-width: none; padding: 8px 12px 10px; }
.new-chat-row { display: flex; align-items: center; gap: 8px; margin-bottom: 6px; }
.new-chat-label { font-size: var(--fs-md); font-weight: 600; white-space: nowrap; }
.new-chat-row .select { flex: 1; min-width: 0; }
.new-chat-foot { display: flex; align-items: center; gap: 8px; margin-top: 8px; }
.new-chat-send { margin-left: auto; }
.new-chat-hint { margin: 0 0 6px; font-size: var(--fs-sm); line-height: 1.4; color: var(--text-faint); }
.new-chat-error { margin-top: 6px; font-size: var(--fs-sm); color: var(--danger-hover); }
</style>
