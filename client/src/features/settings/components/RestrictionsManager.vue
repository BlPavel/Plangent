<template>
  <div class="restrictions">
    <div class="restrictions-header">
      <p class="acp-note">
        Правила действуют даже в режиме «без вопросов». Поддерживаемые адаптеры claude-agent-acp также блокируют встроенные файловые инструменты, которые обходят Plangent.
      </p>
      <div v-if="!listError" class="header-actions">
        <AppButton v-if="agent" variant="blue" size="sm" :disabled="loading" @click="agent.open('', 'restrictions')">▸ Написать с агентом</AppButton>
        <AppButton variant="primary" size="sm" :disabled="loading" @click="openCreate">+ Добавить</AppButton>
      </div>
    </div>

    <div v-if="listError" class="list-status">
      <p class="list-error" role="alert">{{ listError }}</p>
      <AppButton variant="ghost" size="sm" @click="reload">Повторить</AppButton>
    </div>

    <div v-else class="item-list">
      <div v-if="loading && !entries.length" class="loading">Загрузка...</div>
      <AppEmptyState v-else-if="!entries.length" small>
        Правил пока нет. Нажмите «+ Добавить», чтобы создать первое.
      </AppEmptyState>
      <AppItemCard
        v-for="entry in entries"
        :key="entry.rule.id"
        :dimmed="isExcluded(entry) || !entry.rule.enabled"
        actions-align="center"
      >
        <template #title>
          <span data-rule-title>{{ entry.rule.title }}</span>
          <AppBadge :tone="entry.rule.action === 'deny' ? 'danger' : 'warning'">{{ actionLabel(entry.rule.action) }}</AppBadge>
          <AppBadge v-if="isExcluded(entry)">Исключено</AppBadge>
          <AppBadge v-else-if="isInherited(entry) && !entry.rule.enabled">Выключено</AppBadge>
        </template>
        <template #subtitle>
          <div class="rule-details">
            <code class="rule-pattern">{{ entry.rule.pattern }}</code>
            <p class="rule-meta">{{ kindLabel(entry.rule.kind) }} · {{ modeLabel(entry.rule.match_mode) }} · {{ originLabel(entry.origin) }}</p>
            <p v-if="entry.rule.description" class="rule-description">{{ entry.rule.description }}</p>
          </div>
        </template>
        <template #actions>
          <div v-if="isInherited(entry)" class="rule-controls">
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
          </div>
          <div v-else class="rule-controls">
            <AppSwitch
              :model-value="entry.rule.enabled"
              :label="entry.rule.enabled ? 'Включено' : 'Выключено'"
              :disabled="busyIds.has(entry.rule.id)"
              :aria-label="`Активность правила «${entry.rule.title}»`"
              @update:model-value="toggleEnabled(entry, $event)"
            />
            <div class="rule-edit-actions">
              <AppButton
                variant="ghost"
                size="sm"
                data-action="edit"
                :disabled="busyIds.has(entry.rule.id)"
                @click="openEdit(entry)"
              >Изменить</AppButton>
              <AppButton
                variant="danger-ghost"
                size="sm"
                icon
                title="Удалить"
                data-action="delete"
                :disabled="busyIds.has(entry.rule.id)"
                @click="remove(entry)"
              ><IconTrash /></AppButton>
            </div>
          </div>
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
      <RestrictionRuleFields v-model="form" :disabled="saving" />
      <p v-if="formError" class="form-error" role="alert">{{ formError }}</p>
    </AppModal>
  </div>
</template>

