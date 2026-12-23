<template>
  <div class="material-tab" :class="{ 'with-review': material && reviewShown }">
    <div ref="main" class="material-main">
      <div v-if="lockedReason" class="banner" :class="done ? 'subtle' : 'warn'">
        <span>{{ lockedReason }}{{ done ? '' : '. Правка откроется, когда агенты закончат или будут ждать вашего ответа.' }}</span>
      </div>
      <div v-if="stage?.status === 'skipped'" class="banner subtle">
        <span>Раздел пропущен: {{ material ? 'черновик сохранён, но основанием для следующих этапов он не считается.' : 'материала нет.' }}</span>
      </div>
      <div v-else-if="stage?.status === 'ready' && stage.changed_since_mark" class="banner subtle">
        <span>Документ изменён после завершения этапа.</span>
      </div>

      <!-- With an agent: the document on the left, the chat on the right -->
      <template v-if="agentOpen && !done">
        <header class="material-bar">
          <div class="material-status" :class="{ live }"><span class="material-dot" />{{ live ? 'Агент работает над документом' : 'Работа с агентом' }}</div>
          <div class="material-actions">
            <AppButton variant="ghost" size="sm" title="Вернуться к документу. Чаты сохранятся" @click="agentOpen = false">Закрыть</AppButton>
          </div>
        </header>
        <SplitPane :storage-key="'plangent.material.' + type + '.agentShare'">
          <template #start>
            <section ref="agentPane" class="material-pane">
              <MessageMarkdown v-if="material" class="material-doc" :text="material.content" />
              <div v-else class="material-waiting">{{ live ? 'Ожидаем документ от агента…' : 'Документ появится здесь, когда агент его составит' }}</div>
            </section>
          </template>
          <template #end>
            <TaskChats :workspace-id="workspaceId" class="chat-pane" :label="L.chat" :chats="chats" :selected="selectedChat" :initials="initials" @select="$emit('selectChat', $event)" @remove="(id, name) => $emit('removeChat', id, name)">
              <template #new>
                <NewChatPanel interview :draft-key="`task:${taskId}:material-chat:${type}`"
                  :project-id="projectId" :workspace-id="workspaceId" :default-agent-id="defaultAgentId" :title="L.chatTitle" :text="material ? L.chatTextWith : L.chatTextEmpty"
                  :placeholder="material ? L.placeholderWith : L.placeholderEmpty" fixed-policy="read-only" :initial-text="material ? '' : L.draft"
                  :busy="launching" :error="launchError" @start="$emit('launch', $event)"
                />
              </template>
            </TaskChats>
          </template>
        </SplitPane>
      </template>

      <!-- Manual editing: text on the left, preview on the right -->
      <template v-else-if="editing && !done">
        <header class="material-bar">
          <div class="material-status">Правка вручную</div>
          <div class="material-actions">
            <AppButton variant="subtle" size="sm" icon :pressed="previewOpen" :title="previewLabel" :aria-label="previewLabel" @click="previewOpen = !previewOpen">
              <UIIconEye />
            </AppButton>
            <AppButton variant="ghost" size="sm" :disabled="saving" title="Сохранить изменения и закрыть редактор" @click="closeEditor">{{ saving ? 'Сохранение…' : 'Закрыть' }}</AppButton>
          </div>
        </header>
        <IdentifierHint :type="type" :content="draft" :saved="material?.content ?? ''" @insert="insertIdentifier" />
        <div v-if="type === 'architecture'" class="diagram-tools">
          <AppButton variant="subtle" size="xs" :pressed="guideOpen" :disabled="saving" @click="guideOpen = !guideOpen">Как рисовать схемы</AppButton>
        </div>
        <StaleDraftNote v-if="stale" @reload="reloadDocument" />
        <div v-if="stash" class="banner subtle"><span>Загружена новая версия документа.</span><AppButton size="xs" variant="ghost" @click="restoreStash">Вернуть мой текст</AppButton></div>
        <div v-if="error" class="banner danger" role="alert"><span>{{ error }}</span></div>
        <SplitPane :storage-key="'plangent.material.' + type + '.editShare'" :show-end="previewOpen">
          <template #start>
            <AppTextarea ref="editorField" v-model="draft" mono block class="material-editor" :disabled="saving" :aria-label="'Текст документа: ' + L.title" :placeholder="L.editorPlaceholder" spellcheck="false" />
          </template>
          <template #end>
            <section ref="previewPane" class="material-pane"><MessageMarkdown v-if="draft.trim()" class="material-doc" :text="draft" :smooth="false" /><p v-else class="muted">Предпросмотр появится, когда вы начнёте писать.<span v-if="type === 'architecture'"> Схемы — блоки <code>```mermaid</code>.</span></p></section>
          </template>
        </SplitPane>
      </template>

      <!-- Empty state -->
      <StageEmpty v-else-if="!material" :title="L.title + ' необязательна'">
        <p>{{ L.emptyText }}</p>
        <p>Пустой этап можно пропустить кнопкой в панели этапов.</p>
        <p v-if="done">По задаче не было этого документа.</p>
        <template v-if="!done" #actions>
          <AppButton variant="primary" size="sm" :disabled="!!lockedReason" @click="agentOpen = true">▸ Составить с агентом</AppButton>
          <AppButton variant="ghost" size="sm" :disabled="!!lockedReason" @click="startEdit">Написать вручную</AppButton>
        </template>
      </StageEmpty>

      <!-- Document view -->
      <div v-else class="material-content">
        <div class="material-header">
          <span class="material-meta">Версия {{ material.version }} · {{ material.author === 'agent' ? 'агент' : 'разработчик' }}</span>
          <div class="material-actions">
            <AppButton v-if="!done" variant="blue" size="sm" :disabled="!!lockedReason" @click="agentOpen = true">▸ Изменить с агентом</AppButton>
            <AppButton variant="ghost" size="sm" :pressed="reviewOpen" :title="'Показать или скрыть ' + L.review.toLowerCase() + ' справа: агент проверит документ, замечания разбираете вы'" @click="reviewOpen = !reviewOpen">{{ L.review }}{{ attention ? ` (${attention})` : '' }}</AppButton>
            <AppButton v-if="!done" variant="subtle" size="sm" :disabled="!!lockedReason" @click="startEdit">Редактировать вручную</AppButton>
          </div>
        </div>
        <section ref="docBody" class="material-body"><MessageMarkdown class="material-doc" :text="material.content" :smooth="false" /></section>
      </div>
    </div>
    <DiagramGuide v-if="type === 'architecture'" v-model="guideOpen" :can-insert="editing && !done" @insert="insertDiagram" />
    <PlanReviewPanel v-if="material" v-show="reviewShown" :project-id="projectId" :workspace-id="workspaceId" :task-id="taskId" :target="type" :default-agent-id="defaultAgentId" :locked="!!lockedReason" :readonly="done" @highlight="highlight" @attention="attention = $event; $emit('reviewAttention', $event)" @close="reviewOpen = false" @open-planner="openAuthorChat" />
  </div>
</template>
<script setup lang="ts">
import AppTextarea from '@shared/ui/AppTextarea.vue'
import { useDraft } from '@core/composables/useDraft'
import StaleDraftNote from '@shared/ui/StaleDraftNote.vue'
import { computed, nextTick, ref, watch } from 'vue'
import { useScrollTransfer } from '../composables/useScrollTransfer'
import PlanReviewPanel from './plan-review/PlanReviewPanel.vue'
import TaskChats from './TaskChats.vue'
import StageEmpty from './StageEmpty.vue'
import DiagramGuide from './DiagramGuide.vue'
import IdentifierHint from './IdentifierHint.vue'
import { NewChatPanel, MessageMarkdown, useComposerReveal, type NewChatRequest, type ContentBlock } from '@features/agent-chat'
import AppButton from '@shared/ui/AppButton.vue'
import SplitPane from '@shared/ui/SplitPane.vue'
import { IconEye as UIIconEye } from '@shared/ui/icons'
import type { Material, MaterialType, StageSummary } from '@contracts'
import { preparationApi } from '../api'
import { materialDraftKey } from '../utils/preparation-drafts'

const props = defineProps<{
  type: MaterialType
  material: Material | null
  openedIdentifier?: string
  stage?: StageSummary
  projectId: string
  workspaceId?: string | null
  taskId: string
  defaultAgentId?: string | null
  /** Why the document cannot be changed now (running queue, finished task); empty — it can. */
  lockedReason: string
  done: boolean
  chats: { id: string; title: string }[]
  selectedChat: string | null
  initials: Record<string, ContentBlock[]>
  launching: boolean
  launchError: string
  /** An author chat is starting or thinking right now. */
  live: boolean
}>()
const emit = defineEmits<{
  selectChat: [id: string | null]; removeChat: [id: string, name: string]; launch: [request: NewChatRequest]
  reload: [saved?: Material]; reviewAttention: [count: number]; editing: [active: boolean]
}>()

const texts = {
  architecture: {
    title: 'Архитектура', review: 'Ревью архитектуры', chat: 'Архитектура', chatTitle: 'Архитектура задачи',
    emptyText: 'Как изменение встраивается в систему: части и их ответственность, зависимости, контракты, решения с причинами, исключения. Схемы — текстом Mermaid.',
    chatTextEmpty: 'Опишите замысел или попросите набросок — агент изучит анализ и код и составит документ. В проекте он ничего не меняет, документ появится слева.',
    chatTextWith: 'Скажите, что изменить: оформить набросок, поправить решение, нарисовать схему. Агент изучит код и обновит документ.',
    placeholderEmpty: 'Опишите замысел…', placeholderWith: 'Что изменить в документе…', draft: 'Составь архитектуру по анализу задачи',
    editorPlaceholder: '## Контекст и границы\n\n## Текущая структура\n\n## Целевая структура\n\n## Контракты\n\n## Решения и ограничения\n\n**D1** Решение и причина\n\n## Исключения и открытые вопросы',
  },
  qa: {
    title: 'QA', review: 'Ревью QA', chat: 'QA', chatTitle: 'QA задачи',
    emptyText: 'Требования на языке поведения программы: критерии с условием, действием и ожидаемым результатом. На них ссылаются шаги плана.',
    chatTextEmpty: 'Попросите составить критерии — агент изучит анализ и готовую архитектуру. В проекте он ничего не меняет, документ появится слева.',
    chatTextWith: 'Скажите, что изменить: уточнить критерий, добавить граничный случай, оформить набросок. Агент обновит документ.',
    placeholderEmpty: 'Что проверить…', placeholderWith: 'Что изменить в документе…', draft: 'Составь QA по анализу и архитектуре задачи',
    editorPlaceholder: '**Q1** Условие → действие → ожидаемый результат\n\n**Q2** …',
  },
}
const L = computed(() => texts[props.type])

// ——— Modes: view, chat with an agent, manual editing ———
const agentOpen = ref(false)
const documentDraft = useDraft(() => materialDraftKey(props.taskId, props.type), () => ({ active: false, text: '', version: 0, stash: '' }))
const editing = computed({ get: () => documentDraft.value.active, set: value => { documentDraft.value.active = value } })
// The document swaps its scroll container between the saved view, the agent view and the manual editor.
const agentPane = ref<HTMLElement>()
const editorField = ref<InstanceType<typeof AppTextarea>>()
const previewPane = ref<HTMLElement>()
const docBody = ref<HTMLElement>()
const previewOpen = ref(false)
const previewLabel = computed(() => previewOpen.value ? 'Скрыть предпросмотр' : 'Показать предпросмотр')
const paneMode = computed(() => {
  if (agentOpen.value && !props.done) return 'agent'
  if (editing.value && !props.done) return 'edit'
  if (!props.material) return 'empty'
  return 'view'
})
useScrollTransfer(() => paneMode.value, mode => {
  if (mode === 'agent') return agentPane.value
  if (mode === 'edit') return previewOpen.value ? previewPane.value : editorField.value?.element
  return mode === 'view' ? docBody.value : null
})
const draft = computed({ get: () => documentDraft.value.text, set: value => { documentDraft.value.text = value } })
const baseVersion = computed({ get: () => documentDraft.value.version, set: value => { documentDraft.value.version = value } })
const stash = computed({ get: () => documentDraft.value.stash, set: value => { documentDraft.value.stash = value } })
watch(() => !props.done && (editing.value || agentOpen.value), active => emit('editing', active), { immediate: true })
const saving = ref(false), error = ref('')
const stale = computed(() => editing.value && (props.material?.version ?? 0) !== baseVersion.value)
function startEdit() {
  if (!editing.value) { draft.value = props.material?.content ?? ''; baseVersion.value = props.material?.version ?? 0 }
  previewOpen.value = false
  error.value = ''; stash.value = ''
  editing.value = true
}
function clearEditor() { editing.value = false; draft.value = ''; error.value = ''; stash.value = ''; guideOpen.value = false; previewOpen.value = false }
function reloadDocument() {
  stash.value = draft.value
  draft.value = props.material?.content ?? ''
  baseVersion.value = props.material?.version ?? 0
}
function restoreStash() { draft.value = stash.value; stash.value = '' }
async function closeEditor() {
  if (saving.value) return
  if (draft.value === (props.material?.content ?? '')) { clearEditor(); return }
  if (props.lockedReason) { error.value = props.lockedReason; return }
  saving.value = true; error.value = ''
  try {
    const saved = await preparationApi.save(props.projectId, props.taskId, props.type, draft.value, baseVersion.value)
    clearEditor()
    emit('reload', saved)
  } catch (cause) {
    // The text stays in the field; a rejected version shows up as `stale` once the new document arrives.
    error.value = String(cause).replace(/^Error:\s*/, '')
    emit('reload')
  } finally { saving.value = false }
}
// ——— Diagram guide: examples with code; «Вставить» appends the block to the text being edited ———
const guideOpen = ref(false)
function insertDiagram(code: string) {
  if (saving.value) return
  const gap = !draft.value ? '' : draft.value.endsWith('\n\n') ? '' : draft.value.endsWith('\n') ? '\n' : '\n\n'
  draft.value += `${gap}\`\`\`mermaid\n${code}\n\`\`\`\n`
}
// ——— Identifiers: «+ D3» puts the next number at the cursor, on a line of its own ———
async function insertIdentifier(id: string) {
  if (saving.value) return
  const field = main.value?.querySelector<HTMLTextAreaElement>('.material-editor textarea, textarea.material-editor')
  const at = field?.selectionStart ?? draft.value.length
  const before = draft.value.slice(0, at), after = draft.value.slice(at)
  const gap = !before ? '' : before.endsWith('\n\n') ? '' : before.endsWith('\n') ? '\n' : '\n\n'
  const mark = `${gap}**${id}** `
  draft.value = before + mark + after
  await nextTick()
  field?.focus()
  field?.setSelectionRange(at + mark.length, at + mark.length)
}
watch(() => props.lockedReason, reason => { if (reason && editing.value && !saving.value) error.value = reason })
watch(() => [props.taskId, props.type], () => { previewOpen.value = false })
watch(() => props.done, done => { if (done) { agentOpen.value = false; editing.value = false; previewOpen.value = false } })

