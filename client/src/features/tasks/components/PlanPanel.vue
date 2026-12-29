<template>
  <div class="plan-tab" :class="{ 'with-review': !planBlank && reviewShown }">
    <div ref="planMain" class="plan-main">
      <!-- Planning with an agent: plan on the left, chat on the right, header always visible -->
      <template v-if="!readonly && planningOpen">
        <header class="planning-bar">
          <div class="planning-status" :class="{ live: planningLive }">
            <span class="planning-dot" />
            {{ planningLive ? 'Идёт планирование с агентом' : 'Планирование с агентом' }}
          </div>
          <span v-if="plan?.steps.length" class="planning-meta">{{ plan.steps.length }} {{ stepsWord(plan.steps.length) }}</span>
          <div class="planning-actions">
            <AppButton variant="ghost" size="sm" title="Вернуться к плану. Чаты сохранятся" @click="$emit('closePlanning')">Закрыть</AppButton>
          </div>
        </header>

        <SplitPane storage-key="plangent.planningShare">
          <template #start>
            <section ref="planningPane" class="plan-pane">
              <MessageMarkdown v-if="planText" class="plan-doc" :text="planText" />
              <div v-else class="plan-waiting">
                {{ planningLive ? 'Ожидаем план от агента…' : 'План появится здесь, когда агент его составит' }}
              </div>
            </section>
          </template>
          <template #end>
            <TaskChats
              :workspace-id="workspaceId"
              class="chat-pane"
              label="План"
              :chats="planningChats"
              :selected="selectedPlanningChat"
              :initials="initials"
              @select="$emit('selectPlanningChat', $event)"
              @remove="(id, name) => $emit('removePlanningChat', id, name)"
            >
              <template #new>
                <div class="author-launch">
                  <NewChatPanel interview :draft-key="`task:${taskId}:plan-chat`"
                    :project-id="projectId"
                    :workspace-id="workspaceId"
                    :default-agent-id="defaultAgentId"
                    title="Планирование"
                    :text="plan ? 'Скажите, что изменить в плане. Агент изучит код и обновит план — в проекте он ничего не меняет.' : 'Опишите задачу — агент изучит код и составит план. В проекте он ничего не меняет, план появится слева.'"
                    :placeholder="plan ? 'Что изменить в плане…' : 'Опишите задачу…  @ — файл'"
                    fixed-policy="read-only"
                    :initial-text="plan ? '' : 'Составь план реализации задачи'"
                    :busy="planningLaunching"
                    :error="planningError"
                    @start="startPlanning"
                  />
                  <section class="prep-auto-review" data-prep-auto-review>
                    <AppSwitch v-model="autoReview.enabled" :disabled="planningLaunching">Авторевью после сохранения</AppSwitch>
                    <div class="prep-auto-review-fields">
                      <div class="prep-auto-review-field">
                        <span class="prep-auto-review-label">Ревьюер</span>
                        <AppSelect
                          :model-value="autoReview.agent_id" :options="autoReviewAgentOptions" :disabled="planningLaunching"
                          placeholder="Агент из настроек" label="Агент-ревьюер" heading="Ревьюер" block size="sm"
                          @update:model-value="setAutoReviewAgent"
                        />
                      </div>
                      <div v-if="autoReviewSkills.length" class="prep-auto-review-field">
                        <span class="prep-auto-review-label">Скилл ревью</span>
                        <AppSelect
                          :model-value="autoReview.skill_id" :options="autoReviewSkillOptions" :disabled="planningLaunching"
                          label="Скилл ревью" heading="Скилл ревью" block size="sm"
                          @update:model-value="autoReview.skill_id = $event"
                        />
                      </div>
                      <div class="prep-auto-review-field">
                        <AppSwitch v-model="autoReview.auto_fix" :disabled="planningLaunching">Автоисправление замечаний</AppSwitch>
                      </div>
                      <div class="prep-auto-review-field">
                        <span class="prep-auto-review-label">Получатель исправлений</span>
                        <AppSegmented :model-value="autoReview.target" :options="autoFixTargetOptions" label="Получатель исправлений" @update:model-value="autoReview.target = $event === 'new' ? 'new' : 'author'" />
                      </div>
                    </div>
                  </section>
                </div>
              </template>
            </TaskChats>
          </template>
        </SplitPane>
      </template>

      <!-- Empty state — no plan yet -->
      <StageEmpty v-else-if="planBlank && (!editingPlan || readonly)" title="Плана пока нет">
        <p>Шаги, которые агенты выполнят по очереди. Каждый шаг может ссылаться на анализ, архитектуру и критерии QA.</p>
        <p>{{ readonly ? 'По задаче не было плана.' : 'Без плана выполнение не начнётся.' }}</p>
        <template v-if="!readonly" #actions>
          <AppButton variant="primary" size="sm" @click="$emit('openPlanning')">▸ Составить план с агентом</AppButton>
          <AppButton variant="ghost" size="sm" @click="$emit('startManualEdit')">Написать вручную</AppButton>
        </template>
      </StageEmpty>

      <!-- Plan editor (manual) -->
      <template v-else-if="editingPlan && !readonly">
        <header class="planning-bar">
          <div class="planning-status">Правка вручную</div>
          <div class="planning-actions">
            <AppButton variant="subtle" size="sm" icon :pressed="previewOpen" :title="previewLabel" :aria-label="previewLabel" @click="previewOpen = !previewOpen">
              <UIIconEye />
            </AppButton>
            <AppButton variant="ghost" size="sm" :disabled="savingPlan" title="Сохранить изменения и закрыть редактор" @click="$emit('closeEditor')">{{ savingPlan ? 'Сохранение…' : 'Закрыть' }}</AppButton>
          </div>
        </header>
        <StaleDraftNote v-if="staleDraft" class="plan-stale" @reload="$emit('reloadDraft')" />
        <SplitPane storage-key="plangent.plan.editShare" :show-end="previewOpen">
          <template #start>
            <section ref="editPane" class="plan-edit-pane">
              <AppTextarea
                :model-value="planContent"
                @update:model-value="$emit('update:planContent', $event)"
                mono block class="plan-editor" :disabled="savingPlan" aria-label="Текст плана" spellcheck="false"
                placeholder="---&#10;plangent: 1&#10;key: KEY&#10;title: Title&#10;status: open&#10;---&#10;&#10;- [ ] (p1) Step 1&#10;- [ ] (p2) Step 2"
              />
              <div class="plan-editor-helper">
                <span><code>[ ]</code> в начале строки = шаг очереди. Удалишь скобки - шаг пропадёт.</span>
              </div>
            </section>
          </template>
          <template #end>
            <section class="plan-pane">
              <MessageMarkdown v-if="editedText" class="plan-doc" :text="editedText" :smooth="false" />
              <p v-else class="plan-waiting">Предпросмотр появится, когда вы начнёте писать.</p>
            </section>
          </template>
        </SplitPane>
      </template>

      <!-- Plan view -->
      <div v-else class="plan-tab-content">
        <div class="plan-panel-header">
          <div class="progress-line">
            <span>{{ doneCount }}/{{ plan!.steps.length }} шагов</span>
            <div class="progress-bar">
              <div class="progress-fill" :style="{ width: progressPct + '%' }" />
            </div>
          </div>
          <div class="plan-header-actions">
            <AppButton v-if="!readonly" variant="blue" size="sm" @click="$emit('openPlanning')">▸ Изменить план с агентом</AppButton>
            <AppButton variant="ghost" size="sm" :pressed="reviewOpen" title="Показать или скрыть ревью утверждённого плана справа: агент проверит план, замечания разбираете вы" @click="reviewOpen = !reviewOpen">Ревью плана{{ attention ? ` (${attention})` : '' }}</AppButton>
            <AppButton v-if="!readonly" variant="subtle" size="sm" @click="$emit('togglePlanEdit')">Редактировать вручную</AppButton>
          </div>
        </div>
        <div ref="stepScroll" class="steps plan-step-scroll">
          <div v-for="s in plan!.steps" :key="s.id ?? s.index" class="step" :data-step-id="s.id" :class="{ done: s.done, highlighted: !!s.id && highlighted.includes(s.id) }">
            <span class="step-check readonly" :class="{ done: s.done }">{{ s.done ? '✓' : '' }}</span>
            <span class="step-id" v-if="s.id">{{ s.id }}</span>
            <span class="step-text"><AnalysisLinks :text="s.text" /></span>
            <AppButton v-if="s.id && remarkCounts[s.id]" variant="subtle" size="xs" :aria-label="`Замечания к ${s.id}: ${remarkCounts[s.id]}`" :title="`Открытых замечаний ревью плана: ${remarkCounts[s.id]}`" @click="focusStepCard(s.id)">⚠{{ remarkCounts[s.id] }}</AppButton>
            <AppBadge v-if="s.parallelGroup" >параллельно: {{ s.parallelGroup }}</AppBadge>
          </div>
        </div>
      </div>
    </div>
    <PlanReviewPanel v-if="!planBlank" v-show="reviewShown" ref="reviewPanel" :project-id="projectId" :workspace-id="workspaceId" :task-id="taskId" :default-agent-id="defaultAgentId" :locked="queueFrozen" :readonly="!!readonly" @highlight="highlightSteps" @counts="remarkCounts = $event" @attention="attention = $event; $emit('reviewAttention', $event)" @close="reviewOpen = false" @open-planner="openPlannerChat" />
  </div>
