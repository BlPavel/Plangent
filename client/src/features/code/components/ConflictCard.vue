<template>
  <article class="it" :class="cardClass" :aria-label="file.path">
    <div class="it-head" role="button" tabindex="0" :aria-expanded="open" :title="label" @click="open = !open" @keydown.enter.self.prevent="open = !open" @keydown.space.self.prevent="open = !open">
      <span class="it-dot" :title="label" />
      <span class="it-loc" :title="file.path">{{ file.path }}</span>
      <span v-if="file.code" class="it-flags"><span class="it-kind" :title="meaning">{{ file.code }}</span></span>
      <span v-if="!open" class="it-summary below">{{ summary }}</span>
      <span class="it-status">{{ label }}</span>
    </div>

    <div v-if="open" class="it-body">
      <div class="it-meaning">{{ file.code }} · {{ meaning }}</div>
      <div v-if="messages.length" class="it-msgs">
        <div v-for="message in messages" :key="message.id" class="it-msg" :class="message.author">
          <div class="it-msg-head">{{ messageHead(message) }}</div>
          <MessageMarkdown :text="message.text" />
        </div>
      </div>
      <div v-else-if="file.note" class="it-msg agent">
        <div class="it-msg-head">{{ outcomeHead(file.note.outcome) }}</div>
        <MessageMarkdown :text="file.note.text" />
      </div>

      <div v-if="fileWorking" class="it-working"><span class="it-pulse" />Агент работает над файлом…</div>
      <div v-else-if="!file.note && !file.conflicted" class="it-accepted-note">✓ {{ acceptedLabel }}</div>
      <div v-else-if="!file.note && !sessionStarted" class="it-note muted">Агент ещё не разбирал этот файл.</div>
      <div v-else-if="!file.note && !working" class="it-note">Агент не отчитался по этому файлу — попросите его ещё раз.</div>

      <div v-if="file.conflicted && file.note?.outcome === 'question' && !file.note.answer_sent" class="it-reply">
        <AppTextarea
          :model-value="answerDraft" block rows="2" :disabled="busy"
          placeholder="Ответ агенту… Ctrl+Enter — отправить" :aria-label="'Ответ агенту по ' + file.path"
          @update:model-value="emit('update:answerDraft', $event)"
          @keydown.enter.ctrl.exact.prevent="emit('send-answer')"
        />
      </div>

      <div v-if="redoOpen" class="it-reply">
        <AppTextarea
          v-model="redoDraft" block rows="2" :disabled="busy" :placeholder="redoPlaceholder" :aria-label="redoPlaceholder"
          @keydown.enter.ctrl.exact.prevent="submitRedo"
          @keydown.esc="redoOpen = false"
        />
        <div class="it-reply-actions">
          <AppButton size="xs" variant="ghost" type="button" :disabled="busy" @click="redoOpen = false">Отмена</AppButton>
          <AppButton size="xs" variant="blue" type="button" :disabled="busy || !redoDraft.trim()" @click="submitRedo">{{ redoButton }}</AppButton>
        </div>
      </div>

      <div v-if="showActions" class="it-actions">
        <AppButton class="it-act it-goto" size="xs" variant="ghost" type="button" title="Открыть файл в коде" @click="emit('goto')"><UIIconCode />К коду</AppButton>
        <template v-if="file.conflicted && !fileWorking && !redoOpen">
          <template v-if="file.note?.outcome === 'resolved'">
            <AppButton class="it-act" size="xs" variant="ghost" type="button" :disabled="busy" @click="openRedo">Переделать</AppButton>
            <AppButton class="it-act" size="xs" variant="primary" type="button" :disabled="busy" title="Принять файл в индекс (git add)" @click="emit('accept')">Принять</AppButton>
          </template>
          <template v-else-if="file.note?.outcome === 'recommend'">
            <AppButton class="it-act" size="xs" variant="ghost" type="button" :disabled="busy" title="Взять версию из нашей ветки" @click="emit('side', 'ours')">Взять нашу</AppButton>
            <AppButton class="it-act" size="xs" variant="ghost" type="button" :disabled="busy" title="Взять версию из их ветки" @click="emit('side', 'theirs')">Взять их</AppButton>
            <AppButton class="it-act" size="xs" variant="ghost" type="button" :disabled="busy" title="Проверить отсутствие маркеров и принять файл" @click="emit('manual')">Я исправил — принять</AppButton>
            <AppButton class="it-act" size="xs" variant="ghost" type="button" :disabled="busy" @click="openRedo">Обсудить с агентом</AppButton>
          </template>
          <template v-else-if="file.note?.outcome === 'failed'">
            <AppButton class="it-act" size="xs" variant="ghost" type="button" :disabled="busy" @click="openRedo">Попросить ещё раз</AppButton>
            <AppButton class="it-act" size="xs" variant="ghost" type="button" :disabled="busy" title="Проверить отсутствие маркеров и принять файл" @click="emit('manual')">Я исправлю сам — принять</AppButton>
          </template>
          <template v-else-if="!file.note">
            <AppButton class="it-act" size="xs" variant="ghost" type="button" :disabled="busy" title="Взять версию из нашей ветки" @click="emit('side', 'ours')">Взять нашу</AppButton>
            <AppButton class="it-act" size="xs" variant="ghost" type="button" :disabled="busy" title="Взять версию из их ветки" @click="emit('side', 'theirs')">Взять их</AppButton>
            <AppButton class="it-act" size="xs" variant="ghost" type="button" :disabled="busy" title="Проверить отсутствие маркеров и принять файл" @click="emit('manual')">Я исправил — принять</AppButton>
          </template>
        </template>
      </div>
      <div v-if="!file.conflicted && file.note" class="it-accepted-note">✓ {{ acceptedLabel }}</div>
    </div>
  </article>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import AppButton from '@shared/ui/AppButton.vue'
