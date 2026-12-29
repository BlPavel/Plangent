<template>
  <AppSettingsLayout>
    <template #nav><AppNavTree :model-value="page" :items="nav" :label="isProject ? 'Настройки проекта' : 'Настройки группы'" @update:model-value="page = $event as Page" /></template>
    <template #header><AppPageHeader :parent="header.parent" :title="header.title" :description="description" /></template>

    <div class="page-body">
      <template v-if="page === 'general'">
        <ProjectGeneralSettings :project="project" section="general" />
        <section class="danger-zone">
          <h3>Удаление</h3>
          <p class="hint">{{ isProject ? 'Задачи, чаты и настройки проекта удаляются безвозвратно. Папка на диске не меняется.' : 'Можно удалить только группу — её проекты останутся без группы — или вместе с проектами.' }}</p>
          <AppButton class="danger-action" variant="danger-ghost" size="sm" @click="emit('delete')">{{ isProject ? 'Удалить проект' : 'Удалить группу' }}</AppButton>
        </section>
      </template>
      <ProjectGeneralSettings v-else-if="page === 'hosting'" :project="project" section="hosting" />
      <ProjectGitPanel v-else-if="page === 'git-agents'" :project-id="project.id" section="agent" />
      <ProjectGitPanel v-else-if="page === 'review-agent'" :project-id="project.id" section="review-agent" />
      <ProjectGitPanel v-else-if="page === 'workspace-files' || page === 'workspace-setup' || page === 'branches'" :key="page" :project-id="project.id" :section="page" />
      <template v-else-if="page === 'mr'">
        <ProjectGitPanel :project-id="project.id" section="mr" />
        <CodeFixerInstructionEditor scope="project" :type="LIBRARY_SECTIONS.project.mr.types[0]" :project-id="project.id" />
      </template>
      <CodeFixerInstructionEditor v-else-if="page === 'mr-reply'" scope="project" :type="LIBRARY_SECTIONS.project['mr-reply'].types[0]" :project-id="project.id" />
      <template v-else-if="page === 'queue'">
        <ProjectGitPanel :project-id="project.id" section="queue" />
        <h3 class="queue-section-title">Инструкция оркестратора очереди</h3>
        <CodeFixerInstructionEditor scope="project" :type="LIBRARY_SECTIONS.project['queue-orchestrator'].types[0]" :project-id="project.id" />
      </template>
      <SkillsManager v-else-if="page === 'items'" class="skills" scope="project" :project-id="project.id">
        <template #settings="{ type }">
          <ProjectGitPanel v-if="isProject && type === 'review-skill'" :project-id="project.id" section="review-skills" />
        </template>
      </SkillsManager>
      <PlanTemplateEditor v-else-if="templateType" :key="page" scope="project" :type="templateType" :project-id="project.id" />
      <template v-else-if="reviewType">
        <ProjectGitPanel v-if="preparationPage" :key="'prep-' + page" :project-id="project.id" :section="preparationPage" />
        <CodeFixerInstructionEditor :key="page" scope="project" :type="reviewType" :project-id="project.id" />
      </template>
      <InstructionGuideEditor v-else-if="page === 'guide'" scope="project" :project-id="project.id" />
      <CodeFixerInstructionEditor v-else-if="page === 'fixer'" scope="project" :project-id="project.id" />
      <template v-else-if="page === 'commits'">
        <CommitSettings :project-id="project.id" />
        <CodeFixerInstructionEditor scope="project" :type="LIBRARY_SECTIONS.project.commits.types[0]" :project-id="project.id" />
      </template>
      <GroupRepoLinksSettings v-else-if="page === 'repo-links' && isGroup" :project="project" />
      <FeedbackSettingsSection v-else-if="page === 'feedback'" :scope="isProject ? 'project' : 'group'" :scope-id="project.id" />
      <RestrictionsManager v-else-if="page === 'restrictions'" ref="restrictions" :key="project.id" :scope="isProject ? 'project' : 'group'" :target-id="project.id" />
    </div>

    <template v-if="agentOpen && (libraryPage || page === 'restrictions')" #panel>
      <RestrictionsAgentPanel
        v-if="page === 'restrictions'" :key="project.id" :project-id="project.id"
        :default-agent-id="projectsStore.agentFor(project)" :request="agentRequest"
        @applied="restrictions?.reload()" @close="agentOpen = false"
      />
      <LibrarianPanel v-else :key="agentSection" :section="agentSection" :project-id="project.id" :default-agent-id="projectsStore.agentFor(project)" :request="agentRequest" @close="agentOpen = false" />
    </template>
  </AppSettingsLayout>
