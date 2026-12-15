<template>
  <div v-if="message && !dismissed" class="error-notice">
    <div class="error-content">
      <div class="error-message" role="alert">{{ message }}</div>
      <slot />
    </div>
    <AppButton variant="subtle" size="xs" icon type="button" title="Скрыть ошибку" aria-label="Скрыть ошибку" @click="dismiss">
      <IconClose />
    </AppButton>
  </div>
</template>

<script setup lang="ts">
import { ref, watch } from 'vue'
import AppButton from './AppButton.vue'
import { IconClose } from './icons'

const props = defineProps<{ message: string | null | undefined }>()
const emit = defineEmits<{ dismiss: [] }>()
const dismissed = ref(false)
watch(() => props.message, () => { dismissed.value = false })

function dismiss() {
  dismissed.value = true
  emit('dismiss')
}
</script>

<style scoped>
.error-notice {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  align-items: start;
  gap: var(--sp-2);
  padding: var(--sp-1) var(--sp-2);
  border-radius: var(--radius-sm);
  background: var(--danger-soft);
  color: var(--danger-hover);
  font-size: var(--fs-sm);
}
.error-message { white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
