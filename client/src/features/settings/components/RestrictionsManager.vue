<template>
  <div class="restrictions">
    <div class="restrictions-header">
      <p class="acp-note">
        Ограничения действуют во всех точках входа Plangent, а встроенные файловые инструменты в обход ACP дополнительно блокируются для поддерживаемых адаптеров семейства claude-agent-acp.
      </p>
      <AppButton variant="primary" size="sm" @click="openCreate">+ Добавить</AppButton>
    </div>

    <p v-if="listError" class="list-error" role="alert">{{ listError }}</p>

    <div class="item-list">
      <div v-if="loading" class="loading">Загрузка...</div>
      <AppEmptyState v-else-if="!entries.length" small>
        Правил пока нет. Нажмите «+ Добавить», чтобы создать первое.
      </AppEmptyState>
      <AppItemCard v-for="entry in entries" :key="entry.rule.id" :dimmed="isExcluded(entry)">
        <template v-if="isOwn(entry)" #lead>
          <AppSwitch
            :model-value="entry.rule.enabled"
            :disabled="busyIds.has(entry.rule.id)"
            :title="entry.rule.enabled ? 'Включено' : 'Выключено'"
            :aria-label="'Включить правило: ' + entry.rule.title"
            @update:model-value="toggleEnabled(entry, $event)"
          />
        </template>
        <template #title>
          <span data-rule-title>{{ entry.rule.title }}</span>
          <AppBadge>{{ kindLabel(entry.rule.kind) }}</AppBadge>
          <AppBadge :tone="entry.rule.action === 'deny' ? 'danger' : 'warning'">{{ actionLabel(entry.rule.action) }}</AppBadge>
          <AppBadge>{{ originLabel(entry.origin) }}</AppBadge>
          <AppBadge v-if="isExcluded(entry)">Исключено</AppBadge>
        </template>
        <template #subtitle>
          <span class="rule-pattern">{{ entry.rule.pattern }} · {{ modeLabel(entry.rule.match_mode) }}</span>
          <span v-if="entry.rule.description" class="rule-description">{{ entry.rule.description }}</span>
        </template>
        <template #actions>
          <template v-if="isInherited(entry)">
            <AppButton
              variant="ghost"
              size="sm"
              data-action="exclude"
              :disabled="busyIds.has(entry.rule.id)"
              @click="toggleExcluded(entry)"
            >{{ isExcluded(entry) ? 'Вернуть' : 'Исключить' }}</AppButton>
            <AppButton
              variant="ghost"
              size="sm"
              data-action="detach"
              :disabled="busyIds.has(entry.rule.id)"
              @click="openEdit(entry)"
            >Открепить и изменить</AppButton>
          </template>
          <template v-else>
            <AppButton variant="ghost" size="sm" data-action="edit" @click="openEdit(entry)">Изменить</AppButton>
            <AppButton
              variant="danger-ghost"
              size="sm"
              icon
              title="Удалить"
              data-action="delete"
              :disabled="busyIds.has(entry.rule.id)"
              @click="remove(entry)"
            ><IconTrash /></AppButton>
          </template>
        </template>
      </AppItemCard>
    </div>

    <AppModal
      v-model="showModal"
      size="large"
      :title="modalTitle"
      :confirm-label="editingInherited ? 'Открепить и сохранить' : 'Сохранить'"
      @confirm="save"
    >
      <p v-if="editingInherited" class="shared-note">
        Это унаследованное правило. Изменения сохранятся только для этого проекта: он получит свою копию, а у группы и других проектов всё останется как было.
      </p>
      <FormField label="Название" v-slot="{ id }">
        <AppInput :id="id" v-model="form.title" placeholder="Например, Секреты" :disabled="saving" />
      </FormField>
      <div class="row">
        <FormField label="Тип" v-slot="{ id }">
          <AppSelect :id="id" :model-value="form.kind" :options="KIND_OPTIONS" :disabled="saving" block @update:model-value="setKind" />
        </FormField>
        <FormField label="Сопоставление" v-slot="{ id }">
          <AppSelect :id="id" :model-value="form.match_mode" :options="modeOptions" :disabled="saving" block @update:model-value="setMatchMode" />
        </FormField>
      </div>
      <FormField label="Шаблон" :hint="patternHint" v-slot="{ id }">
        <AppInput :id="id" v-model="form.pattern" :placeholder="patternPlaceholder" :mono="true" :disabled="saving" block />
      </FormField>
      <div class="row">
        <FormField label="Действие" v-slot="{ id }">
          <AppSelect :id="id" :model-value="form.action" :options="ACTION_OPTIONS" :disabled="saving" block @update:model-value="setAction" />
        </FormField>
        <div class="switch-field">
          <AppSwitch v-model="form.enabled" label="Включено" :disabled="saving" />
        </div>
      </div>
      <FormField v-model="form.description" label="Описание" type="textarea" :rows="2" placeholder="Зачем нужно правило" :disabled="saving" />
      <p v-if="formError" class="form-error" role="alert">{{ formError }}</p>
    </AppModal>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import type { ResolvedRestrictionRule, RestrictionAction, RestrictionKind, RestrictionMatchMode, RestrictionRuleInput, RestrictionRuleOverrides, RestrictionScope } from '@contracts'