// ——— Review ———
const reviewOpen = ref(false), attention = ref(0)
// The review applies to the saved document: it is hidden while an agent or a manual edit works on the text.
const reviewShown = computed(() => reviewOpen.value && !agentOpen.value && !editing.value)
const main = ref<HTMLElement>()
// «В чат» without an open chat: the document switches to «with an agent», where the chat (or the new message field) is.
useComposerReveal(main, () => props, () => { if (!props.done) agentOpen.value = true })
function highlight(ids: string[]) {
  main.value?.querySelectorAll('.material-hl').forEach(el => el.classList.remove('material-hl'))
  const found = Array.from(main.value?.querySelectorAll('.material-doc strong') ?? []).filter(el => ids.includes(el.textContent?.trim() ?? ''))
  found.forEach(el => el.classList.add('material-hl'))
  void nextTick(() => found[0]?.scrollIntoView({ block: 'nearest', behavior: 'smooth' }))
}
watch(() => props.openedIdentifier, async identifier => {
  if (identifier === undefined) return
  agentOpen.value = false
  await nextTick()
  highlight(identifier ? [identifier] : [])
})
// A card that went to the author links to that author's chat.
function openAuthorChat(id: string) { agentOpen.value = true; emit('selectChat', id) }
</script>
<style scoped>
.material-tab { flex: 1; overflow: hidden; display: flex; flex-direction: column; min-height: 0; }
.material-tab.with-review { flex-direction: row; }
.material-main { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; overflow: hidden; }
.banner { display: flex; align-items: center; gap: 8px; flex-shrink: 0; margin: 12px 20px 0; font-size: var(--fs-sm); line-height: 1.45; padding: 8px 12px; border-radius: var(--radius-sm); border: 1px solid var(--border); background: var(--bg2); color: var(--text-muted); }
.banner > span { flex: 1; }
.banner.warn { border-color: var(--warning); background: var(--warning-soft); color: var(--warning-text); }
.banner.subtle { border-style: dashed; }
.banner.danger { border-color: var(--danger); background: var(--danger-soft); color: var(--danger-hover); }