<script setup lang="ts">
import { computed, inject, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import type { ResolvedRestrictionRule, RestrictionDraft, RestrictionAction, RestrictionKind, RestrictionMatchMode, RestrictionRuleInput, RestrictionRuleOverrides, RestrictionScope } from '@contracts'
import { AppBadge, AppEmptyState, AppItemCard, AppSwitch } from '@shared/ui'
import AppButton from '@shared/ui/AppButton.vue'
import AppModal from '@shared/ui/AppModal.vue'
import IconTrash from '@shared/ui/IconTrash.vue'
import { useAppStore } from '@core/stores/app'
import { errorText } from '@shared/utils/errorText'
import { settingsEndpoints } from '../api'
import { onSettingsChanged } from '../events'
import { libraryAgentKey } from '@features/library'
import { KIND_LABELS, ACTION_LABELS, ORIGIN_LABELS, MODE_LABELS } from '../utils/restriction-labels'
import RestrictionRuleFields from './RestrictionRuleFields.vue'

const props = defineProps<{ scope: RestrictionScope; targetId?: string }>()

const agent = inject(libraryAgentKey, null)

const appStore = useAppStore()
const RESTRICTION_ERRORS = [
  [/^Developer token required$/, 'Для доступа к ограничениям откройте настройки в приложении Plangent. Если ошибка возникла в приложении, перезапустите его вместе с сервером.'],
] as const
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
    if (revision === loadRevision) {
      entries.value = []
      listError.value = errorText(error, RESTRICTION_ERRORS)
    }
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
    appStore.toast(errorText(error, RESTRICTION_ERRORS), 'error')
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
    appStore.toast(errorText(error, RESTRICTION_ERRORS), 'error')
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
    appStore.toast(errorText(error, RESTRICTION_ERRORS), 'error')
  } finally {
    busyIds.value.delete(entry.rule.id)
  }
}

const showModal = ref(false)
const saving = ref(false)
const formError = ref('')
const editEntry = ref<ResolvedRestrictionRule | null>(null)
const form = ref<RestrictionDraft>({
  title: '',
  description: '',
  kind: 'command',
  match_mode: 'substring',
  pattern: '',
  action: 'ask',
})

const editingInherited = computed(() => !!editEntry.value && isInherited(editEntry.value))
const modalTitle = computed(() => {
  if (!editEntry.value) return 'Добавить правило'
  return editingInherited.value ? 'Открепить и изменить' : 'Изменить правило'
})
watch(form, () => {
  if (formError.value) formError.value = ''
}, { deep: true })

function openCreate() {
  editEntry.value = null
  form.value = {
    title: '',
    description: '',
    kind: 'command',
    match_mode: 'substring',
    pattern: '',
    action: 'ask',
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
    enabled: entry?.rule.enabled ?? true,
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
    formError.value = errorText(error, RESTRICTION_ERRORS)
  } finally {
    saving.value = false
  }
}

onMounted(() => { void reload() })
defineExpose({ reload })
const stopSettings = onSettingsChanged(event => {
  if (!event.areas.includes('restrictions')) return
  if (event.scope !== props.scope) return
  if (props.scope === 'global' ? event.targetId != null : event.targetId !== props.targetId) return
  if (saving.value) return
  void reload()
})
onBeforeUnmount(stopSettings)
watch(() => [props.scope, props.targetId], () => {
  entries.value = []
  showModal.value = false
  void reload()
})
</script>

<style scoped>
.restrictions { display: flex; flex-direction: column; gap: var(--sp-3); container-type: inline-size; }
.restrictions-header { display: flex; flex-wrap: wrap; align-items: flex-start; justify-content: space-between; gap: var(--sp-3); }
.header-actions { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: var(--sp-2); }
.acp-note { margin: 0; flex: 1; font-size: var(--fs-sm); color: var(--text-muted); line-height: 1.45; }
.item-list { display: flex; flex-direction: column; gap: var(--sp-2); }
.list-status { display: flex; flex-direction: column; align-items: flex-start; gap: var(--sp-2); }
.loading { color: var(--text-muted); font-size: var(--fs-sm); padding: var(--sp-2) 0; }
.rule-details { display: flex; flex-direction: column; gap: var(--sp-1); margin-top: var(--sp-1); }
.rule-pattern { font-family: var(--font-mono); font-size: var(--fs-sm); color: var(--text); white-space: pre-wrap; }
.rule-meta, .rule-description { margin: 0; }
.rule-controls, .rule-edit-actions { display: flex; align-items: center; gap: var(--sp-2); }
.rule-controls { gap: var(--sp-3); }
.list-error, .form-error { margin: 0; font-size: var(--fs-sm); color: var(--danger-hover); }
.shared-note { margin: 0; padding: var(--sp-2) var(--sp-3); background: var(--blue-soft); border-radius: var(--radius-sm); font-size: var(--fs-sm); line-height: 1.45; color: var(--text-muted); }

@container (max-width: 540px) {
  .rule-controls { flex-direction: column; align-items: flex-end; gap: var(--sp-1); }
}
</style>