</template>

<script lang="ts">
export type ProjectSettingsPage = 'general' | 'git-agents' | 'review-agent' | 'feedback' | 'queue' | 'workspace-files' | 'workspace-setup' | 'hosting' | 'branches' | 'mr' | 'mr-reply' | 'repo-links' | 'items' | 'guide' | 'fixer' | 'commits' | 'restrictions' | 'plan-template' | 'architecture-template' | 'qa-template' | 'mr-review' | 'plan-review' | 'architecture-review' | 'qa-review'
</script>

<script setup lang="ts">
import { computed, provide, ref, watch } from 'vue'
import type { Project } from '@contracts'
import { AppButton, AppNavTree, AppPageHeader, AppSettingsLayout, navTreePage, type NavTreeItem } from '@shared/ui'
import { CodeFixerInstructionEditor, CommitSettings, InstructionGuideEditor, LibrarianPanel, PlanTemplateEditor, SkillsManager, libraryAgentKey, pageTitledKey } from '@features/library'
import { RestrictionsAgentPanel, RestrictionsManager } from '@features/settings'
import { FeedbackSettingsSection } from '@features/feedback'
import { librarySection, LIBRARY_SECTIONS } from '../../../../../common/library-registry'
import { useProjectsStore } from '../stores/projects'
import ProjectGeneralSettings from './ProjectGeneralSettings.vue'
import ProjectGitPanel from './ProjectGitPanel.vue'
import GroupRepoLinksSettings from './GroupRepoLinksSettings.vue'

type Page = ProjectSettingsPage
/** The settings of a project or group, laid out like the global settings; `requested` opens a page from outside (the Ревью tab asks for its skills). */
const props = defineProps<{ project: Project; requested?: { page: Page; at: number } | null }>()
const emit = defineEmits<{ delete: [] }>()
const projectsStore = useProjectsStore()

const isProject = computed(() => props.project.kind === 'project')
const isGroup = computed(() => props.project.kind === 'group')
const page = ref<Page>('general')
watch(() => props.requested?.at, () => { if (props.requested) page.value = props.requested.page }, { immediate: true })

const nav = computed<NavTreeItem[]>(() => [
  { id: 'general', label: 'Основное', page: 'general' },
  {
    id: 'workspace', label: 'Рабочее место',
    children: [{ page: 'workspace-files', label: 'Файлы' }, { page: 'workspace-setup', label: 'Подготовка' }],
  },
  { id: 'restrictions', label: 'Ограничения', page: 'restrictions' },
  {
    id: 'git', label: 'Git',
    children: [
      { page: 'git-agents', label: 'Агенты' },
      ...(isProject.value ? [{ page: 'hosting', label: 'Хостинг кода' }] : []),
      { page: 'branches', label: 'Ветки' },
      { page: 'mr', label: 'Merge request' },
      { page: 'mr-reply', label: LIBRARY_SECTIONS.project['mr-reply'].title },
      { page: 'commits', label: 'Коммиты' },
      ...(isGroup.value ? [{ page: 'repo-links', label: 'Связки репозиториев' }] : []),
    ],
  },
  {
    id: 'instructions', label: 'Инструкции',
    // Named like the same pages of the global settings.
    children: (['items', 'guide', 'fixer'] as const).map(id => ({ page: id, label: id === 'guide' ? LIBRARY_SECTIONS.global['instruction-guide'].title : LIBRARY_SECTIONS.project[id].title })),
  },
  {
    id: 'templates', label: 'Шаблоны',
    children: [{ page: 'plan-template', label: 'План' }, { page: 'architecture-template', label: 'Архитектура' }, { page: 'qa-template', label: 'QA' }],
  },
  {
    id: 'review', label: 'Ревью',
    children: [{ page: 'review-agent', label: 'Агенты' }, { page: 'mr-review', label: LIBRARY_SECTIONS.project['mr-review'].title }, { page: 'plan-review', label: 'План' }, { page: 'architecture-review', label: 'Архитектура' }, { page: 'qa-review', label: 'QA' }],
  },
  { id: 'feedback', label: 'Замечания', page: 'feedback' },
  { id: 'queue', label: 'Очередь', page: 'queue' },
])
const header = computed(() => navTreePage(nav.value, page.value))
// The templates and the review instructions are texts: the nearest level applies, like in the global settings.
const templateType = computed(() => (['plan-template', 'architecture-template', 'qa-template'] as const).find(id => id === page.value))
const reviewPage = computed(() => (['mr-review', 'plan-review', 'architecture-review', 'qa-review'] as const).find(id => id === page.value))
const reviewType = computed(() => reviewPage.value && LIBRARY_SECTIONS.project[reviewPage.value].types[0])
const preparationPage = computed(() => (['plan-review', 'architecture-review', 'qa-review'] as const).find(id => id === page.value))
// A project inherits from its group, the group from the global settings; a value set here overrides them.
const inherits = computed(() => isProject.value && props.project.group_id
  ? 'Что не задано здесь, берётся из настроек группы, затем из глобальных; заданное здесь их переопределяет.'
  : 'Что не задано здесь, берётся из глобальных настроек; заданное здесь их переопределяет.')
