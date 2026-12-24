<template>
  <AppModal :model-value="true" :title="title" @update:model-value="emit('close')">
    <div class="im">
      <p class="im-hint">{{ withAgent ? 'Plangent выполнит операцию и, если появятся конфликты, сразу передаст их выбранному агенту. Это отдельный запуск «под ключ»: агент разберёт конфликты и доведёт операцию до конца по выбранному режиму.' : 'Обычная Git-операция без агента. При конфликте Plangent остановит операцию и откроет вкладку «Конфликты» — там можно запустить агента или разрешить файлы вручную.' }}</p>
      <div v-if="withAgent" class="im-field">
        <span class="im-label">Операция</span>
        <AppSegmented
          :model-value="kind" :options="operationOptions" label="Операция"
          @update:model-value="setKind($event as 'merge' | 'rebase')"
        />
      </div>
      <div class="im-field">
        <span class="im-label">Ветка</span>
        <BranchSelect
          :model-value="branch" :options="branchOptions" small block :allow-custom="false" :popup-max-width="320"
          :label="kind === 'rebase' ? 'Ветка для rebase' : 'Ветка для merge'"
          placeholder="Выберите ветку" empty-label="Ветки не найдены"
          @update:model-value="branch = $event"
        />
        <small class="im-hint">Текущая ветка: {{ currentBranch }}. {{ kind === 'rebase' ? 'Её коммиты будут переложены на выбранную ветку.' : 'Выбранная ветка будет влита в текущую.' }}</small>
      </div>
      <template v-if="withAgent">
        <div class="im-field">
          <ReviewAgentBar
            expanded label="Агент" purpose="conflict" :project-id="projectId"
            :show-policy="false" :disabled="busy" @change="pick = $event"
          />
          <small class="im-hint">По умолчанию подставлен агент из настроек проекта; здесь можно выбрать другого агента и модель для этой операции.</small>
        </div>
        <div class="im-field">
          <span class="im-label">Контекст для агента (необязательно)</span>
          <AppTextarea
            v-model="context" block size="sm" rows="2"
            placeholder="Например: сохранить публичный API и не менять формат expiresAt" aria-label="Контекст для агента"
          />
        </div>
        <div class="im-field">
          <span class="im-label">Режим разрешения конфликтов</span>
          <AppSegmented
            :model-value="mode" :options="modeOptions" label="Режим разрешения конфликтов"
            @update:model-value="setMode($event as 'auto' | 'check')"
          />
          <small class="im-hint">{{ mode === 'auto' ? 'Агент сам применит решения и продолжит операцию; остановится на вопросе, спорном файле или ошибке.' : 'Каждый файл агент покажет карточкой: вы примете или попросите переделать, затем нажмёте «Продолжить».' }}</small>
        </div>
      </template>
      <AppErrorNotice :message="error" @dismiss="error = ''" />
    </div>
    <template #actions>
      <AppButton size="sm" variant="ghost" :disabled="busy" @click="emit('close')">Отмена</AppButton>
      <AppButton size="sm" variant="blue" :disabled="busy || !branch || (withAgent && !pick)" @click="launch">
        {{ busy ? 'Выполняется…' : withAgent ? `Запустить ${kind === 'rebase' ? 'rebase' : 'merge'} с агентом` : kind === 'rebase' ? 'Rebase' : 'Merge' }}
      </AppButton>
    </template>
  </AppModal>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import AppModal from '@shared/ui/AppModal.vue'
import AppButton from '@shared/ui/AppButton.vue'
import AppSegmented from '@shared/ui/AppSegmented.vue'
import AppTextarea from '@shared/ui/AppTextarea.vue'
import AppErrorNotice from '@shared/ui/AppErrorNotice.vue'
import BranchSelect from '@shared/ui/BranchSelect.vue'
import { ReviewAgentBar, type ReviewAgentPick } from '@features/agent-chat'
import { useAppStore } from '@core/stores/app'
import { useGitStore } from '../stores/git'
import { useConflictsStore } from '../stores/conflicts'

/** Quick manual or agent-led merge/rebase: branch select, optional agent/context and conflict resolution mode. */
const props = defineProps<{
  projectId: string
  workspaceId?: string
  initialKind: 'merge' | 'rebase'
  withAgent: boolean
}>()
const emit = defineEmits<{ close: [] }>()
const git = useGitStore()
const conflicts = useConflictsStore()
const app = useAppStore()
const kind = ref<'merge' | 'rebase'>(props.initialKind)
const branch = ref('')
const context = ref('')
const pick = ref<ReviewAgentPick | null>(null)
const mode = ref<'auto' | 'check'>(git.settings?.conflict_mode ?? 'auto')
const modeTouched = ref(false)
const busy = ref(false)
const error = ref('')

