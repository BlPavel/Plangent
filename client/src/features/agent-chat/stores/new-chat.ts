import { defineStore } from 'pinia'
import { ref } from 'vue'

/** Picks of an unstarted chat, kept per draft key while the view is left and reopened. */
export interface NewChatSelection {
  agentId?: string
  policy?: string
  gitForTurn?: boolean
  /** Explicit agent option picks belong to the agent they were made for. */
  choicesAgentId?: string
  choices?: Record<string, string>
}

export const useNewChatSelectionStore = defineStore('agent-chat-new-chat', () => {
  const selections = ref<Record<string, NewChatSelection>>({})
  function get(key: string) { return selections.value[key] }
  function ensure(key: string) { return selections.value[key] ?? (selections.value[key] = {}) }
  function selectAgent(key: string, agentId: string) {
    const selection = ensure(key)
    if (selection.choicesAgentId && selection.choicesAgentId !== agentId) {
      delete selection.choices
      delete selection.choicesAgentId
    }
    selection.agentId = agentId
  }
  function clearAgent(key: string) {
    const selection = get(key)
    if (!selection) return
    delete selection.agentId
    delete selection.choices
    delete selection.choicesAgentId
  }
  function choicesFor(key: string, agentId: string) {
    const selection = get(key)
    return selection?.choicesAgentId === agentId && selection.choices ? { ...selection.choices } : {}
  }
  function saveChoices(key: string, agentId: string, choices: Record<string, string>) {
    const selection = ensure(key)
    selection.choicesAgentId = agentId
    selection.choices = { ...choices }
  }
  function setPolicy(key: string, policy: string) { ensure(key).policy = policy }
  function setGitForTurn(key: string, gitForTurn: boolean) { ensure(key).gitForTurn = gitForTurn }
  function clear(key: string) { delete selections.value[key] }
  function clearPrefix(prefix: string) {
    for (const key of Object.keys(selections.value)) if (key.startsWith(prefix)) clear(key)
  }
  return { selections, get, selectAgent, clearAgent, choicesFor, saveChoices, setPolicy, setGitForTurn, clear, clearPrefix }
})