</template>
<script setup lang="ts">
import AppBadge from '@shared/ui/AppBadge.vue'
import StaleDraftNote from '@shared/ui/StaleDraftNote.vue'
import { computed, nextTick, reactive, ref, watch } from 'vue'
import { useScrollTransfer } from '../composables/useScrollTransfer'
import PlanReviewPanel from './plan-review/PlanReviewPanel.vue'
import AnalysisLinks from './AnalysisLinks.vue'
import TaskChats from './TaskChats.vue'
import StageEmpty from './StageEmpty.vue'
import { NewChatPanel, MessageMarkdown, useComposerReveal, type NewChatRequest, type ContentBlock } from '@features/agent-chat'
import { useAgentsStore } from '@features/agents'
import { projectsEndpoints } from '@features/projects'
import AppButton from '@shared/ui/AppButton.vue'
import AppSegmented from '@shared/ui/AppSegmented.vue'
import AppSelect from '@shared/ui/AppSelect.vue'
import AppSwitch from '@shared/ui/AppSwitch.vue'
import AppTextarea from '@shared/ui/AppTextarea.vue'
import SplitPane from '@shared/ui/SplitPane.vue'
import { IconEye as UIIconEye } from '@shared/ui/icons'
import type { Plan, PreparationAutoReviewConfig, ProjectGitSettings } from '@contracts'
import { planReviewApi } from '../plan-review/api'