import AppTextarea from '@shared/ui/AppTextarea.vue'
import { IconCode as UIIconCode } from '@shared/ui/icons'
import { MessageMarkdown } from '@shared/markdown'
import type { ConflictFile, ConflictMessage } from '../git-types'

/** A conflicted file card in the current operation step: agent notes/thread and developer actions. */
const props = withDefaults(defineProps<{
  file: ConflictFile
  answerDraft?: string
  busy?: boolean
  working?: boolean
  sessionStarted?: boolean
  mode?: 'auto' | 'check'
}>(), { answerDraft: '', busy: false, working: false, sessionStarted: false, mode: 'auto' })
const emit = defineEmits<{
  goto: []
  accept: []
  manual: []
  side: [side: 'ours' | 'theirs']
  redo: [note: string]
  discuss: [note: string]
  'send-answer': []
  'update:answerDraft': [value: string]
}>()

const MEANINGS: Record<string, string> = {
  UU: 'изменён с обеих сторон', AA: 'добавлен с обеих сторон', DD: 'удалён с обеих сторон',
  DU: 'удалён в ours, изменён в theirs', UD: 'изменён в ours, удалён в theirs', AU: 'добавлен только в ours', UA: 'добавлен только в theirs',
}
const meaning = computed(() => MEANINGS[props.file.code] ?? props.file.code)
const messages = computed<ConflictMessage[]>(() => props.file.messages ?? [])
const lastMessage = computed(() => messages.value[messages.value.length - 1] ?? null)
const pendingAgent = computed(() => props.working && (!props.file.note || lastMessage.value?.author === 'developer'))
const fileWorking = computed(() => pendingAgent.value)
const open = ref(true)
const redoOpen = ref(false), redoDraft = ref('')

watch(() => props.file.path, () => { redoOpen.value = false; redoDraft.value = '' })
watch(() => props.working, working => { if (working) redoOpen.value = false })

function outcomeHead(outcome?: string): string {
  switch (outcome) {
    case 'question': return 'Агент · вопрос'
    case 'recommend': return 'Агент · нужно ваше решение'
    case 'failed': return 'Агент · не смог решить'
    default: return 'Агент · замечание'
  }
}
function messageHead(message: ConflictMessage): string {
  if (message.author === 'developer') {
    if (message.kind === 'decision') return 'Вы · решение'
    if (message.kind === 'answer') return 'Вы · ответ'
    return 'Вы · сообщение'
  }
  return outcomeHead(message.kind)
}
function lastDecisionLabel(): string {
  for (let i = messages.value.length - 1; i >= 0; i--) {
    const m = messages.value[i]
    if (m.author === 'developer' && m.kind === 'decision') return m.text
  }
  return ''
}
const acceptedLabel = computed(() => lastDecisionLabel() || 'Принято в индекс')
const label = computed(() => {
  if (!props.file.conflicted) return acceptedLabel.value
  if (pendingAgent.value) return 'Агент работает…'
  switch (props.file.note?.outcome) {
    case 'resolved': return 'Решено агентом — проверьте'
    case 'question': return props.file.note.answer_sent ? 'Ответ отправлен' : 'Ждёт вашего ответа'
    case 'recommend': return 'Нужно ваше решение'
    case 'failed': return 'Агент не смог решить'
    default: return props.sessionStarted ? 'Нет ответа агента' : 'Ждёт агента'
  }
})
const cardClass = computed(() => {
  if (!props.file.conflicted) return ['accepted']
  if (pendingAgent.value) return ['working']
  switch (props.file.note?.outcome) {
    case 'resolved': return ['waiting', 'done']
    case 'question': return ['waiting']
    case 'recommend': return ['waiting', 'recommend']
    case 'failed': return ['failed']
    default: return ['draft']
  }
})
const summary = computed(() => {
  const last = lastMessage.value?.text ?? props.file.note?.text ?? ''
  return last.replace(/\s+/g, ' ').trim() || (props.file.conflicted ? 'Конфликт ещё не разобран' : 'Файл принят')
})
const showActions = computed(() => true)
const redoPlaceholder = computed(() => {
  if (props.file.note?.outcome === 'recommend') return 'Что учесть или почему не подходит предложенное решение…'
  if (props.file.note?.outcome === 'failed') return 'Что подсказать агенту…'
  return 'Что сделать иначе…'
})
const redoButton = computed(() => props.file.note?.outcome === 'recommend' ? 'Отправить' : props.file.note?.outcome === 'failed' ? 'Попросить ещё раз' : 'Переделать')
function openRedo() { redoDraft.value = ''; redoOpen.value = true }
function submitRedo() {
  const value = redoDraft.value.trim()
  if (!value || props.busy) return
  redoOpen.value = false; redoDraft.value = ''
  if (props.file.note?.outcome === 'recommend') emit('discuss', value)
  else emit('redo', value)
}
</script>

