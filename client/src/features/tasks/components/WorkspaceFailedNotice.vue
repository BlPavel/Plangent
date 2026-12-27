<template>
  <div class="workspace-failed" role="alert">
    <div class="workspace-failed-body">
      <strong class="workspace-failed-title">Не удалось подготовить рабочее место</strong>
      <span class="workspace-failed-error">{{ workspace?.error || error || 'Причина не указана' }}</span>
      <span class="workspace-failed-hint">Проверьте доступ к Git-серверу и подключение VPN, если оно нужно, затем повторите подготовку.</span>
    </div>
    <AppButton variant="primary" size="sm" :disabled="retrying" @click="$emit('retry')">{{ retrying ? 'Повторяем подготовку…' : 'Повторить подготовку' }}</AppButton>
  </div>
</template>
<script setup lang="ts">
import AppButton from '@shared/ui/AppButton.vue'
import type { Workspace } from '@contracts'

defineProps<{ workspace?: Workspace | null; error?: string; retrying?: boolean }>()
defineEmits<{ retry: [] }>()
</script>
<style scoped>
.workspace-failed { display: flex; align-items: flex-start; gap: var(--sp-3); margin: 0 var(--page-inset, 16px) var(--sp-2); padding: var(--sp-2) var(--sp-3); border: 1px solid var(--danger); border-radius: var(--radius-sm); background: var(--danger-soft); color: var(--danger-hover); }
.workspace-failed-body { display: flex; flex-direction: column; gap: 2px; flex: 1; min-width: 0; }
.workspace-failed-title { font-size: var(--fs-sm); }
.workspace-failed-error { font-size: var(--fs-sm); white-space: pre-wrap; overflow-wrap: anywhere; }
.workspace-failed-hint { font-size: var(--fs-xs); color: var(--text-muted); }
</style>
