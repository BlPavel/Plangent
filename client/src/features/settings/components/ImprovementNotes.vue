<template>
  <div class="notes">
    <div class="notes-row">
      <p class="hint">Что поправить в Plangent в будущем — по пунктам, в свободной форме. Сохраняется автоматически.</p>
      <span class="status" :class="status">{{ statusLabel }}</span>
    </div>
    <AppTextarea block mono fill
      v-model="content"
      spellcheck="false"
      :disabled="loading"
      placeholder="- Что поменять и почему&#10;- …"
      @input="scheduleSave"
      @blur="flush"
    />
  </div>
</template>

<script setup lang="ts">
import AppTextarea from '@shared/ui/AppTextarea.vue'
import { settingsEndpoints } from '../api'

import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { onSettingsChanged } from '../events'

const KEY = 'improvement-notes'

const content = ref('')
const savedContent = ref('')
const loading = ref(true)
const status = ref<'saved' | 'dirty' | 'saving' | 'error'>('saved')
let timer: ReturnType<typeof setTimeout> | null = null

const statusLabel = computed(() => ({
  saved: 'Сохранено', dirty: 'Есть изменения…', saving: 'Сохранение…', error: 'Не удалось сохранить — повторю при следующей правке',
})[status.value])

function scheduleSave() {
  status.value = 'dirty'
  if (timer) clearTimeout(timer)
  timer = setTimeout(flush, 700)
}

async function flush() {
  if (timer) { clearTimeout(timer); timer = null }
  if (loading.value || content.value === savedContent.value) return
  const value = content.value
  status.value = 'saving'
  try {
    await settingsEndpoints.putSettingsByKey({ params: { key: KEY }, body: { value } })
    savedContent.value = value
    status.value = content.value === value ? 'saved' : 'dirty'
  } catch {
    status.value = 'error'
  }
}

// Last-chance save when the window closes mid-debounce.
function onBeforeUnload() {
  if (content.value === savedContent.value) return
  void settingsEndpoints.putSettingsByKey({ params: { key: KEY }, body: { value: content.value }, keepalive: true }).catch(() => {})
}

function isSaving(): boolean {
  return status.value === 'saving'
}

async function load() {
  if (content.value !== savedContent.value || isSaving()) return
  try {
    const r = await settingsEndpoints.getSettingsByKey({ params: { key: KEY } })
    if (content.value !== savedContent.value || isSaving()) return
    content.value = savedContent.value = r.value
    status.value = 'saved'
  } catch {
    status.value = 'error'
  } finally {
    loading.value = false
  }
}

const stopSettings = onSettingsChanged(event => {
  if (!event.areas.includes('app_settings')) return
  if (event.scope !== 'global' || event.targetId != null) return
  if (status.value === 'dirty' || status.value === 'saving') return
  void load()
})

onMounted(() => {
  window.addEventListener('beforeunload', onBeforeUnload)
  void load()
})

onBeforeUnmount(() => {
  stopSettings()
  window.removeEventListener('beforeunload', onBeforeUnload)
  void flush()
})
</script>

<style scoped>
.notes { display: flex; flex-direction: column; gap: 10px; flex: 1; min-height: 0; }
.notes-row { display: flex; align-items: baseline; justify-content: space-between; gap: 16px; }
.hint { font-size: var(--fs-sm); color: var(--text-muted); margin: 0; }
.status { font-size: var(--fs-sm); color: var(--text-muted); flex-shrink: 0; }
.status.error { color: var(--danger-hover); }
</style>