.material-bar { display: flex; align-items: center; gap: 12px; padding: 8px 20px; border-bottom: 1px solid var(--border); background: var(--bg); flex-shrink: 0; margin-top: 12px; }
.material-status { display: flex; align-items: center; gap: 8px; font-size: var(--fs-md); font-weight: 600; color: var(--text-muted); }
.material-status.live { color: var(--warning-text); }
.material-dot { width: 8px; height: 8px; border-radius: var(--radius-round); background: var(--border-strong); }
.live .material-dot { background: var(--warning-text); animation: material-pulse 1.2s ease-in-out infinite; }
@keyframes material-pulse { 0%, 100% { opacity: 1; } 50% { opacity: 0.3; } }
.material-actions { margin-left: auto; display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.material-actions .on { background: var(--bg3); color: var(--text); }

.material-pane { flex: 1; min-width: 0; overflow-y: auto; padding: 20px 24px; display: flex; flex-direction: column; }
.material-content { flex: 1; min-height: 0; display: flex; flex-direction: column; }
.material-header { display: flex; align-items: center; justify-content: space-between; flex-shrink: 0; gap: 12px; padding: 16px 20px 12px; }
.material-body { flex: 1; min-height: 0; overflow-y: auto; padding: 0 20px 16px; }
.diagram-tools { padding-inline: 20px; }
.material-meta { font-size: var(--fs-sm); color: var(--text-muted); }
.material-header .material-actions { margin-left: 0; }
.material-waiting { flex: 1; display: flex; align-items: center; justify-content: center; text-align: center; color: var(--text-muted); font-size: var(--fs-md); min-height: 120px; }
.chat-pane { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; }
.material-editor { flex: 1; }
.material-doc :deep(.material-hl) { background: var(--blue-soft); box-shadow: 0 0 0 2px var(--blue-soft); border-radius: var(--radius-3); }
.muted { color: var(--text-muted); font-size: var(--fs-md); }
</style>