const props = defineProps<{
  readonly?: boolean
  plan: Plan | null
  projectId: string
  workspaceId?: string | null
  taskId: string
  queueFrozen: boolean
  defaultAgentId?: string | null
  staleDraft?: boolean
  planningOpen: boolean
  /** A planning chat is starting or thinking right now. */
  planningLive: boolean
  planningChats: { id: string; title: string }[]
  selectedPlanningChat: string | null
  initials: Record<string, ContentBlock[]>
  planningLaunching: boolean
  planningError: string
  editingPlan: boolean
  savingPlan?: boolean
  planContent: string
  doneCount: number
  progressPct: number
}>()
const emit = defineEmits<{
  reloadDraft: []
  reviewAttention: [count: number]
  openPlanning: []
  closePlanning: []
  selectPlanningChat: [id: string | null]
  removePlanningChat: [id: string, name: string]
  launchPlanning: [request: NewChatRequest & { auto_review?: PreparationAutoReviewConfig }]
  startManualEdit: []
  togglePlanEdit: []
  closeEditor: []
  'update:planContent': [v: string]
}>()

const remarkCounts = ref<Record<string, number>>({})
// The preview is opt-in: manual editing opens as a plain Markdown editor first.
const previewOpen = ref(false)
const previewLabel = computed(() => previewOpen.value ? 'Скрыть предпросмотр' : 'Показать предпросмотр')
// The review panel is opened on demand; the number on its button is the cards that wait for the developer.
const reviewOpen = ref(false), attention = ref(0)
// Review applies to the approved plan only: while the plan is being worked on with an agent, the panel stays hidden.
const reviewShown = computed(() => reviewOpen.value && !(props.planningOpen && !props.readonly))
function focusStepCard(id: string) { if (props.planningOpen) return; reviewOpen.value = true; void nextTick(() => reviewPanel.value?.focusStep(id)) }
// A card sent to a planner links to that planner's chat, in the planning view.
function openPlannerChat(id: string) { emit('openPlanning'); emit('selectPlanningChat', id) }
const highlighted = ref<string[]>([])
const planMain = ref<HTMLElement>()
const planningPane = ref<HTMLElement>()
const editPane = ref<HTMLElement>()
const stepScroll = ref<HTMLElement>()
watch(() => props.editingPlan, open => { if (!open) previewOpen.value = false })
watch(() => props.taskId, () => { previewOpen.value = false })
// «В чат» while the plan is shown alone: open the planning chat (its new message field when no conversation exists).
useComposerReveal(planMain, () => props, () => { if (!props.readonly && !props.planningOpen) emit('openPlanning') })
const reviewPanel = ref<InstanceType<typeof PlanReviewPanel>>()
function highlightSteps(ids: string[]) {
  highlighted.value = ids
  void nextTick(() => planMain.value?.querySelector<HTMLElement>('[data-step-id="' + ids[0] + '"]')?.scrollIntoView({ block: 'nearest', behavior: 'smooth' }))
}
// The plan file as a readable document: no frontmatter or Plangent's hint comment, steps as check marks.
const readable = (content: string) => content
  .replace(/^---\r?\n[\s\S]*?\r?\n---\r?\n?/, '')
  .replace(/<!--[\s\S]*?-->\r?\n?/g, '')
  .replace(/^(\s*)-\s*\[([ x])\]\s+(?:\((p\d+)\)\s+)?/gim, (_m, indent: string, mark: string, id?: string) =>
    `${indent}- ${mark === ' ' ? '☐' : '☑'} ${id ? `\`${id}\` ` : ''}`)
  .trim()
// A saved plan with no text is the same as no plan.
const planBlank = computed(() => !props.plan?.content.trim())
// The scrollable plan view swaps its container between the step list, the agent view and the preview.
const paneMode = computed(() => {
  if (!props.readonly && props.planningOpen) return 'planning'
  if (planBlank.value && (!props.editingPlan || props.readonly)) return 'empty'
  if (props.editingPlan && !props.readonly) return 'edit'
  return 'view'
})
useScrollTransfer(() => paneMode.value, mode => mode === 'planning' ? planningPane.value : mode === 'edit' ? editPane.value : mode === 'view' ? stepScroll.value : null)
const planText = computed(() => readable(props.plan?.content ?? ''))
const editedText = computed(() => readable(props.planContent))

// ── Auto-review of the saved plan and one-pass auto-fix, prefilled from the effective settings ──
type PrepTarget = 'plan' | 'architecture' | 'qa'
const AUTO_REVIEW_KEYS: Record<PrepTarget, { auto: keyof ProjectGitSettings; fix: keyof ProjectGitSettings }> = {
  plan: { auto: 'plan_auto_review', fix: 'plan_review_auto_fix' },
  architecture: { auto: 'architecture_auto_review', fix: 'architecture_review_auto_fix' },
  qa: { auto: 'qa_auto_review', fix: 'qa_review_auto_fix' },
}
const agentsStore = useAgentsStore()
const autoReview = reactive({
  enabled: false, agent_id: '', model: '', reasoning_effort: '', skill_id: '',
  auto_fix: false, target: 'author' as 'author' | 'new',
})
const autoReviewSkills = ref<{ id: string; title: string; origin?: string }[]>([])
const autoFixTargetOptions = [
  { value: 'author', label: 'Этот же чат' },
  { value: 'new', label: 'Другой агент' },
]
const originLabels: Record<string, string> = { direct: 'проект', group: 'группа', global: 'везде' }
const autoReviewAgentOptions = computed(() => {
  const list = (agentsStore.agents ?? []).filter(agent => agent.active !== false).map(agent => ({ value: agent.id, label: agent.name }))
  if (autoReview.agent_id && !list.some(option => option.value === autoReview.agent_id)) {
    list.unshift({ value: autoReview.agent_id, label: (agentsStore.agents ?? []).find(agent => agent.id === autoReview.agent_id)?.name ?? autoReview.agent_id })
  }
  return list
})
const autoReviewSkillOptions = computed(() => autoReviewSkills.value.map(skill => ({
  value: skill.id,
  label: skill.origin ? `${skill.title} · ${originLabels[skill.origin] ?? skill.origin}` : skill.title,
})))
const autoReviewPanelVisible = computed(() => !props.readonly && props.planningOpen && !props.selectedPlanningChat)
let autoReviewLoad = 0
let autoReviewLoadedFor = ''
function resetAutoReviewSettings() {
  autoReview.enabled = false
  autoReview.auto_fix = false
  autoReview.target = 'author'
  autoReview.agent_id = ''
  autoReview.model = ''
  autoReview.reasoning_effort = ''
  autoReview.skill_id = ''
  autoReviewSkills.value = []
  autoReviewLoadedFor = ''
}
async function loadAutoReviewSettings() {
  const projectId = props.projectId, taskId = props.taskId, target: PrepTarget = 'plan'
  if (!projectId || !taskId) return
  const key = `${projectId}:${taskId}:${target}`
  if (autoReviewLoadedFor === key) return
  autoReviewLoadedFor = key
  const token = ++autoReviewLoad
  if (!agentsStore.agents?.length && typeof agentsStore.load === 'function') void Promise.resolve(agentsStore.load()).catch(() => {})
  const keys = AUTO_REVIEW_KEYS[target]
  const fallbackId = props.defaultAgentId?.trim() || (agentsStore.agents ?? []).find(agent => agent.active !== false)?.id || ''
  if (!autoReview.agent_id) autoReview.agent_id = fallbackId
  try {
    const response = await projectsEndpoints.gitSettings({ params: { id: projectId } })
    if (token !== autoReviewLoad || props.projectId !== projectId || props.taskId !== taskId) return
    const raw = response && typeof response === 'object' ? response as Record<string, unknown> : {}
    const values = ((raw.values && typeof raw.values === 'object' ? raw.values : raw) ?? {}) as Partial<ProjectGitSettings>
    autoReview.enabled = Boolean(values[keys.auto])
    autoReview.auto_fix = Boolean(values[keys.fix])
    const configuredId = typeof values.review_agent_id === 'string' ? values.review_agent_id.trim() : ''
    autoReview.agent_id = configuredId || fallbackId
    autoReview.model = configuredId && typeof values.review_agent_model === 'string' ? values.review_agent_model : ''
    autoReview.reasoning_effort = configuredId && typeof values.review_agent_effort === 'string' ? values.review_agent_effort : ''
  } catch { /* keep the defaults */ }
  try {
    const skills = await planReviewApi.skills(projectId, taskId, target)
    if (token !== autoReviewLoad || props.projectId !== projectId || props.taskId !== taskId) return
    autoReviewSkills.value = Array.isArray(skills) ? skills : []
    if (!autoReview.skill_id) autoReview.skill_id = autoReviewSkills.value[0]?.id ?? ''
  } catch {
    if (token === autoReviewLoad) autoReviewSkills.value = []
  }
}
watch(() => [props.projectId, props.taskId] as const, () => {
  autoReviewLoad++
  resetAutoReviewSettings()
  if (autoReviewPanelVisible.value) void loadAutoReviewSettings()
}, { immediate: true })
watch(autoReviewPanelVisible, visible => { if (visible) void loadAutoReviewSettings() }, { immediate: true })
function setAutoReviewAgent(id: string) {
  if (id === autoReview.agent_id) return
  autoReview.agent_id = id
  autoReview.model = ''
  autoReview.reasoning_effort = ''
}
function autoReviewConfig(): PreparationAutoReviewConfig {
  return {
    enabled: autoReview.enabled,
    ...(autoReview.agent_id ? { agent_id: autoReview.agent_id } : {}),
    ...(autoReview.model ? { model: autoReview.model } : {}),
    ...(autoReview.reasoning_effort ? { reasoning_effort: autoReview.reasoning_effort } : {}),
    ...(autoReview.skill_id ? { skill_id: autoReview.skill_id } : {}),
    auto_fix: { enabled: autoReview.auto_fix, target: autoReview.target },
  }
}
function startPlanning(request: NewChatRequest) {
  emit('launchPlanning', { ...request, auto_review: autoReviewConfig() })
}

function stepsWord(n: number) {
  const tens = n % 100, ones = n % 10
  return tens >= 11 && tens <= 14 ? 'шагов' : ones === 1 ? 'шаг' : ones >= 2 && ones <= 4 ? 'шага' : 'шагов'
}
</script>
<style scoped>
.plan-main { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; overflow: hidden; }
.plan-tab.with-review { flex-direction: row; }
.plan-header-actions .on, .planning-actions .on { background: var(--bg3); color: var(--text); }
.step.highlighted { background: var(--blue-soft); border-color: var(--blue); }
.remark-count { border: 0; border-radius: var(--radius); color: var(--blue-hover); background: var(--blue-soft); cursor: pointer; }
.plan-tab { flex: 1; overflow: hidden; display: flex; flex-direction: column; min-height: 0; }

.planning-bar { display: flex; align-items: center; gap: 12px; padding: 8px 20px; border-bottom: 1px solid var(--border); background: var(--bg); flex-shrink: 0; }
.planning-status { display: flex; align-items: center; gap: 8px; font-size: var(--fs-md); font-weight: 600; color: var(--text-muted); }
.planning-status.live { color: var(--warning-text); }
.planning-dot { width: 8px; height: 8px; border-radius: var(--radius-round); background: var(--border-strong); }
.live .planning-dot { background: var(--warning-text); animation: pulse 1.2s ease-in-out infinite; }
@keyframes pulse { 0%, 100% { opacity: 1; } 50% { opacity: 0.3; } }
.planning-meta { font-size: var(--fs-sm); color: var(--text-faint); }
.planning-actions { margin-left: auto; display: flex; gap: 8px; }

.plan-pane { flex: 1; min-width: 0; overflow-y: auto; padding: 20px 24px; display: flex; flex-direction: column; }
.plan-doc :deep(ul) { list-style: none; padding-left: 4px; }
.plan-doc :deep(ul ul) { padding-left: 20px; }
/* [[раздел]] / [[раздел/файл]] in the plan document: the same label as AnalysisLinks in the step list */
.chat-pane { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; }
.author-launch { display: grid; grid-template-rows: minmax(0, 1fr) auto; flex: 1; min-height: 0; }
.prep-auto-review { flex: 0 0 auto; display: flex; flex-direction: column; gap: 8px; margin: 0 var(--sp-5) var(--sp-4); padding: 10px 12px; border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg2); font-size: var(--fs-sm); max-height: 40%; overflow-y: auto; }
.prep-auto-review-fields { display: flex; flex-direction: column; gap: 8px; }
.prep-auto-review-field { display: flex; flex-direction: column; gap: 4px; min-width: 0; }
.prep-auto-review-label { color: var(--text-muted); font-size: var(--fs-xs); }

.plan-tab-content { flex: 1; min-height: 0; display: flex; flex-direction: column; }

.plan-panel-header { display: flex; align-items: center; justify-content: space-between; flex-shrink: 0; gap: 12px; padding: 16px 20px 12px; }
.plan-step-scroll { flex: 1; min-height: 0; overflow-y: auto; padding: 0 20px 16px; }
.plan-header-actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }

.plan-waiting { flex: 1; display: flex; align-items: center; justify-content: center; text-align: center; color: var(--text-muted); font-size: var(--fs-md); min-height: 120px; }

.progress-line { display: flex; align-items: center; gap: 8px; font-size: var(--fs-sm); color: var(--text-muted); flex: 1; }
.progress-bar { flex: 1; height: 4px; background: var(--bg3); border-radius: var(--radius-xs); overflow: hidden; }
.progress-fill { height: 100%; background: var(--accent); transition: width var(--motion-slow); }

.steps { display: flex; flex-direction: column; gap: 3px; }
.step { display: flex; align-items: center; gap: 10px; font-size: var(--fs-md); padding: 7px 10px; border-radius: var(--radius-sm); cursor: pointer; transition: background var(--motion-fast), border-color var(--motion-fast); border: 1px solid transparent; }
.step:hover { background: var(--bg3); }
.step.done { color: var(--text-muted); }
.step.done .step-text { text-decoration: line-through; text-decoration-color: var(--text-faint); }
.step-check { width: 18px; height: 18px; border: 1.5px solid var(--border-strong); border-radius: var(--radius-5); background: none; cursor: pointer; display: flex; align-items: center; justify-content: center; font-size: var(--fs-xs); flex-shrink: 0; color: white; transition: background var(--motion-fast), border-color var(--motion-fast); }
.step-check.done { background: var(--accent); border-color: var(--accent); }
.step-check.readonly { cursor: default; }
.step-check.readonly:not(.done):hover { background: none; border-color: var(--border-strong); }
.step-id { font-size: var(--fs-xs); color: var(--text-muted); font-family: var(--font-mono); flex-shrink: 0; }
.step-text { flex: 1; }
.parallel-badge { font-size: var(--fs-xs); color: var(--blue); background: var(--blue-soft); padding: 1px 6px; border-radius: var(--radius); white-space: nowrap; }

.plan-stale { flex-shrink: 0; margin: 12px 20px 0; }
.plan-edit-pane { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; gap: 8px; padding: 12px 20px; overflow-y: auto; }
.plan-editor { flex: 1; }
.plan-editor-helper { display: flex; flex-direction: column; gap: 8px; color: var(--text-muted); font-size: var(--fs-xs); line-height: 1.4; }
.plan-editor-helper > span code, .plan-editor-helper code {
  font-family: var(--font-mono);
  background: var(--bg3);
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-4);
  padding: 1px 5px;
  color: var(--text);
}
</style>