const currentBranch = computed(() => git.repository?.branch ?? '')
const branchOptions = computed(() => git.branches
  .filter(b => b.name !== currentBranch.value)
  .map(b => ({ value: b.name, label: b.remote ? b.name + ' (origin)' : b.name })))
const operationOptions = [
  { value: 'merge', label: 'Merge в текущую ветку' },
  { value: 'rebase', label: 'Rebase текущей ветки' },
]
const modeOptions = [
  { value: 'auto', label: 'Автономно' },
  { value: 'check', label: 'С проверкой' },
]
const title = computed(() => props.withAgent ? 'Merge или rebase с агентом' : kind.value === 'merge' ? 'Merge в текущую ветку' : 'Rebase на ветку')

function defaultBranch(operation: 'merge' | 'rebase'): string {
  const options = branchOptions.value.map(o => o.value)
  if (!options.length) return ''
  const base = git.settings?.base_branch ?? ''
  if (operation === 'rebase') {
    return [base ? 'origin/' + base : '', git.baseRef, base, 'origin/main', ...options].find(c => c && options.includes(c)) ?? ''
  }
  return [base, 'main', ...options.filter(o => !o.startsWith('origin/')), ...options].find(c => c && options.includes(c)) ?? options[0] ?? ''
}
function setKind(next: 'merge' | 'rebase') {
  if (kind.value === next) return
  kind.value = next
  branch.value = defaultBranch(next)
}
function setMode(next: 'auto' | 'check') {
  modeTouched.value = true
  mode.value = next
}
watch(() => git.branches, () => {
  if (!branch.value || !branchOptions.value.some(o => o.value === branch.value)) branch.value = defaultBranch(kind.value)
}, { immediate: true })
watch(() => git.settings?.conflict_mode, value => {
  if (value && !modeTouched.value) mode.value = value
}, { immediate: true })

async function launch() {
  if (busy.value || !branch.value) return
  if (props.withAgent && !pick.value) { error.value = 'Выберите агента'; return }
  const operation = kind.value, target = branch.value, agentMode = mode.value, choice = pick.value
  const note = context.value.trim() || undefined, withAgent = props.withAgent
  const autoStart = withAgent || (!withAgent && !!git.settings?.conflict_auto_start)
  busy.value = true; error.value = ''
  // The window closes at once: the branch bar and the operation banner show that Git is running.
  emit('close')
  if (autoStart) conflicts.setLaunchingAgent(true)
  try {
    const result = await git.run(operation, { branch: target, start_agent: false })
    const conflict = !!(result && typeof result === 'object' && 'conflict' in result && (result as { conflict?: unknown }).conflict)
    if (conflict && withAgent && choice) {
      await conflicts.resolve({
        agent_id: choice.agent_id, model: choice.model, effort: choice.effort, mode: choice.mode, config: choice.config,
        note, resolution_mode: agentMode,
      })
      if (conflicts.error) throw new Error(conflicts.error)
    } else if (conflict && !withAgent && autoStart) {
      await conflicts.resolve({ resolution_mode: git.settings?.conflict_mode ?? 'auto' })
      if (conflicts.error) throw new Error(conflicts.error)
    } else {
      await conflicts.refresh().catch(() => undefined)
      if (!conflict && withAgent) app.toast(`${operation === 'merge' ? 'Merge' : 'Rebase'} выполнен без конфликтов`, 'success')
    }
  } catch (cause) {
    const message = (cause instanceof Error ? cause.message : String(cause)).replace(/^Error:\s*/, '')
    error.value = message
    if (!git.error && !conflicts.error) app.toast(message, 'error')
  } finally {
    if (autoStart) conflicts.setLaunchingAgent(false)
    busy.value = false
  }
}
</script>

<style scoped>
.im { display: flex; flex-direction: column; gap: var(--sp-3); }
.im-field { display: flex; flex-direction: column; gap: 6px; min-width: 0; }
.im-label { font-size: var(--fs-md); font-weight: var(--fw-medium); line-height: var(--lh-normal); color: var(--text); }
.im-hint { margin: 0; font-size: var(--fs-xs); color: var(--text-faint); line-height: var(--lh-normal); }
</style>
