<template>
  <section class="global-git">
    <template v-if="section === 'review'">
      <GitAgentFields kind="review" :model-value="own" :inherited="{}" fallback="Агент по умолчанию проекта" @update:model-value="change" />
      <GitAgentFields kind="fixer" :model-value="own" :inherited="{}" fallback="Как агент для ревью" @update:model-value="change" />
      <GitSettingsFields section="review" :model-value="own" :inherited="{}" @update:model-value="change" />
      <CodeReviewAutoFixFields :model-value="own" :inherited="{}" @update:model-value="change" />
    </template>
    <template v-else-if="prepTarget">
      <PreparationReviewBehaviorFields :target="prepTarget" :model-value="own" :inherited="{}" @update:model-value="change" />
    </template>
    <template v-else-if="section === 'queue'">
      <h3 class="settings-section">Выполнение шагов</h3>
      <GitAgentFields kind="queue" :model-value="own" :inherited="{}" fallback="Агент по умолчанию проекта" @update:model-value="change" />
      <h3 class="settings-section">Оркестратор очереди</h3>
      <GitAgentFields kind="orchestrator" :model-value="own" :inherited="{}" fallback="Агент по умолчанию проекта" @update:model-value="change" />
    </template>
    <template v-else>
      <GitAgentFields :model-value="own" :inherited="{}" fallback="Агент по умолчанию проекта" @update:model-value="change" />
      <GitAgentFields kind="conflict" :model-value="own" :inherited="{}" fallback="Как агент для коммитов" @update:model-value="change" />
      <ConflictBehaviorFields :model-value="own" :inherited="{}" @update:model-value="change" />
    </template>
    <SaveStatus :state="state" />
  </section>
</template>

<script setup lang="ts">
import { projectsEndpoints } from '@features/projects'

import { ref, computed, onBeforeUnmount } from 'vue'
import type { ProjectGitSettings } from '@contracts'
import { useAppStore } from '@core/stores/app'
import SaveStatus, { type SaveState } from '@shared/ui/SaveStatus.vue'
import { errorText } from '@shared/utils/errorText'
import { CodeReviewAutoFixFields, ConflictBehaviorFields, GitAgentFields, GitSettingsFields, PreparationReviewBehaviorFields } from '@features/projects'
import { onSettingsChanged } from '../events'

type Section = 'git' | 'review' | 'queue' | 'plan-review' | 'architecture-review' | 'qa-review'
const PREP_TARGETS: Partial<Record<Section, 'plan' | 'architecture' | 'qa'>> = {
  'plan-review': 'plan',
  'architecture-review': 'architecture',
  'qa-review': 'qa',
}
/** The app-wide agents and review defaults kept in the git settings: every project and group without its own choice uses them. `section` picks the git agents, the review and fixer agents, the queue settings or the preparation review behavior. Saves on change. */
const props = defineProps<{ section: Section }>()
const prepTarget = computed(() => PREP_TARGETS[props.section])
const app = useAppStore()
const own = ref<ProjectGitSettings>({}), state = ref<SaveState>('idle')
async function load() {
  try { own.value = (await projectsEndpoints.getProjectsGitDefaults({ params: {  } })).own }
  catch (cause) { app.toast(errorText(cause), 'error') }
}
void load()
async function change(value: ProjectGitSettings) {
  own.value = value; state.value = 'saving'
  try { own.value = (await projectsEndpoints.putProjectsGitDefaults({ params: {  }, body: value })).own; state.value = 'saved' }
  catch (cause) { state.value = 'idle'; app.toast(errorText(cause), 'error') }
}
const stopSettings = onSettingsChanged(event => {
  if (event.scope !== 'global' || event.targetId != null) return
  if (!event.areas.some(area => area === 'git_settings' || area === 'roles' || area === 'queue')) return
  if (state.value === 'saving') return
  void load()
})
onBeforeUnmount(stopSettings)
</script>

<style scoped>
.global-git { display: flex; flex-direction: column; gap: 4px; max-width: 720px; }
.settings-section { margin: 12px 0 0; font-size: var(--fs-xs); font-weight: 600; text-transform: uppercase; letter-spacing: 0.05em; color: var(--text-muted); }
.settings-section:first-child { margin-top: 0; }
</style>
