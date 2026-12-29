<template>
  <aside v-if="open" class="session-drawer" role="dialog" :aria-label="drawerTitle">
    <header class="drawer-head">
      <div class="drawer-title-wrap">
        <h2 class="drawer-title">{{ drawerTitle }}</h2>
        <span class="drawer-subtitle">{{ mode === 'analyze' ? 'Чат с агентом анализа' : 'Журнал работы лёгкой модели' }}</span>
      </div>
      <AppButton variant="ghost" size="xs" icon title="Закрыть панель" aria-label="Закрыть панель" data-feedback-drawer-close @click="$emit('close')">
        <UIIconClose />
      </AppButton>
    </header>
    <div class="drawer-body">
      <ChatView
        v-if="mode === 'analyze'"
        ref="chat"
        :key="sessionId"
        class="drawer-chat"
        :session-id="sessionId"
        :cards="['propose_library_change']"
      >
        <template #card="{ event }">
          <ProposalCard :proposal-id="String(event.payload.proposal_id ?? '')" @discuss="discuss" />
        </template>
      </ChatView>
      <ChatView v-else :key="sessionId" class="drawer-chat" :session-id="sessionId" no-composer />
    </div>
  </aside>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { IconClose as UIIconClose } from '@shared/ui/icons'
import AppButton from '@shared/ui/AppButton.vue'
import { ChatView } from '@features/agent-chat'
import { ProposalCard, useLibraryStore } from '@features/library'

const props = defineProps<{
  open: boolean
  mode: 'extract' | 'analyze'
  sessionId: string
  projectId: string
}>()
defineEmits<{ close: [] }>()

const chat = ref<InstanceType<typeof ChatView> | null>(null)
const library = useLibraryStore()
const drawerTitle = computed(() => props.mode === 'analyze' ? 'Чат анализа' : 'Журнал разбора')

function loadProposals() {
  if (!props.open || !props.projectId) return
  void Promise.resolve(library.loadProposals(props.projectId)).catch(() => {})
}
watch(() => [props.open, props.projectId, props.mode, props.sessionId], loadProposals, { immediate: true })

function discuss(text: string) {
  chat.value?.setText(text)
}
</script>

<style scoped>
.session-drawer {
  width: min(520px, 46vw);
  min-width: 340px;
  height: 100%;
  min-height: 0;
  display: flex;
  flex-direction: column;
  flex-shrink: 0;
  border-left: 1px solid var(--border);
  background: var(--bg);
}
.drawer-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--sp-2);
  padding: var(--sp-3) var(--sp-4);
  border-bottom: 1px solid var(--border);
  flex-shrink: 0;
}
.drawer-title-wrap { min-width: 0; display: flex; flex-direction: column; gap: 2px; }
.drawer-title { font-size: var(--fs-md); font-weight: var(--fw-semibold); }
.drawer-subtitle { font-size: var(--fs-xs); color: var(--text-muted); }
.drawer-body { flex: 1; min-height: 0; display: flex; flex-direction: column; overflow: hidden; }
.drawer-chat { flex: 1; min-height: 0; }
</style>