import { AppBadge, AppEmptyState, AppItemCard, AppSwitch } from '@shared/ui'
import AppButton from '@shared/ui/AppButton.vue'
import AppInput from '@shared/ui/AppInput.vue'
import AppModal from '@shared/ui/AppModal.vue'
import AppSelect from '@shared/ui/AppSelect.vue'
import FormField from '@shared/ui/FormField.vue'
import IconTrash from '@shared/ui/IconTrash.vue'
import { useAppStore } from '@core/stores/app'
import { errorText } from '@shared/utils/errorText'
import { settingsEndpoints } from '../api'

const props = defineProps<{ scope: RestrictionScope; targetId?: string }>()

const KIND_LABELS: Record<RestrictionKind, string> = {
  command: 'Команда',
  read_file: 'Чтение файла',
  write_file: 'Запись файла',
}
const ACTION_LABELS: Record<RestrictionAction, string> = {
  ask: 'Спрашивать',
  deny: 'Запрещать',
}
const ORIGIN_LABELS: Record<RestrictionScope, string> = {
  global: 'Глобальное',
  group: 'Группа',
  project: 'Проект',
}
const MODE_LABELS: Record<RestrictionMatchMode, string> = {
  glob: 'Маска пути',
  substring: 'Подстрока',
  regex: 'Регулярное выражение',
}
const KIND_OPTIONS = [
  { value: 'command', label: KIND_LABELS.command },
  { value: 'read_file', label: KIND_LABELS.read_file },
  { value: 'write_file', label: KIND_LABELS.write_file },
]
const ACTION_OPTIONS = [
  { value: 'ask', label: ACTION_LABELS.ask },
  { value: 'deny', label: ACTION_LABELS.deny },
]

const appStore = useAppStore()
const entries = ref<ResolvedRestrictionRule[]>([])
const loading = ref(true)
const listError = ref('')
const busyIds = ref(new Set<string>())
let loadRevision = 0

const kindLabel = (kind: RestrictionKind) => KIND_LABELS[kind]
const actionLabel = (action: RestrictionAction) => ACTION_LABELS[action]
const originLabel = (origin: RestrictionScope) => ORIGIN_LABELS[origin]
const modeLabel = (mode: RestrictionMatchMode) => MODE_LABELS[mode]

const isInherited = (entry: ResolvedRestrictionRule) => props.scope === 'project' && entry.origin !== 'project'
const isOwn = (entry: ResolvedRestrictionRule) => !isInherited(entry)
const isExcluded = (entry: ResolvedRestrictionRule) => props.scope === 'project' && !!props.targetId && entry.rule.excluded.includes(props.targetId)

async function reload() {
  const revision = ++loadRevision
  loading.value = true
  listError.value = ''
  try {
    const query: { scope: RestrictionScope; targetId?: string } = { scope: props.scope }
    if (props.scope !== 'global' && props.targetId) query.targetId = props.targetId
    const result = await settingsEndpoints.getRestrictions({ params: {}, query })
    if (revision === loadRevision) entries.value = result
  } catch (error) {
    if (revision === loadRevision) listError.value = errorText(error)
  } finally {
    if (revision === loadRevision) loading.value = false
  }
}