<style scoped>
.it { container-type: inline-size; border: 1px solid var(--border-strong); border-left: 3px solid var(--text-faint); border-radius: var(--radius-sm); background: var(--bg2); font-size: var(--fs-sm); min-width: 0; }
.it.working { border-left-color: var(--blue); }
.it.working .it-dot { color: var(--blue-hover); animation: it-pulse 1.4s ease-in-out infinite; }
.it.waiting { border-left-color: var(--warning-text); }
.it.waiting .it-dot, .it.waiting .it-status { color: var(--warning-text); }
.it.waiting.done { border-left-color: var(--blue-hover); }
.it.waiting.done .it-dot, .it.waiting.done .it-status { color: var(--blue-hover); }
.it.recommend { border-left-color: var(--warning-text); }
.it.failed { border-left-color: var(--danger-hover); }
.it.failed .it-dot, .it.failed .it-status { color: var(--danger-hover); }
.it.accepted { border-left-color: var(--accent-hover); opacity: 0.82; }
.it.accepted .it-dot, .it.accepted .it-status { color: var(--accent-hover); }
.it.accepted .it-body { opacity: 1; }
.it.draft { border-left-style: dashed; }
@keyframes it-pulse { 50% { opacity: 0.3; } }
.it-head { display: flex; flex-wrap: wrap; align-items: flex-start; gap: 2px 6px; min-width: 0; max-width: 100%; padding: 5px 8px; cursor: pointer; outline: none; }
.it-head:hover { background: var(--bg3); }
.it-head:focus-visible { outline: var(--focus-outline); outline-offset: -2px; }
.it-dot { width: 7px; height: 7px; flex-shrink: 0; margin-top: 6px; border-radius: var(--radius-round); background: currentColor; color: var(--text-faint); }
.it-loc { flex: 1 1 0; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; line-height: var(--lh-normal); color: var(--text-muted); font-family: var(--font-mono); font-size: var(--fs-xs); }
.it-flags { display: flex; gap: 4px; flex: 0 1 auto; min-width: 0; }
.it-kind { flex-shrink: 0; padding: 1px 6px; line-height: var(--lh-normal); font-size: var(--fs-xs); font-weight: var(--fw-medium); border: 1px solid var(--border-strong); border-radius: var(--radius-pill); color: var(--text-muted); background: var(--bg3); white-space: nowrap; }
.it-summary { flex: 1 1 0; min-width: 0; overflow: hidden; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 3; line-height: var(--lh-normal); color: var(--text); overflow-wrap: anywhere; }
.it-summary.below { flex-basis: 100%; order: 2; }
.it-status { flex-shrink: 0; margin-left: auto; line-height: var(--lh-normal); font-size: var(--fs-xs); color: var(--text-muted); }
.it-body { display: flex; flex-direction: column; gap: 6px; padding: 2px 10px 9px; white-space: normal; }
.it-meaning { font-size: var(--fs-xs); color: var(--text-faint); line-height: 1.35; }
.it-msgs { display: flex; flex-direction: column; gap: 5px; }
.it-msg { padding: 5px 8px; border-radius: var(--radius-sm); background: var(--bg); border-left: 2px solid var(--text-faint); }
.it-msg.agent { border-left-color: var(--blue); }
.it-msg-head { margin-bottom: 2px; font-size: var(--fs-xs); font-weight: 600; color: var(--text-muted); }
.it-note { color: var(--warning-text); }
.it-note.muted { color: var(--text-muted); font-size: var(--fs-xs); }
.it-accepted-note { font-size: var(--fs-xs); color: var(--accent-hover); overflow-wrap: anywhere; }
.it-working { display: flex; align-items: center; gap: 6px; font-size: var(--fs-xs); color: var(--blue-hover); }
.it-pulse { width: 6px; height: 6px; border-radius: var(--radius-round); background: var(--blue-hover); animation: it-pulse 1.4s ease-in-out infinite; }
.it-reply { display: flex; flex-direction: column; gap: 4px; }
.it-reply-actions { display: flex; justify-content: flex-end; gap: 6px; }
.it-actions { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 6px; padding-top: 6px; border-top: 1px solid var(--border); }
.it-act { flex: 0 0 auto; min-width: 76px; }
.it-goto { margin-right: auto; min-width: 0; }
</style>