const description = computed(() => ({
  'git-agents': inherits.value,
  'review-agent': inherits.value,
  'queue': 'Агент для выполнения шагов, оркестратор очереди и его инструкция. ' + inherits.value,
  feedback: 'Сбор замечаний, модели разбора и анализа и пороги сравнения циклов. ' + inherits.value,
  'workspace-files': `Для каждой работы Plangent создаёт отдельную рабочую копию проекта (git worktree) на своей ветке, поэтому параллельные работы не мешают друг другу. В неё попадает только закоммиченное: файлы вне git нужно скопировать. ${inherits.value}`,
  'workspace-setup': `Рабочая копия создаётся без зависимостей и сборки: их готовит эта команда. ${inherits.value}`,
  branches: inherits.value,
  mr: inherits.value,
  commits: inherits.value,
  'repo-links': 'Направленные связки репозиториев группы: передача файлов и окружения от upstream к target при выполнении мультизадачи.',
  restrictions: isProject.value
    ? 'Правила проекта действуют вместе с глобальными правилами и правилами группы. Унаследованные правила можно исключить или изменить для этого проекта.'
    : 'Правила группы дополняют глобальные и действуют во всех её проектах.',
  guide: inherits.value,
  fixer: inherits.value,
  'plan-template': inherits.value,
  'architecture-template': inherits.value,
  'qa-template': inherits.value,
  'mr-review': inherits.value,
  'plan-review': inherits.value,
  'architecture-review': inherits.value,
  'qa-review': inherits.value,
} as Partial<Record<Page, string>>)[page.value])

// «Написать с агентом» in the lists and editors: the librarian chat of this page opens beside it.
// The queue page contains the orchestrator instruction, so its chats stay bound to the library section.
const librarySectionId = computed(() => page.value === 'queue' ? 'queue-orchestrator' : page.value)
const libraryPage = computed(() => !!librarySection('project', librarySectionId.value))
const agentOpen = ref(false)
const restrictions = ref<InstanceType<typeof RestrictionsManager> | null>(null)
const agentRequest = ref<{ text: string; at: number } | null>(null)
const agentTarget = ref<string>()
const agentSection = computed(() => agentTarget.value ?? librarySectionId.value)
watch(page, () => { agentRequest.value = null; agentTarget.value = undefined })
provide(libraryAgentKey, { open: (text, section) => { agentTarget.value = section; agentRequest.value = text ? { text, at: Date.now() } : null; agentOpen.value = true } })
// Every editor below sits under the page header, so they skip their own title.
provide(pageTitledKey, true)
</script>

<style scoped>
.page-body { flex: 1; min-height: 0; overflow-y: auto; padding: var(--sp-4) var(--sp-6) var(--sp-5); display: flex; flex-direction: column; gap: var(--sp-4); }
.skills { flex: 1; min-height: 0; height: auto; }
.danger-zone { display: flex; flex-direction: column; gap: var(--sp-2); max-width: 720px; padding-top: var(--sp-4); border-top: 1px solid var(--border); }
.danger-zone h3 { font-size: var(--fs-xs); font-weight: var(--fw-semibold); text-transform: uppercase; letter-spacing: 0.05em; color: var(--text-muted); }
.danger-action { align-self: flex-start; }
.hint { font-size: var(--fs-sm); color: var(--text-muted); }
.queue-section-title { margin: 8px 0 0; font-size: var(--fs-xs); font-weight: 600; text-transform: uppercase; letter-spacing: 0.05em; color: var(--text-muted); }
</style>
