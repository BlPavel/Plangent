<template>
  <form class="slots" @submit.prevent="save">
    <template v-if="autoLimit !== null">
      <AppRadioGroup
        v-model="mode"
        label="Лимит одновременных тяжёлых команд"
        :options="modeOptions"
        :disabled="saving"
        @update:model-value="saveError = false"
      />
      <FormField v-if="mode === 'manual'" label="Одновременных тяжёлых команд" :hint="invalid ? 'Введите целое число от 1 до 999' : undefined" v-slot="{ id }">
        <AppInput
          :id="id"
          v-model="value"
          inputmode="numeric"
          :disabled="saving"
          :invalid="invalid"
          @update:model-value="saveError = false"
        />
      </FormField>
      <div class="row">
        <AppButton variant="primary" size="sm" type="submit" :disabled="!canSave">Сохранить</AppButton>
        <span class="status" :class="{ error: saveError }" role="status">{{ statusLabel }}</span>
      </div>
    </template>
    <div v-else class="row">
      <span class="status" :class="{ error: loadError }" role="status">{{ loadError ? 'Не удалось загрузить настройки' : 'Загрузка…' }}</span>
      <AppButton v-if="loadError" size="sm" @click="load">Повторить</AppButton>
    </div>
  </form>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import AppButton from '@shared/ui/AppButton.vue'
import AppInput from '@shared/ui/AppInput.vue'
import AppRadioGroup from '@shared/ui/AppRadioGroup.vue'
import FormField from '@shared/ui/FormField.vue'
import { settingsEndpoints } from '../api'
import { onSettingsChanged } from '../events'

const KEY = 'command_slots'
const autoLimit = ref<number | null>(null)
const mode = ref('auto')
const value = ref('')
const savedValue = ref('')
const saving = ref(false)
const saveError = ref(false)
const loadError = ref(false)

const modeOptions = computed(() => [
  { value: 'auto', label: `Авто (${autoLimit.value})` },
  { value: 'manual', label: 'Вручную' },
])
const nextValue = computed(() => mode.value === 'auto' ? '' : value.value.trim())
const invalid = computed(() => mode.value === 'manual' && !/^[1-9]\d{0,2}$/.test(nextValue.value))
const dirty = computed(() => nextValue.value !== savedValue.value)
const canSave = computed(() => autoLimit.value !== null && dirty.value && !invalid.value && !saving.value)
const statusLabel = computed(() => {
  if (saving.value) return 'Сохранение…'
  if (saveError.value) return 'Не удалось сохранить'
  return dirty.value ? 'Есть изменения' : 'Сохранено'
})

async function load() {
  if (dirty.value) return
  loadError.value = false
  try {
    const setting = await settingsEndpoints.getSettingsByKey({ params: { key: KEY } })
    if (dirty.value) return
    if (setting.autoLimit === undefined) throw new Error('Missing automatic command slot limit')
    const slots = Math.floor(Number(setting.value))
    savedValue.value = Number.isFinite(slots) && slots > 0 ? String(slots) : ''
    mode.value = savedValue.value ? 'manual' : 'auto'
    value.value = savedValue.value || String(setting.autoLimit)
    autoLimit.value = setting.autoLimit
  } catch {
    if (!dirty.value) loadError.value = true
  }
}

async function save() {
  if (!canSave.value) return
  const submittedValue = nextValue.value
  saving.value = true
  saveError.value = false
  try {
    await settingsEndpoints.putSettingsByKey({ params: { key: KEY }, body: { value: submittedValue } })
    savedValue.value = submittedValue
  } catch {
    saveError.value = true
  } finally {
    saving.value = false
  }
}

const stopSettings = onSettingsChanged(event => {
  if (!event.areas.includes('app_settings')) return
  if (event.scope !== 'global' || event.targetId != null) return
  if (dirty.value || saving.value) return
  void load()
})
onMounted(load)
onBeforeUnmount(stopSettings)
</script>

<style scoped>
.slots { display: flex; flex-direction: column; gap: var(--sp-3); max-width: 520px; }
.row { display: flex; align-items: center; gap: var(--sp-3); }
.status { font-size: var(--fs-sm); color: var(--text-muted); }
.status.error { color: var(--danger-hover); }
</style>
