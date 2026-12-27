<template>
  <div class="code-review-auto-fix">
    <div class="craf-field">
      <div class="craf-head">
        <span class="craf-label">Автоисправление замечаний ревью</span>
        <AppButton
          v-if="own('code_review_auto_fix')" variant="link" size="xs"
          :title="'Вернуть значение ' + sourceText(source('code_review_auto_fix'))" @click="reset('code_review_auto_fix')"
        >сбросить</AppButton>
      </div>
      <AppSwitch :model-value="enabled" @update:model-value="setEnabled">Автоматически исправлять замечания ревью</AppSwitch>
      <small class="craf-hint">
        Когда ревью кода завершилось с новыми замечаниями, Plangent сам отправит их исправителю и после исправления повторит ревью. Выключено по умолчанию; при запуске ревью это можно переключить.
      </small>
      <small v-if="!own('code_review_auto_fix')" class="craf-hint">Сейчас: {{ enabled ? 'включено' : 'выключено' }} {{ sourceText(source('code_review_auto_fix')) }}.</small>
    </div>
    <div class="craf-field">
      <div class="craf-head">
        <span class="craf-label">Куда отправлять исправления</span>
        <AppButton
          v-if="own('code_review_auto_fix_target')" variant="link" size="xs"
          :title="'Вернуть значение ' + sourceText(source('code_review_auto_fix_target'))" @click="reset('code_review_auto_fix_target')"
        >сбросить</AppButton>
      </div>
      <AppSegmented :model-value="target" :options="targetOptions" label="Куда отправлять исправления" @update:model-value="setTarget" />
      <small class="craf-hint">
        «Чат работы» — исправляет в чате поручения или задачи; «Новый агент» — запускает отдельного агента-исправителя (по настройкам «Агент для правок»).
      </small>
      <small v-if="!own('code_review_auto_fix_target')" class="craf-hint">Сейчас: {{ target === 'fixer' ? 'новый агент' : 'чат работы' }} {{ sourceText(source('code_review_auto_fix_target')) }}.</small>
    </div>
    <div class="craf-field">
      <div class="craf-head">
        <span class="craf-label">Число циклов «Ревью → Исправление»</span>
        <AppButton
          v-if="own('code_review_auto_fix_iterations')" variant="link" size="xs"
          :title="'Вернуть значение ' + sourceText(source('code_review_auto_fix_iterations'))" @click="reset('code_review_auto_fix_iterations')"
        >сбросить</AppButton>
      </div>
      <AppInput
        class="craf-iterations" type="number" min="1" max="10" step="1" size="sm"
        :model-value="String(iterations)" aria-label="Число циклов «Ревью → Исправление»"
        @update:model-value="setIterations"
      />
      <small class="craf-hint">Сколько полных циклов выполнять до остановки (от 1 до 10). После последнего исправления контрольное ревью не запускается.</small>
      <small v-if="!own('code_review_auto_fix_iterations')" class="craf-hint">Сейчас: {{ iterations }} {{ sourceText(source('code_review_auto_fix_iterations')) }}.</small>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { ProjectGitSettings } from '@contracts'
import AppButton from '@shared/ui/AppButton.vue'
import AppInput from '@shared/ui/AppInput.vue'
import AppSegmented from '@shared/ui/AppSegmented.vue'
import AppSwitch from '@shared/ui/AppSwitch.vue'

/** Automatic code-review fixing defaults, inherited like the other Git settings. */
type Key = 'code_review_auto_fix' | 'code_review_auto_fix_target' | 'code_review_auto_fix_iterations'
const props = withDefaults(defineProps<{
  modelValue: ProjectGitSettings
  inherited: ProjectGitSettings
  sources?: Partial<Record<Key, string>>
}>(), { sources: undefined })
const emit = defineEmits<{ 'update:modelValue': [value: ProjectGitSettings] }>()

const targetOptions = [
  { value: 'work', label: 'Чат работы' },
  { value: 'fixer', label: 'Новый агент' },
]
const own = (key: Key) => Object.hasOwn(props.modelValue, key)
const source = (key: Key) => props.sources?.[key]
const value = (key: Key) => own(key) ? props.modelValue[key] : props.inherited[key]
const enabled = computed(() => Boolean(value('code_review_auto_fix')))
const target = computed<'work' | 'fixer'>(() => value('code_review_auto_fix_target') === 'fixer' ? 'fixer' : 'work')
const iterations = computed(() => {
  const raw = value('code_review_auto_fix_iterations')
  const parsed = typeof raw === 'number' && Number.isFinite(raw) ? Math.trunc(raw) : 1
  return Math.min(10, Math.max(1, parsed))
})

function sourceText(source?: string): string {
  return source === 'group' ? 'из группы' : source === 'global' ? 'из глобальных настроек' : source === 'project' ? 'из настроек проекта' : 'по умолчанию'
}
function setEnabled(next: boolean) {
  emit('update:modelValue', { ...props.modelValue, code_review_auto_fix: next })
}
function setTarget(next: string) {
  emit('update:modelValue', { ...props.modelValue, code_review_auto_fix_target: next === 'fixer' ? 'fixer' : 'work' })
}
function setIterations(raw: string) {
  if (raw.trim() === '') return
  const parsed = Math.trunc(Number(raw))
  if (!Number.isFinite(parsed)) return
  emit('update:modelValue', { ...props.modelValue, code_review_auto_fix_iterations: Math.min(10, Math.max(1, parsed)) })
}
function reset(key: Key) {
  const next = { ...props.modelValue }
  delete next[key]
  emit('update:modelValue', next)
}
</script>

<style scoped>
.code-review-auto-fix { display: flex; flex-direction: column; gap: var(--sp-3); }
.craf-field { display: flex; flex-direction: column; gap: 6px; min-width: 0; }
.craf-head { display: flex; align-items: center; gap: var(--sp-2); min-height: 18px; }
.craf-label { font-size: var(--fs-md); font-weight: var(--fw-medium); color: var(--text); }
.craf-iterations { width: 96px; }
.craf-hint { font-size: var(--fs-xs); line-height: 1.45; color: var(--text-faint); }
</style>
