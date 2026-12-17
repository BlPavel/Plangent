import { computed, ref, watch, type Ref } from 'vue'
import { ensureAgentCli, getAgentInstallMode, useAgentsStore, type AgentInstallMode } from '@features/agents'
import { agentSelects, type AgentSelect } from '../utils/agent-options'
import { useChatStore } from '../stores/sessions'

/** Optional storage for explicit picks, scoped to an owner key and the agent they belong to. */
export interface AgentLaunchChoicesStorage {
  key: () => string
  load: (key: string, agentId: string) => Record<string, string>
  save: (key: string, agentId: string, choices: Record<string, string>) => void
}

/**
 * The agent's own models, modes and reasoning levels for a session about to start, and the developer's picks.
 * The mode stays automatic until explicitly picked; the server resolves it from the session's permissions.
 * Model and reasoning depth come from the agent's settings, else the agent's own default.
 */
export function useAgentLaunchOptions(agentId: Ref<string>, preset?: () => { agentId?: string | null; model?: string; effort?: string }, storage?: AgentLaunchChoicesStorage) {
  const store = useChatStore(), agents = useAgentsStore()
  const choices = ref<Record<string, string>>({})
  // The agent reports its own options; the first fetch opens a throwaway session (a few seconds).
  const reported = computed(() => store.agentOptions[agentId.value])
  const selects = computed(() => (reported.value && !('error' in reported.value) ? agentSelects(reported.value) : []))
  /** '' — ready (or no agent), 'loading', else the error text. */
  const state = computed(() => (!agentId.value ? '' : !reported.value ? 'loading' : 'error' in reported.value ? reported.value.error : ''))
  /** The probe failed because the CLI is absent; the panel can offer installation instead of only "повторить". */
  const installRequired = computed(() => reported.value && 'error' in reported.value && reported.value.code === 'agent_cli_missing' ? reported.value : null)
  const installMode = ref<AgentInstallMode>('ask')
  void getAgentInstallMode().then(mode => { installMode.value = mode })
  const installing = ref(false)
  async function install() {
    if (!agentId.value || installing.value) return
    installing.value = true
    try { await ensureAgentCli(agentId.value, { confirm: false }); await store.fetchAgentOptions(agentId.value, true) }
    finally { installing.value = false }
  }
  function choice(select: AgentSelect) {
    if (choices.value[select.configId]) return choices.value[select.configId]
    const offered = (v: string | undefined) => !!v && select.options.some(o => o.value === v)
    if (select.kind === 'mode') return ''
    // A preset (the review agent of the settings) speaks only for its own agent.
    const wanted = preset?.()
    const own = wanted && wanted.agentId === agentId.value ? wanted : null
    if (select.kind === 'model' && offered(own?.model)) return own!.model!
    if (select.category === 'thought_level' && offered(own?.effort)) return own!.effort!
    const agent = agents.agents.find(a => a.id === agentId.value)
    if (select.kind === 'model' && offered(agent?.model)) return agent!.model
    if (select.category === 'thought_level' && offered(agent?.reasoning_effort)) return agent!.reasoning_effort
    return select.current
  }
  const resolvedSelects = computed(() => selects.value.map(s => ({
    ...s, current: choice(s),
    ...(s.kind === 'mode' ? { options: [
      { value: '', label: 'Автоматически', description: 'Режим определяется выбранными разрешениями сессии' },
      ...s.options,
    ] } : {}),
  })))
  watch([agentId, () => storage?.key() ?? ''], ([id]) => {
    choices.value = id && storage ? { ...storage.load(storage.key(), id) } : {}
    if (id && !store.agentOptions[id]) void store.fetchAgentOptions(id)
  }, { immediate: true })

  /** An empty mode leaves selection to the server; only an explicit pick becomes a mode preference. */
  function launch() {
    const modelSelect = selects.value.find(s => s.kind === 'model'), modeSelect = selects.value.find(s => s.kind === 'mode')
    return {
      model: modelSelect ? choice(modelSelect) : '',
      mode: modeSelect ? choice(modeSelect) : '',
      config: Object.fromEntries(selects.value.filter(s => s.kind === 'config' && (s.configId in choices.value || choice(s) !== s.current)).map(s => [s.configId, choice(s)])),
    }
  }
  const pick = (select: AgentSelect, value: string) => {
    choices.value[select.configId] = value
    if (storage && agentId.value) storage.save(storage.key(), agentId.value, choices.value)
  }
  const retry = () => store.fetchAgentOptions(agentId.value, true)
  const commands = computed(() => reported.value && !('error' in reported.value) ? reported.value.commands ?? [] : [])
  return { resolvedSelects, commands, state, installRequired, installMode, installing, install, launch, pick, retry }
}
