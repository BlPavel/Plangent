<template>
  <div class="conflict-behavior">
    <div class="cb-field">
      <div class="cb-head">
        <span class="cb-label">Режим разрешения конфликтов</span>
        <AppButton v-if="modeOwn" variant="link" size="xs" :title="'Вернуть значение ' + sourceText(source)" @click="reset('conflict_mode')">сбросить</AppButton>
      </div>
      <AppSegmented :model-value="mode" :options="modeOptions" label="Режим разрешения конфликтов" @update:model-value="setMode" />
      <small class="cb-hint">
        {{ mode === 'auto'
          ? '«Автономно»: агент сам применяет решённые файлы и продолжает merge/rebase. Остановится и покажет карточку, только если не уверен, нужен выбор стороны или возникла ошибка.'
          : '«С проверкой»: агент разбирает файлы, но каждый решённый файл ждёт вашего «Принять» или «Переделать». Затем вы нажимаете «Продолжить».' }}
      </small>
      <small v-if="!modeOwn" class="cb-hint">Сейчас: {{ mode === 'auto' ? 'автономно' : 'с проверкой' }} {{ sourceText(source) }}.</small>
    </div>
    <div class="cb-field">
      <div class="cb-head">
        <span class="cb-label">Автозапуск агента</span>
        <AppButton v-if="autoOwn" variant="link" size="xs" :title="'Вернуть значение ' + sourceText(autoSource)" @click="reset('conflict_auto_start')">сбросить</AppButton>
      </div>
      <AppSwitch :model-value="autoStart" @update:model-value="setAutoStart">Автоматически запускать агента при конфликте</AppSwitch>
      <small class="cb-hint">Когда ручной merge или rebase остановился на конфликте: если включено — агент запустится сразу; если выключено (по умолчанию) — в панели «Конфликты» появится форма, где агент уже подставлен из настроек, можно сменить его и добавить контекст. Запуск «с агентом» из меню ветки всегда стартует агента сразу.</small>
      <small v-if="!autoOwn" class="cb-hint">Сейчас: {{ autoStart ? 'включён' : 'выключен' }} {{ sourceText(autoSource) }}.</small>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { ProjectGitSettings } from '@contracts'
import AppButton from '@shared/ui/AppButton.vue'
import AppSegmented from '@shared/ui/AppSegmented.vue'
import AppSwitch from '@shared/ui/AppSwitch.vue'

/** Conflict resolution mode and automatic agent start, inherited like the other Git settings. */
const props = withDefaults(defineProps<{ modelValue: ProjectGitSettings; inherited: ProjectGitSettings; source?: string; autoSource?: string }>(), { source: undefined, autoSource: undefined })
const emit = defineEmits<{ 'update:modelValue': [value: ProjectGitSettings] }>()
const modeOptions = [
  { value: 'auto', label: 'Автономно' },
  { value: 'check', label: 'С проверкой' },
]
const modeOwn = computed(() => Object.hasOwn(props.modelValue, 'conflict_mode'))
const autoOwn = computed(() => Object.hasOwn(props.modelValue, 'conflict_auto_start'))
const mode = computed<'auto' | 'check'>(() => {
  const value = modeOwn.value ? props.modelValue.conflict_mode : props.inherited.conflict_mode
  return value === 'check' ? 'check' : 'auto'
})
const autoStart = computed(() => Boolean(autoOwn.value ? props.modelValue.conflict_auto_start : props.inherited.conflict_auto_start))
function sourceText(source?: string): string {
  return source === 'group' ? 'из группы' : source === 'global' ? 'из глобальных настроек' : source === 'project' ? 'из настроек проекта' : 'по умолчанию'
}
function setMode(value: string) {
  emit('update:modelValue', { ...props.modelValue, conflict_mode: value === 'check' ? 'check' : 'auto' })
}
function setAutoStart(value: boolean) {
  emit('update:modelValue', { ...props.modelValue, conflict_auto_start: value })
}
function reset(key: 'conflict_mode' | 'conflict_auto_start') {
  const next = { ...props.modelValue }
  delete next[key]
  emit('update:modelValue', next)
}
</script>

<style scoped>
.conflict-behavior { display: flex; flex-direction: column; gap: var(--sp-3); }
.cb-field { display: flex; flex-direction: column; gap: 6px; min-width: 0; }
.cb-head { display: flex; align-items: center; gap: var(--sp-2); min-height: 18px; }
.cb-label { font-size: var(--fs-md); font-weight: var(--fw-medium); color: var(--text); }
.cb-hint { font-size: var(--fs-xs); line-height: 1.45; color: var(--text-faint); }
</style>
