<template>
  <div class="prep-review">
    <div class="pr-field">
      <div class="pr-head">
        <span class="pr-label">Авторевью после сохранения</span>
        <AppButton
          v-if="autoOwn" variant="link" size="xs"
          :title="'Вернуть значение ' + sourceText(autoSource)" @click="reset(keys.auto)"
        >сбросить</AppButton>
      </div>
      <AppSwitch :model-value="autoReview" @update:model-value="setAutoReview">Запускать ревью после сохранения {{ documentName }}</AppSwitch>
      <small class="pr-hint">
        Когда агент сохранил документ и завершил ход, Plangent один раз запустит ревью агентом для ревью. Уточняющие вопросы до сохранения ревью не запускают.
      </small>
      <small v-if="!autoOwn" class="pr-hint">Сейчас: {{ autoReview ? 'включено' : 'выключено' }} {{ sourceText(autoSource) }}.</small>
    </div>
    <div class="pr-field">
      <div class="pr-head">
        <span class="pr-label">Автоисправление замечаний</span>
        <AppButton
          v-if="fixOwn" variant="link" size="xs"
          :title="'Вернуть значение ' + sourceText(fixSource)" @click="reset(keys.fix)"
        >сбросить</AppButton>
      </div>
      <AppSwitch :model-value="autoFix" @update:model-value="setAutoFix">Отправлять замечания ревью на исправление</AppSwitch>
      <small class="pr-hint">
        Открытые замечания ревью автоматически принимаются и отправляются на исправление в чат автора документа (или новому агенту, если чат автора недоступен).
      </small>
      <small v-if="!fixOwn" class="pr-hint">Сейчас: {{ autoFix ? 'включено' : 'выключено' }} {{ sourceText(fixSource) }}.</small>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { ProjectGitSettings } from '@contracts'
import AppButton from '@shared/ui/AppButton.vue'
import AppSwitch from '@shared/ui/AppSwitch.vue'

/** Automatic review and fixing for a preparation document (plan, architecture or QA), inherited like the other Git settings. */
type Target = 'plan' | 'architecture' | 'qa'
type Key = 'plan_auto_review' | 'plan_review_auto_fix' | 'architecture_auto_review' | 'architecture_review_auto_fix' | 'qa_auto_review' | 'qa_review_auto_fix'
const KEYS = {
  plan: { auto: 'plan_auto_review', fix: 'plan_review_auto_fix' },
  architecture: { auto: 'architecture_auto_review', fix: 'architecture_review_auto_fix' },
  qa: { auto: 'qa_auto_review', fix: 'qa_review_auto_fix' },
} as const satisfies Record<Target, { auto: Key; fix: Key }>
const props = withDefaults(defineProps<{
  target: Target
  modelValue: ProjectGitSettings
  inherited: ProjectGitSettings
  sources?: Record<string, string>
}>(), { sources: undefined })
const emit = defineEmits<{ 'update:modelValue': [value: ProjectGitSettings] }>()

const keys = computed(() => KEYS[props.target])
const documentName = computed(() => props.target === 'plan' ? 'плана' : props.target === 'architecture' ? 'архитектуры' : 'QA')
const autoOwn = computed(() => Object.hasOwn(props.modelValue, keys.value.auto))
const fixOwn = computed(() => Object.hasOwn(props.modelValue, keys.value.fix))
const autoReview = computed(() => Boolean(autoOwn.value ? props.modelValue[keys.value.auto] : props.inherited[keys.value.auto]))
const autoFix = computed(() => Boolean(fixOwn.value ? props.modelValue[keys.value.fix] : props.inherited[keys.value.fix]))
const autoSource = computed(() => props.sources?.[keys.value.auto])
const fixSource = computed(() => props.sources?.[keys.value.fix])

function sourceText(source?: string): string {
  return source === 'group' ? 'из группы' : source === 'global' ? 'из глобальных настроек' : source === 'project' ? 'из настроек проекта' : 'по умолчанию'
}
function setAutoReview(value: boolean) {
  emit('update:modelValue', { ...props.modelValue, [keys.value.auto]: value })
}
function setAutoFix(value: boolean) {
  emit('update:modelValue', { ...props.modelValue, [keys.value.fix]: value })
}
function reset(key: Key) {
  const next = { ...props.modelValue }
  delete next[key]
  emit('update:modelValue', next)
}
</script>

<style scoped>
.prep-review { display: flex; flex-direction: column; gap: var(--sp-3); }
.pr-field { display: flex; flex-direction: column; gap: 6px; min-width: 0; }
.pr-head { display: flex; align-items: center; gap: var(--sp-2); min-height: 18px; }
.pr-label { font-size: var(--fs-md); font-weight: var(--fw-medium); color: var(--text); }
.pr-hint { font-size: var(--fs-xs); line-height: 1.45; color: var(--text-faint); }
</style>
