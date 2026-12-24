<template>
  <div v-if="git.repository" class="branch-bar">
    <div v-if="feedback" class="bb-feedback" :class="{ failed: !!git.error }" role="status">
      <div class="bb-feedback-head">
        <span v-if="git.operationId">{{ labelOf(git.lastAction) }} выполняется…</span>
        <span v-else-if="git.error" role="alert">{{ labelOf(git.lastAction) }}: {{ git.error }}</span>
        <span v-else>{{ labelOf(git.lastAction) }}: готово</span>
        <span class="bb-spacer" />
        <AppButton variant="ghost" size="xs" v-if="git.operationId && git.lastAction !== 'fetch'" type="button"  @click="git.cancel()">Отменить</AppButton>
        <AppButton v-else-if="!git.operationId" class="bb-dismiss" variant="subtle" size="xs" icon type="button" :aria-label="git.error ? 'Скрыть ошибку' : 'Скрыть'" :title="git.error ? 'Скрыть ошибку' : 'Скрыть'" @click="git.dismiss()"><IconClose /></AppButton>
      </div>
      <details v-if="git.output" class="bb-log" @toggle="logOpen = ($event.target as HTMLDetailsElement).open"><summary>Вывод git</summary><pre aria-label="Вывод git">{{ git.output }}</pre></details>
    </div>
    <div class="bb-row">
      <div class="bb-branch">
        <AppButton
          class="bb-trigger" variant="subtle" size="xs" :disabled="!!git.writeBlocked" :aria-expanded="choosing"
          :title="git.writeBlocked || 'Переключить ветку или создать новую'" @click="choosing = !choosing"
        ><span class="bb-icon">⎇</span><span class="bb-label">{{ branchName }}</span><span class="bb-caret">▾</span></AppButton>
        <BranchPicker v-if="choosing" :task="task" up @close="choosing = false" />
      </div>
      <span v-if="git.repository.upstream" class="bb-sync" :title="`Относительно ${git.repository.upstream}: ↑ не отправлено, ↓ ещё не подтянуто`">
        <span :class="{ on: git.repository.ahead }">↑{{ git.repository.ahead }}</span> <span :class="{ on: git.repository.behind }">↓{{ git.repository.behind }}</span>
      </span>
      <span v-else class="bb-sync" title="Ветки нет в origin">локальная</span>
      <span class="bb-spacer" />
      <AppButton class="bb-agent" variant="subtle" size="xs" icon :disabled="!!git.writeBlocked || git.repository.detached" title="Merge или rebase с агентом" aria-label="Merge или rebase с агентом" @click="openIntegration('rebase', true)"><IconAgent /></AppButton>
      <SplitButton class="bb-actions" size="xs" :items="menu" :disabled="!!git.writeBlocked || git.repository.detached" :menu-disabled="!!git.writeBlocked" :title="git.writeBlocked || primary.title" @click="run(primary.id)">
        {{ running === primary.id ? primary.label + '…' : primary.label }}
      </SplitButton>
    </div>
    <IntegrationModal
      v-if="integrateOpen" :key="integrateOpen.kind + String(integrateOpen.withAgent)"
      :project-id="git.projectId" :workspace-id="git.workspaceId" :initial-kind="integrateOpen.kind" :with-agent="integrateOpen.withAgent"
      @close="integrateOpen = null"
    />
  </div>
</template>

<script setup lang="ts">
import AppButton from '@shared/ui/AppButton.vue'
import { IconAgent, IconClose } from '@shared/ui/icons'
import { computed, ref, watch, onBeforeUnmount } from 'vue'
import SplitButton from '@shared/ui/SplitButton.vue'
import type { MenuItem } from '@shared/ui/AppMenu.vue'
import { useGitStore } from '../stores/git'
import { useCodeStore } from '../stores/code'
import { useAppStore } from '@core/stores/app'
import BranchPicker from './BranchPicker.vue'
import IntegrationModal from './IntegrationModal.vue'