async function toggleEnabled(entry: ResolvedRestrictionRule, enabled: boolean) {
  if (!isOwn(entry) || busyIds.value.has(entry.rule.id)) return
  busyIds.value.add(entry.rule.id)
  try {
    await settingsEndpoints.putRestrictionsById({
      params: { id: entry.rule.id },
      body: {
        scope: entry.rule.scope,
        target_id: entry.rule.target_id,
        kind: entry.rule.kind,
        pattern: entry.rule.pattern,
        match_mode: entry.rule.match_mode,
        action: entry.rule.action,
        enabled,
        title: entry.rule.title,
        description: entry.rule.description,
      },
    })
    appStore.toast(enabled ? 'Правило включено' : 'Правило выключено', 'success')
    await reload()
  } catch (error) {
    appStore.toast(errorText(error), 'error')
  } finally {
    busyIds.value.delete(entry.rule.id)
  }
}

async function toggleExcluded(entry: ResolvedRestrictionRule) {
  if (!isInherited(entry) || !props.targetId || busyIds.value.has(entry.rule.id)) return
  const excluded = !isExcluded(entry)
  busyIds.value.add(entry.rule.id)
  try {
    await settingsEndpoints.postRestrictionsByIdExclude({
      params: { id: entry.rule.id },
      body: { projectId: props.targetId, excluded },
    })
    appStore.toast(excluded ? 'Правило исключено для проекта' : 'Правило возвращено', 'success')
    await reload()
  } catch (error) {
    appStore.toast(errorText(error), 'error')
  } finally {
    busyIds.value.delete(entry.rule.id)
  }
}

async function remove(entry: ResolvedRestrictionRule) {
  const confirmed = await appStore.confirm(`Удалить правило «${entry.rule.title}»?`, { confirmLabel: 'Удалить', danger: true })
  if (!confirmed) return
  busyIds.value.add(entry.rule.id)
  try {
    await settingsEndpoints.deleteRestrictionsById({ params: { id: entry.rule.id } })
    appStore.toast('Удалено', 'success')
    await reload()
  } catch (error) {
    appStore.toast(errorText(error), 'error')
  } finally {
    busyIds.value.delete(entry.rule.id)
  }
}

interface RuleForm {
  title: string
  description: string
  kind: RestrictionKind
  match_mode: RestrictionMatchMode
  pattern: string
  action: RestrictionAction
  enabled: boolean
}

const showModal = ref(false)
const saving = ref(false)
const formError = ref('')
const editEntry = ref<ResolvedRestrictionRule | null>(null)
const form = ref<RuleForm>({
  title: '',
  description: '',
  kind: 'command',
  match_mode: 'substring',
  pattern: '',
  action: 'ask',
  enabled: true,
})

const editingInherited = computed(() => !!editEntry.value && isInherited(editEntry.value))
const modalTitle = computed(() => {
  if (!editEntry.value) return 'Добавить правило'
  return editingInherited.value ? 'Открепить и изменить' : 'Изменить правило'
})
const modeOptions = computed(() => form.value.kind === 'command'
  ? [{ value: 'substring', label: MODE_LABELS.substring }, { value: 'regex', label: MODE_LABELS.regex }]
  : [{ value: 'glob', label: MODE_LABELS.glob }])
const patternHint = computed(() => {
  if (form.value.kind !== 'command') return 'Glob-маска пути относительно проекта, например .env, **/*.pem или secrets/**'
  return form.value.match_mode === 'regex'
    ? 'Регулярное выражение, например rm\\s+-rf'
    : 'Часть текста команды, например curl'
})
const patternPlaceholder = computed(() => form.value.kind !== 'command'
  ? '.env'
  : form.value.match_mode === 'regex' ? 'rm\\s+-rf' : 'curl')

watch(form, () => {
  if (formError.value) formError.value = ''
}, { deep: true })

