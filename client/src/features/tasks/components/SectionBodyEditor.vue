<template>
  <div class="section-editor">
    <div class="section-editor-bar">
      <span class="section-editor-hint">Markdown; схемы — блоки <code>```mermaid</code>.</span>
      <div class="section-editor-actions">
        <AppButton variant="subtle" size="xs" icon :pressed="previewOpen" :title="previewLabel" :aria-label="previewLabel" @click="previewOpen = !previewOpen">
          <UIIconEye />
        </AppButton>
        <AppButton variant="subtle" size="xs" :pressed="guideOpen" :disabled="disabled" @click="guideOpen = !guideOpen">Как рисовать схемы</AppButton>
      </div>
    </div>
    <div class="section-editor-grid">
      <AppTextarea
        :model-value="modelValue"
        @update:model-value="$emit('update:modelValue', $event)"
        mono block :disabled="disabled" :rows="rows" :placeholder="placeholder" :aria-label="ariaLabel" spellcheck="false"
      />
      <section v-if="previewOpen" class="section-editor-preview" :aria-label="'Предпросмотр: ' + ariaLabel">
        <MessageMarkdown v-if="modelValue.trim()" :text="modelValue" :smooth="false" />
        <p v-else class="section-editor-empty">Предпросмотр появится, когда вы начнёте писать.</p>
      </section>
    </div>
    <DiagramGuide v-model="guideOpen" :can-insert="!disabled" @insert="insert" />
  </div>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import AppButton from '@shared/ui/AppButton.vue'
import AppTextarea from '@shared/ui/AppTextarea.vue'
import { IconEye as UIIconEye } from '@shared/ui/icons'
import { MessageMarkdown } from '@features/agent-chat'
import DiagramGuide from './DiagramGuide.vue'

const props = withDefaults(defineProps<{
  modelValue: string
  disabled?: boolean
  rows?: number
  placeholder?: string
  ariaLabel?: string
}>(), { rows: 8, placeholder: 'Описание в markdown', ariaLabel: 'Описание раздела' })
const emit = defineEmits<{ 'update:modelValue': [value: string] }>()
const previewOpen = ref(false)
const previewLabel = computed(() => previewOpen.value ? 'Скрыть предпросмотр' : 'Показать предпросмотр')
const guideOpen = ref(false)
watch(() => props.disabled, disabled => { if (disabled) guideOpen.value = false })
function insert(code: string) {
  if (props.disabled) return
  const gap = !props.modelValue ? '' : props.modelValue.endsWith('\n\n') ? '' : props.modelValue.endsWith('\n') ? '\n' : '\n\n'
  emit('update:modelValue', props.modelValue + `${gap}\`\`\`mermaid\n${code}\n\`\`\`\n`)
}
</script>

<style scoped>
.section-editor { display: flex; flex-direction: column; gap: 8px; min-width: 0; }
.section-editor-bar { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
.section-editor-hint { font-size: var(--fs-sm); color: var(--text-faint); }
.section-editor-hint code { padding: 0 var(--sp-1); border-radius: var(--radius-xs); background: var(--bg3); font-family: var(--font-mono); font-size: var(--fs-xs); }
.section-editor-actions { display: flex; align-items: center; gap: var(--sp-1); flex-wrap: wrap; }
.section-editor-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); gap: 8px; align-items: start; }
.section-editor-grid > * { min-width: 0; }
.section-editor-preview { min-height: 120px; max-height: 320px; overflow: auto; padding: 8px 10px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg); }
.section-editor-empty { padding: 8px 0; font-size: var(--fs-sm); line-height: var(--lh-normal); color: var(--text-faint); }
</style>