defineProps<{ task?: { key: string } | null }>()
const NAMES: Record<string, string> = { fetch: 'Fetch', pull: 'Pull', 'pull-rebase': 'Pull --rebase', 'push-force': 'Force push', push: 'Push', merge: 'Merge', rebase: 'Rebase', switch: 'Переключение ветки', branch: 'Создание ветки', stage: 'Добавление к коммиту', unstage: 'Исключение из коммита' }
const labelOf = (action: string) => NAMES[action] ?? 'Git'
const app = useAppStore(), git = useGitStore(), code = useCodeStore(), choosing = ref(false), integrateOpen = ref<{ kind: 'merge' | 'rebase'; withAgent: boolean } | null>(null)
function openIntegration(kind: 'merge' | 'rebase', withAgent: boolean) { integrateOpen.value = { kind, withAgent } }
const branchName = computed(() => git.repository?.detached ? 'вне ветки' : git.repository?.branch || 'вне ветки')
const running = computed(() => git.operationId ? git.lastAction : '')
const published = computed(() => !!git.repository?.upstream)
/** The button offers what the branch needs now: publish, pull, push — or just a fetch. */
const primary = computed(() => {
  const repo = git.repository
  if (!published.value) return { id: 'push', label: '↑ Опубликовать', title: 'Отправить ветку в origin и связать с ней' }
  if (repo?.behind) return { id: 'pull', label: `↓ Pull ${repo.behind}`, title: 'Подтянуть коммиты из origin' }
  if (repo?.ahead) return { id: 'push', label: `↑ Push ${repo.ahead}`, title: 'Отправить коммиты в origin' }
  return { id: 'fetch', label: 'Fetch', title: 'Получить новые коммиты и ветки из origin, рабочую папку не менять' }
})
const menu = computed<MenuItem[]>(() => [
  { label: 'Fetch', hint: 'Получить новое из origin, ничего не меняя', action: () => run('fetch') },
  { label: 'Pull', hint: git.operationBlock || 'Подтянуть коммиты (только fast-forward)', disabled: !published.value || !!git.operationBlock, action: () => run('pull') },
  { label: 'Pull --rebase', hint: git.operationBlock || 'Подтянуть коммиты, переложив ваши локальные поверх них. При конфликте отменяется', disabled: !published.value || !!git.operationBlock, action: () => run('pull-rebase') },
  { separator: true },
  { label: published.value ? 'Push' : 'Опубликовать', hint: git.operationBlock || (published.value ? 'Отправить коммиты в origin' : 'Создать ветку в origin'), disabled: !!git.operationBlock, action: () => run('push') },
  { label: 'Force push', hint: git.operationBlock || 'Перезаписать ветку в origin (с проверкой, что там нет чужих коммитов)', danger: true, disabled: !published.value || !!git.operationBlock, action: () => void forcePush() },
  { separator: true },
  { label: 'Merge', disabled: !!git.writeBlocked, action: () => openIntegration('merge', false) },
  { label: 'Rebase', disabled: !!git.writeBlocked, action: () => openIntegration('rebase', false) },
  { label: 'Merge с агентом', disabled: !!git.writeBlocked, action: () => openIntegration('merge', true) },
  { label: 'Rebase с агентом', disabled: !!git.writeBlocked, action: () => openIntegration('rebase', true) },
  { separator: true },
  { label: 'Diff ветки', hint: git.baseRef ? 'Все изменения ветки относительно ' + git.baseRef : 'Нет веток origin: сделайте Fetch', disabled: !git.baseRef, action: () => void code.setBase('remote', git.baseRef) },
])
/** The commit box shows commits itself, the open branch picker — its own errors; quiet stage/unstage successes are not worth a line. */
const feedback = computed(() => !!git.lastAction && git.lastAction !== 'commit' && !choosing.value && (!!git.operationId || !!git.error || ['fetch', 'pull', 'pull-rebase', 'push', 'push-force', 'merge', 'rebase'].includes(git.lastAction) && !!git.output))
/** A finished operation without an error hides itself after a few seconds, unless the user is reading its log. */
const logOpen = ref(false)
let hideTimer: ReturnType<typeof setTimeout> | undefined
watch([feedback, () => git.operationId, () => git.error, logOpen], () => {
  clearTimeout(hideTimer)
  if (!feedback.value) logOpen.value = false
  if (feedback.value && !git.operationId && !git.error && !logOpen.value) hideTimer = setTimeout(() => git.dismiss(), 3000)
}, { immediate: true })
onBeforeUnmount(() => clearTimeout(hideTimer))
async function forcePush() {
  if (await app.confirm('Перезаписать ветку в origin вашей версией? Если там появились чужие коммиты, git откажется.', { confirmLabel: 'Force push', danger: true })) await run('push-force')
}
async function run(action: string) { try { await git.run(action) } catch { /* shown in the feedback block */ } }
</script>

<style scoped>
.branch-bar { flex-shrink: 0; display: flex; flex-direction: column; gap: 6px; padding: 6px 10px; border-top: 1px solid var(--border); font-size: var(--fs-xs); }
.bb-row { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 8px; min-width: 0; }
.bb-branch { position: relative; flex: 0 0 auto; min-width: 0; max-width: 100%; }
.bb-trigger { max-width: 100%; min-width: 0; }
.bb-label { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.bb-name { display: inline-flex; align-items: center; gap: 5px; max-width: 100%; padding: 2px 4px; font: inherit; font-weight: 600; color: var(--text); background: none; border: none; border-radius: var(--radius-sm); cursor: pointer; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.bb-name:hover:not(:disabled) { background: var(--bg3); }
.bb-name:disabled { cursor: default; color: var(--text-muted); }
.bb-icon { transform: translateY(-1px); }
.bb-icon, .bb-caret { display: inline-flex; align-items: center; line-height: 1; flex-shrink: 0; font-weight: 400; color: var(--text-muted); }
.bb-caret { font-size: var(--fs-xs); }
.bb-sync { display: inline-flex; align-items: center; gap: 4px; line-height: 1; flex-shrink: 0; color: var(--text-faint); white-space: nowrap; font-variant-numeric: tabular-nums; }
.bb-sync .on { color: var(--warning-text); font-weight: 600; }
.bb-spacer { flex: 1; }
.bb-agent { flex-shrink: 0; }
.bb-actions { flex-shrink: 0; }
.bb-feedback { padding: 6px 8px; border-radius: var(--radius-sm); background: var(--bg2); color: var(--text-muted); }
.bb-feedback.failed { background: var(--danger-soft); color: var(--danger-hover); }
.bb-feedback-head { display: flex; align-items: center; gap: 8px; overflow-wrap: anywhere; }
.bb-feedback.failed .bb-feedback-head { align-items: flex-start; }
.bb-dismiss { flex-shrink: 0; }
.bb-log { margin-top: 4px; }
.bb-log summary { cursor: pointer; font-size: var(--fs-sm); color: var(--text-muted); }
.bb-feedback pre { margin-top: 6px; max-height: 140px; overflow: auto; white-space: pre-wrap; overflow-wrap: anywhere; font-size: var(--fs-sm); color: var(--text-muted); }
</style>