function setKind(value: string) {
  const kind = value as RestrictionKind
  form.value.kind = kind
  if (kind === 'command') {
    if (form.value.match_mode === 'glob') form.value.match_mode = 'substring'
  } else {
    form.value.match_mode = 'glob'
  }
}
function setMatchMode(value: string) {
  form.value.match_mode = value as RestrictionMatchMode
}
function setAction(value: string) {
  form.value.action = value as RestrictionAction
}

function openCreate() {
  editEntry.value = null
  form.value = {
    title: '',
    description: '',
    kind: 'command',
    match_mode: 'substring',
    pattern: '',
    action: 'ask',
    enabled: true,
  }
  formError.value = ''
  showModal.value = true
}

function openEdit(entry: ResolvedRestrictionRule) {
  editEntry.value = entry
  form.value = {
    title: entry.rule.title,
    description: entry.rule.description,
    kind: entry.rule.kind,
    match_mode: entry.rule.match_mode,
    pattern: entry.rule.pattern,
    action: entry.rule.action,
    enabled: entry.rule.enabled,
  }
  formError.value = ''
  showModal.value = true
}

function buildInput(entry?: ResolvedRestrictionRule): RestrictionRuleInput {
  return {
    scope: props.scope,
    target_id: props.scope === 'global' ? null : (entry?.rule.target_id ?? props.targetId ?? null),
    kind: form.value.kind,
    pattern: form.value.pattern.trim(),
    match_mode: form.value.match_mode,
    action: form.value.action,
    enabled: form.value.enabled,
    title: form.value.title.trim(),
    description: form.value.description.trim(),
  }
}

async function save() {
  if (saving.value) return
  const entry = editEntry.value
  const input = buildInput(entry ?? undefined)
  saving.value = true
  formError.value = ''
  try {
    if (entry && editingInherited.value) {
      const overrides: RestrictionRuleOverrides = {
        kind: input.kind,
        pattern: input.pattern,
        match_mode: input.match_mode,
        action: input.action,
        enabled: input.enabled,
        title: input.title,
        description: input.description,
      }
      await settingsEndpoints.postRestrictionsByIdDetach({
        params: { id: entry.rule.id },
        body: { projectId: props.targetId!, overrides },
      })
      appStore.toast('Сохранено для этого проекта', 'success')
    } else if (entry) {
      await settingsEndpoints.putRestrictionsById({ params: { id: entry.rule.id }, body: input })
      appStore.toast('Сохранено', 'success')
    } else {
      await settingsEndpoints.postRestrictions({ params: {}, body: input })
      appStore.toast('Создано', 'success')
    }
    showModal.value = false
    await reload()
  } catch (error) {
    formError.value = errorText(error)
  } finally {
    saving.value = false
  }
}

onMounted(() => { void reload() })
watch(() => [props.scope, props.targetId], () => { void reload() })
</script>

<style scoped>
.restrictions { display: flex; flex-direction: column; gap: var(--sp-3); }
.restrictions-header { display: flex; align-items: flex-start; justify-content: space-between; gap: var(--sp-3); }
.acp-note { margin: 0; flex: 1; font-size: var(--fs-sm); color: var(--text-muted); line-height: 1.45; }
.item-list { display: flex; flex-direction: column; gap: var(--sp-2); }
.loading { color: var(--text-muted); font-size: var(--fs-sm); padding: var(--sp-2) 0; }
.rule-pattern { font-family: var(--font-mono); font-size: var(--fs-xs); overflow-wrap: anywhere; }
.rule-description { display: block; margin-top: 2px; font-size: var(--fs-xs); color: var(--text-faint); }
.list-error, .form-error { margin: 0; font-size: var(--fs-sm); color: var(--danger-hover); }
.shared-note { margin: 0; padding: var(--sp-2) var(--sp-3); background: var(--blue-soft); border-radius: var(--radius-sm); font-size: var(--fs-sm); line-height: 1.45; color: var(--text-muted); }
.row { display: grid; grid-template-columns: 1fr 1fr; gap: var(--sp-3); align-items: end; }
.switch-field { display: flex; align-items: center; min-height: var(--size-md); }
</style>
