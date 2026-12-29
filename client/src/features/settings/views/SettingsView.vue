<template>
  <div class="settings">
    <div class="settings-header app-drag">
      <h2>Настройки</h2>
    </div>

    <AppSettingsLayout>
    <template #nav><AppNavTree :model-value="tab" :items="SETTINGS_NAV" label="Настройки" @update:model-value="tab = $event as Tab" /></template>
    <template #header><AppPageHeader :parent="page.parent" :title="page.title" :description="description">
      <template #actions><AppButton v-if="tab === 'agents'" variant="primary" size="sm" @click="openCreate()">+ Добавить агента</AppButton></template>
    </AppPageHeader></template>

    <div v-if="tab === 'connections'" class="tab-body"><ConnectionsSettings :fix="typeof route.query.fix === 'string' ? route.query.fix : undefined" /></div>
    <!-- Agents -->
    <div v-show="tab === 'agents'" class="tab-body">
      <div class="install-policy">
        <span class="install-policy-title" title="Недостающий CLI скачивается в данные Plangent. Авторизация выполняется вручную.">Установка CLI агентов</span>
        <AppSelect :model-value="installMode" :options="INSTALL_MODES" size="sm" :popup-max-width="230" @update:model-value="setInstallMode" />
      </div>
      <div class="install-policy">
        <span class="install-policy-title" title="Общий прокси для агентов с включённым «Использовать прокси». HTTP, HTTPS и SOCKS5.">Прокси для агентов</span>
        <div class="proxy-status">
          <AppBadge :tone="proxySettings?.url ? 'info' : 'neutral'">{{ proxySettings?.url || 'Не настроен' }}</AppBadge>
          <AppButton variant="ghost" size="sm" @click="showProxyModal = true">Настроить…</AppButton>
        </div>
      </div>
      <div class="agent-list">
        <AppEmptyState v-if="!agentsStore.agents.length" >
          Нет агентов. Добавьте первого.
        </AppEmptyState>
        <AppItemCard v-for="a in agentsStore.agents" :key="a.id">
          <template #title>
            {{ a.name }}
            <AppBadge v-if="checking.has(a.id)" tone="info">Проверка…</AppBadge>
            <AppBadge v-else-if="needsInstall(a)" tone="warning">Не установлен</AppBadge>
            <AppBadge v-else-if="cliUnavailable(a)" tone="danger">CLI не найден</AppBadge>
            <AppBadge v-else-if="report(a.id)" :tone="report(a.id)?.ok ? 'success' : 'danger'">
              {{ report(a.id)?.ok ? 'Проверка пройдена' : 'Ошибка проверки' }}
            </AppBadge>
          </template>
          <div class="agent-details">
            <dl class="agent-meta">
              <template v-if="report(a.id)?.ok">
                <div class="agent-detail"><dt>Доступно моделей</dt><dd>{{ report(a.id)!.models }}</dd></div>
                <div v-if="report(a.id)!.capabilities" class="agent-detail">
                  <dt>Восстановление чатов</dt>
                  <dd :class="{ bad: !report(a.id)!.capabilities!.loadSession }">{{ report(a.id)!.capabilities!.loadSession ? 'Поддерживается' : 'Недоступно после перезапуска' }}</dd>
                </div>
                <div v-if="report(a.id)!.capabilities" class="agent-detail"><dt>MCP</dt><dd>{{ report(a.id)!.capabilities!.mcpHttp ? 'HTTP' : 'Через stdio-мост' }}</dd></div>
              </template>
              <div v-else-if="report(a.id)" class="agent-detail agent-detail-wide"><dt>Ошибка запуска</dt><dd class="bad">{{ report(a.id)!.error }}</dd></div>
              <div v-if="cliUnavailable(a)" class="agent-detail agent-detail-wide"><dt>CLI</dt><dd class="bad">Не найден. Установите его вручную.</dd></div>
              <div v-if="manualInstall(a)" class="agent-detail agent-detail-wide"><dt>Установка</dt><dd>Установите вручную: <code>npm install -g {{ manualInstall(a)!.package }}</code></dd></div>
              <div v-if="a.model" class="agent-detail"><dt>Модель</dt><dd>{{ a.model }}</dd></div>
              <div v-if="a.reasoning_effort" class="agent-detail"><dt>Рассуждения</dt><dd>{{ a.reasoning_effort }}</dd></div>
              <div v-if="a.layout_profile?.main" class="agent-detail agent-detail-wide"><dt>Инструкции</dt><dd>{{ a.layout_profile.main.file }}</dd></div>
            </dl>
            <div class="agent-toolbar">
              <AppSwitch :model-value="a.use_proxy" :disabled="proxySaving.has(a.id)" :aria-label="'Использовать прокси: ' + a.name" @update:model-value="toggleProxy(a, $event)">Использовать прокси</AppSwitch>
              <div class="agent-actions">
                <AppButton variant="ghost" size="sm" :disabled="checking.has(a.id)" title="Запустить агента и узнать, что он умеет" @click="check(a)">
                  {{ checking.has(a.id) ? 'Проверка…' : 'Проверить' }}
                </AppButton>
                <AppButton
                  v-if="needsInstall(a)"
                  variant="update"
                  size="sm"
                  :disabled="!!installingId || updatingAgents.has(a.id)"
                  title="Скачать CLI агента в данные Plangent"
                  @click="install(a)"
                >
                  {{ installingId === a.id ? 'Установка…' : 'Установить' }}
                </AppButton>
                <AppButton
                  v-else-if="canUpdate(a)"
                  variant="update"
                  size="sm"
                  :disabled="updatingAgents.has(a.id) || !!installingId"
                  title="Обновить CLI агента и ACP-адаптер до последней версии"
                  @click="updateAgent(a)"
                >
                  {{ updatingAgents.has(a.id) ? 'Обновление…' : '⟳ Обновить' }}
                </AppButton>
                <AppButton variant="ghost" size="sm" @click="openEdit(a)">Изменить</AppButton>
                <AppButton variant="danger-ghost" size="sm" @click="remove(a.id)">
                  <IconTrash /> Удалить
                </AppButton>
              </div>
            </div>
          </div>
        </AppItemCard>
      </div>
    </div>

    <!-- Skills (global) -->
    <div v-if="tab === 'skills'" class="tab-body">
      <SkillsManager scope="global" :allowed-types="LIBRARY_SECTIONS.global.skills.types" />
    </div>

    <!-- Plan template (global) -->
    <div v-show="tab === 'plan-template'" class="tab-body plan-template-tab">
      <PlanTemplateEditor scope="global" />
    </div>

    <!-- Instruction authoring guide (global) -->
    <div v-show="tab === 'instruction-guide'" class="tab-body">
      <InstructionGuideEditor scope="global" />
    </div>

    <!-- Code-fixer agent instruction (global) -->
    <div v-show="tab === 'code-fixer'" class="tab-body">
      <CodeFixerInstructionEditor scope="global" />
    </div>

    <!-- Merge request review instruction (global) -->
    <div v-show="tab === 'mr-review'" class="tab-body">
      <CodeFixerInstructionEditor scope="global" :type="LIBRARY_SECTIONS.global['mr-review'].types[0]" />
    </div>

    <!-- Plan review instruction (global) -->
    <div v-show="tab === 'plan-review'" class="tab-body">
      <GlobalGitAgent section="plan-review" />
      <CodeFixerInstructionEditor scope="global" :type="LIBRARY_SECTIONS.global['plan-review'].types[0]" />
    </div>

    <div v-if="tab === 'architecture-template'" class="tab-body"><PlanTemplateEditor scope="global" :type="LIBRARY_SECTIONS.global['architecture-template'].types[0]" /></div>
    <div v-if="tab === 'architecture-review'" class="tab-body">
      <GlobalGitAgent section="architecture-review" />
      <CodeFixerInstructionEditor scope="global" :type="LIBRARY_SECTIONS.global['architecture-review'].types[0]" />
    </div>
    <div v-if="tab === 'qa-template'" class="tab-body"><PlanTemplateEditor scope="global" :type="LIBRARY_SECTIONS.global['qa-template'].types[0]" /></div>
    <div v-if="tab === 'qa-review'" class="tab-body">
      <GlobalGitAgent section="qa-review" />
      <CodeFixerInstructionEditor scope="global" :type="LIBRARY_SECTIONS.global['qa-review'].types[0]" />
    </div>
    <div v-if="tab === 'interview'" class="tab-body"><CodeFixerInstructionEditor scope="global" :type="LIBRARY_SECTIONS.global['interview'].types[0]" /></div>
    <!-- Commit message rules (global) -->
    <div v-show="tab === 'commit-rules'" class="tab-body">
      <CodeFixerInstructionEditor scope="global" :type="LIBRARY_SECTIONS.global['commit-rules'].types[0]" />
    </div>

    <div v-show="tab === 'mr-rules'" class="tab-body">
      <CodeFixerInstructionEditor scope="global" :type="LIBRARY_SECTIONS.global['mr-rules'].types[0]" />
    </div>
    <div v-if="tab === 'mr-reply'" class="tab-body">
      <CodeFixerInstructionEditor scope="global" :type="LIBRARY_SECTIONS.global['mr-reply'].types[0]" />
    </div>

    <div v-if="tab === 'git-agents'" class="tab-body"><GlobalGitAgent section="git" /></div>
    <div v-if="tab === 'review-agent'" class="tab-body"><GlobalGitAgent section="review" /></div>
    <div v-if="tab === 'queue'" class="tab-body">
      <GlobalGitAgent section="queue" />
      <h3 class="queue-section-title">Инструкция оркестратора очереди</h3>
      <CodeFixerInstructionEditor scope="global" :type="LIBRARY_SECTIONS.global['queue-orchestrator'].types[0]" />
    </div>

    <div v-if="tab === 'feedback'" class="tab-body"><FeedbackSettingsSection scope="global" /></div>

    <div v-if="tab === 'restrictions'" class="tab-body"><RestrictionsManager ref="restrictions" scope="global" /></div>

    <div v-if="tab === 'commands'" class="tab-body"><CommandSlots /></div>

    <!-- Personal improvement notes -->
    <div v-show="tab === 'notes'" class="tab-body">
      <ImprovementNotes />
    </div>

    <template v-if="agentOpen && agentProject" #panel>
      <RestrictionsAgentPanel
        v-if="tab === 'restrictions'" :key="agentProject.id" library-scope="global" :project-id="agentProject.id"
        :default-agent-id="projectsStore.agentFor(agentProject)"
        :request="agentRequest" @applied="restrictions?.reload()" @close="agentOpen = false"
      />
      <LibrarianPanel v-else :key="tab" library-scope="global" :section="librarySectionId" :project-id="agentProject.id" :default-agent-id="projectsStore.agentFor(agentProject)" :request="agentRequest" @close="agentOpen = false" />
    </template>
    </AppSettingsLayout>
    <!-- Agent create/edit modal -->
    <AppModal
      v-model="showAgentModal"
      size="large"
      :title="editAgent ? 'Изменить агента' : 'Добавить агента'"
      confirm-label="Сохранить"
      @confirm="saveAgent"
    >
      <div class="presets">
        <span class="presets-label">Заполнить как:</span>
        <AppButton v-for="(p, key) in presets" :key="key" variant="ghost" size="sm" type="button" @click="applyPreset(p)">{{ p.name }}</AppButton>
        <template v-if="!Object.keys(presets).length">
          <span class="hint">{{ loadingPresets ? 'Загрузка пресетов…' : 'Не удалось загрузить пресеты.' }}</span>
          <AppButton v-if="!loadingPresets" variant="ghost" size="sm" @click="loadPresets">Повторить</AppButton>
        </template>
      </div>

      <fieldset class="group">
        <legend>Подключение</legend>
        <FormField v-model="agentForm.name" label="Название" placeholder="Claude Code" />
        <FormField v-model="agentForm.acp_command" label="Команда ACP-адаптера" placeholder="npx" hint="Процесс, который говорит с Plangent по ACP: сам CLI с флагом (qwen --acp) или адаптер (npx @agentclientprotocol/…)" />
        <FormField v-model="agentForm.acp_args" label="Аргументы (JSON-массив)" placeholder='["--acp"]' />
        <FormField v-model="agentForm.env" label="Переменные окружения (JSON)" type="textarea" :rows="3" placeholder='{"HTTPS_PROXY": "http://proxy:8080", "OPENAI_API_KEY": "sk-..."}' hint="Добавляются к окружению при каждом запуске, вместе с переменными проекта. Адреса 127.0.0.1 и localhost всегда идут мимо прокси." />
      </fieldset>

      <fieldset class="group">
        <legend>По умолчанию</legend>
        <template v-if="editAgent && (defaults.models.length || defaults.efforts.length)">
          <div v-if="defaults.models.length" class="select-field">
            <label>Модель</label>
            <AppSelect :popup-max-width="220" v-model="agentForm.model" :options="[{ value: '', label: 'Как решит агент' }, ...defaults.models]" />
          </div>
          <div v-if="defaults.efforts.length" class="select-field">
            <label>Глубина рассуждений</label>
            <AppSelect :popup-max-width="220" v-model="agentForm.reasoning_effort" :options="[{ value: '', label: 'Как решит агент' }, ...defaults.efforts]" />
          </div>
          <span class="hint">Для новых чатов и шагов задачи; при запуске можно выбрать другое.</span>
        </template>
        <span v-else-if="editAgent && checking.has(editAgent.id)" class="hint">Узнаю у агента список моделей…</span>
        <span v-else class="hint">Списки моделей и уровней рассуждений агент сообщает сам. Сохраните агента и нажмите «Проверить» — тогда здесь можно будет выбрать значения по умолчанию.</span>
      </fieldset>

      <fieldset class="group">
        <legend>Инструкции и скиллы</legend>
        <p class="hint">Куда Plangent раскладывает инструкции проекта и скиллы, чтобы агент их прочитал. Пустое поле — не раскладывать.</p>
        <div class="row">
          <FormField v-model="agentForm.main_file" label="Файл инструкций в проекте" placeholder="CLAUDE.md" />
          <FormField v-model="agentForm.main_global" label="Глобальный файл инструкций" placeholder="~/.claude/CLAUDE.md" />
        </div>
        <div class="row">
          <FormField v-model="agentForm.skills_dir" label="Папка скиллов в проекте" placeholder=".claude/skills" />
          <FormField v-model="agentForm.skills_global" label="Глобальная папка скиллов" placeholder="~/.claude/skills" />
        </div>
        <AppCheckbox v-model="agentForm.commands_as_skills">Команды класть как скиллы (агент не поддерживает отдельные команды)</AppCheckbox>
        <div v-if="!agentForm.commands_as_skills" class="row">
          <FormField v-model="agentForm.commands_dir" label="Папка команд в проекте" placeholder=".claude/commands" />
          <FormField v-model="agentForm.commands_global" label="Глобальная папка команд" placeholder="~/.claude/commands" />
        </div>
      </fieldset>

      <fieldset class="group">
        <legend>Обслуживание</legend>
        <div class="row">
          <FormField v-model="agentForm.command" label="CLI агента" placeholder="claude" hint="Для чтения лимитов использования" />
          <FormField v-model="agentForm.update_command" label="Команда обновления" placeholder="npm update -g @vendor/agent" hint="Кнопка «Обновить». Пусто — кнопки нет" />
        </div>
      </fieldset>
    </AppModal>
    <!-- Agent proxy modal -->
    <AppModal v-model="showProxyModal" size="large" title="Прокси для агентов">
      <AgentProxySettings @saved="proxySaved" />
      <template #actions>
        <AppButton variant="ghost" @click="showProxyModal = false">Закрыть</AppButton>
      </template>
    </AppModal>
  </div>
</template>

<script setup lang="ts">
import { LIBRARY_SECTIONS } from '../../../../../common/library-registry'
import AppEmptyState from '@shared/ui/AppEmptyState.vue'
import { agentsEndpoints, ensureAgentCli, agentAuthHint, getAgentInstallMode, saveAgentInstallMode, type AgentInstallMode, DEFAULT_AGENT_INSTALL_MODE } from '@features/agents'
import AgentProxySettings from '../components/AgentProxySettings.vue'
import { settingsEndpoints } from '../api'
import { AppBadge, AppSwitch } from '@shared/ui'

import { ref, computed, onMounted, provide, watch } from 'vue'
import { useRoute } from 'vue-router'
import { useAppStore } from '@core/stores/app'
import { useAgentsStore } from '@features/agents'
import { useChatStore, modelAndEffort } from '@features/agent-chat'
import type { Agent, AgentCliStatus, AgentPreset, LayoutProfile, AgentProxySettings as AgentProxyData } from '@contracts'
import AppModal from '@shared/ui/AppModal.vue'
import FormField from '@shared/ui/FormField.vue'
import AppSelect from '@shared/ui/AppSelect.vue'
import AppButton from '@shared/ui/AppButton.vue'
import { AppCheckbox, AppItemCard, AppNavTree, AppPageHeader, AppSettingsLayout, navTreePage } from '@shared/ui'
import IconTrash from '@shared/ui/IconTrash.vue'
import { CodeFixerInstructionEditor, InstructionGuideEditor, LibrarianPanel, PlanTemplateEditor, SkillsManager, libraryAgentKey, pageTitledKey } from '@features/library'
import { useProjectsStore } from '@features/projects'
import { FeedbackSettingsSection } from '@features/feedback'
import ConnectionsSettings from '../components/ConnectionsSettings.vue'
import { SETTINGS_NAV, type SettingsTab } from '../utils/nav'
import ImprovementNotes from '../components/ImprovementNotes.vue'
import GlobalGitAgent from '../components/GlobalGitAgent.vue'
import CommandSlots from '../components/CommandSlots.vue'
import RestrictionsManager from '../components/RestrictionsManager.vue'
import RestrictionsAgentPanel from '../components/RestrictionsAgentPanel.vue'

const appStore = useAppStore()
const projectsStore = useProjectsStore()
const agentsStore = useAgentsStore()
const chatStore = useChatStore()

type Tab = SettingsTab
// Other screens link straight to a tab, e.g. a docs source's «Изменить пароль» → ?tab=connections&fix=<id>.
const route = useRoute()
// «Изменить с агентом» in the instructions and skills: the librarian chat opens beside the page.
// The agent needs a project to read code in, so it works in the open one (or the first one).
const agentOpen = ref(false)
const restrictions = ref<InstanceType<typeof RestrictionsManager> | null>(null)
const agentRequest = ref<{ text: string; at: number } | null>(null)
const agentProject = computed(() => {
  const current = appStore.currentProject
  return current && current.kind !== 'source' ? current : projectsStore.workProjects[0] ?? null
})
provide(libraryAgentKey, { open: (text, section) => {
  if (!agentProject.value) {
    appStore.toast(section === 'restrictions' ? 'Добавьте проект, чтобы открыть чат с агентом' : 'Для работы с агентом нужен проект: агент читает его код', 'error')
    return
  }
  agentRequest.value = text ? { text, at: Date.now() } : null
  agentOpen.value = true
} })

// Every text editor below sits under the page header, so they skip their own title.
provide(pageTitledKey, true)

const tab = ref<Tab>(route.query.tab === 'connections' ? 'connections' : 'agents')
const showProxyModal = ref(route.query.tab === 'proxy')
watch(tab, () => { agentRequest.value = null })
const page = computed(() => navTreePage(SETTINGS_NAV, tab.value))
// The queue page contains the orchestrator instruction; librarian chats stay bound to its library section.
const librarySectionId = computed(() => tab.value === 'queue' ? 'queue-orchestrator' : tab.value)
// What the page is for, under its title — the same place a project's settings say it.
const description = computed(() => ({
  agents: 'Агенты подключаются по ACP (Agent Client Protocol). Plangent сам отвечает на их запросы разрешений, поэтому режимы «без подтверждений» агента не нужны.',
  'git-agents': 'Действуют во всех проектах и группах, где агенты не выбраны в их настройках → «Git» → «Агенты».',
  'review-agent': 'Действуют во всех проектах и группах, где агент для ревью или правок не выбран в их настройках → «Ревью» → «Агенты».',
  'queue': 'Агент для выполнения шагов очереди и оркестратор очереди с инструкцией. Действуют во всех проектах и группах, где не заданы в их настройках → «Очередь».',
  feedback: 'Настройки сбора замечаний, моделей разбора и анализа и порогов сравнения циклов. Действуют во всех проектах и группах, где не заданы в их настройках → «Замечания».',
  'mr-rules': 'Действуют во всех проектах, если проект или группа не переопределили их в своих настройках → «Git» → «Merge request».',
  skills: 'Глобальные скиллы применяются ко всем агентам во всех проектах. Скиллы проекта или группы задаются в их настройках → «Инструкции».',
  'instruction-guide': 'Действует во всех проектах, если проект или группа не переопределили его в своих настройках → «Инструкции».',
  'code-fixer': 'Действует во всех проектах, если проект или группа не переопределили её в своих настройках → «Инструкции».',
  'commit-rules': 'Действуют во всех проектах, если проект или группа не переопределили их в своих настройках → «Git» → «Коммиты».',
  'plan-template': 'Применяется ко всем проектам, если проект не переопределил шаблон в своих инструкциях.',
  restrictions: 'Глобальные правила действуют во всех проектах. Для команд, чтения и записи файлов можно требовать подтверждение или запретить действие. Исключения задаются в настройках проекта.',
  commands: 'Агенты запускают команды через Plangent. Здесь ограничивается, сколько тяжёлых команд (тесты, сборка, линтеры) выполняется одновременно на этом компьютере.',
  'plan-review': 'Общие проверки плана действуют во всех проектах всегда. Свои требования проекта или группы пишутся скиллами в их настройках → «Ревью» → «План».',
} as Partial<Record<Tab, string>>)[tab.value])
watch(() => route.query.tab, t => {
  if (t === 'connections') tab.value = 'connections'
  else if (t === 'proxy') { tab.value = 'agents'; showProxyModal.value = true }
})

// ── Agents ────────────────────────────────────────────────────────────────────

const presets = ref<Record<string, AgentPreset>>({})
const loadingPresets = ref(true)
const cli = ref<Record<string, AgentCliStatus>>({})
const installingId = ref('')
const installMode = ref<AgentInstallMode>(DEFAULT_AGENT_INSTALL_MODE)
const INSTALL_MODES = [
  { value: 'ask', label: 'Спрашивать', description: 'Предлагать установку при первом запуске' },
  { value: 'auto', label: 'Автоматически', description: 'Устанавливать без вопроса' },
  { value: 'never', label: 'Никогда', description: 'Только ручная установка' },
]
const showAgentModal = ref(false)
const editAgent = ref<Agent | null>(null)
const proxySettings = ref<AgentProxyData | null>(null)
async function loadProxySettings() {
  try { proxySettings.value = await settingsEndpoints.getAgentProxy({ params: {} }) }
  catch { /* the proxy form shows load errors; the status stays empty */ }
}
function proxySaved(value: AgentProxyData) { proxySettings.value = value }
const proxySaving = ref(new Set<string>())
async function toggleProxy(agent: Agent, enabled: boolean) {
  proxySaving.value.add(agent.id)
  try {
    await agentsStore.update(agent.id, { use_proxy: enabled })
    delete chatStore.agentOptions[agent.id]
    if (editAgent.value?.id === agent.id) editAgent.value = { ...editAgent.value, use_proxy: enabled }
    appStore.toast(enabled ? 'Агент использует глобальный прокси' : 'Прокси агента отключён', 'success')
  } catch (error) { appStore.toast(String(error), 'error') }
  finally { proxySaving.value.delete(agent.id) }
}

const defaultAgentForm = () => ({
  name: '', acp_command: '', acp_args: '[]', env: '{}',
  model: '', reasoning_effort: '',
  main_file: '', main_global: '', skills_dir: '', skills_global: '',
  commands_as_skills: false, commands_dir: '', commands_global: '',
  command: '', update_command: '',
})
const agentForm = ref(defaultAgentForm())

// Seeded agents have no acp_command of their own and start from their preset.
const SEEDED: Record<string, string> = { 'agent-claude': 'claude', 'agent-codex': 'codex' }

// What the agent reported about itself (via a throwaway ACP session).
const checking = ref(new Set<string>())
interface Report { ok: boolean; error?: string; title?: string; models?: number; capabilities?: { loadSession: boolean; mcpHttp: boolean } | null }
function report(agentId: string): Report | null {
  const source = chatStore.agentOptions[agentId]
  if (!source) return null
  if ('error' in source) return { ok: false, error: source.error }
  const s = source as typeof source & { agent?: { title?: string | null; name?: string; version?: string } | null; capabilities?: Report['capabilities'] }
  return { ok: true, title: [s.agent?.title || s.agent?.name, s.agent?.version].filter(Boolean).join(' '), models: modelAndEffort(source).models.length, capabilities: s.capabilities }
}
async function check(a: Agent, refresh = true) {
  checking.value.add(a.id)
  try {
    // A user-visible check may install a missing CLI first; a silent one only reads what is already cached.
    if (refresh) cli.value[a.id] = await ensureAgentCli(a.id, { onState: s => { cli.value[a.id] = s } })
    await chatStore.fetchAgentOptions(a.id, refresh)
  } catch (e) {
    if (refresh) appStore.toast(`${a.name}: ${e instanceof Error ? e.message : String(e)}`, 'error')
    return
  } finally { checking.value.delete(a.id) }
  const r = report(a.id)
  if (refresh && r) appStore.toast(r.ok ? `${a.name}: агент отвечает` : `${a.name}: ${r.error}`, r.ok ? 'success' : 'error')
}

async function loadCli(a: Agent) {
  try { cli.value[a.id] = await agentsEndpoints.getAgentsByIdCli({ params: { id: a.id } }) } catch { /* status is advisory */ }
}
const needsInstall = (a: Agent) => !!cli.value[a.id] && !cli.value[a.id].installed && cli.value[a.id].installable && installMode.value !== 'never'
const cliUnavailable = (a: Agent) => !!cli.value[a.id] && !cli.value[a.id].installed && !cli.value[a.id].installable
const manualInstall = (a: Agent) => installMode.value === 'never' && cli.value[a.id] && !cli.value[a.id].installed && cli.value[a.id].installable ? cli.value[a.id] : null

async function install(a: Agent) {
  if (installingId.value) return
  installingId.value = a.id
  try {
    const status = await ensureAgentCli(a.id, { confirm: false, onState: s => { cli.value[a.id] = s } })
    cli.value[a.id] = status
    delete chatStore.agentOptions[a.id]
    const hint = agentAuthHint(a)
    appStore.toast(`${a.name}: CLI установлен${hint ? `. Войдите: ${hint}` : ''}`, 'success')
    await check(a, false)
  } catch (e) { appStore.toast(`${a.name}: ${e instanceof Error ? e.message : String(e)}`, 'error') }
  finally { installingId.value = '' }
}

async function setInstallMode(value: string) {
  const mode: AgentInstallMode = value === 'auto' || value === 'never' ? value : 'ask'
  installMode.value = mode
  try { await saveAgentInstallMode(mode) }
  catch (e) { appStore.toast(String(e), 'error') }
}
const defaults = computed(() => modelAndEffort(editAgent.value ? chatStore.agentOptions[editAgent.value.id] : null))

function layoutToForm(layout: LayoutProfile | null) {
  return {
    main_file: layout?.main?.file ?? '', main_global: layout?.main?.global ?? '',
    skills_dir: layout?.skills?.dir ?? '', skills_global: layout?.skills?.global ?? '',
    commands_as_skills: !!layout?.commands?.asSkill,
    commands_dir: layout?.commands?.asSkill ? '' : layout?.commands?.dir ?? '',
    commands_global: layout?.commands?.asSkill ? '' : layout?.commands?.global ?? '',
  }
}
function formToLayout(): LayoutProfile | null {
  const f = agentForm.value, t = (v: string) => v.trim()
  const layout: LayoutProfile = {}
  if (t(f.main_file) || t(f.main_global)) layout.main = { file: t(f.main_file), global: t(f.main_global) }
  const skills = { dir: t(f.skills_dir), global: t(f.skills_global), file: 'plangent-<slug>/SKILL.md' }
  if (skills.dir || skills.global) layout.skills = skills
  if (f.commands_as_skills) { if (layout.skills) layout.commands = { ...skills, asSkill: true } }
  else if (t(f.commands_dir) || t(f.commands_global)) layout.commands = { dir: t(f.commands_dir), global: t(f.commands_global), file: 'plangent-<slug>.md' }
  return Object.keys(layout).length ? layout : null
}

function applyPreset(p: AgentPreset) {
  agentForm.value = {
    ...agentForm.value,
    name: agentForm.value.name || p.name,
    acp_command: p.acp_command, acp_args: JSON.stringify(p.acp_args),
    env: JSON.stringify(p.env ?? {}, null, 2),
    model: '', reasoning_effort: '',
    command: p.command, update_command: p.update_command,
    ...layoutToForm(p.layout_profile),
  }
}
function openCreate() {
  editAgent.value = null
  agentForm.value = defaultAgentForm()
  showAgentModal.value = true
}

function openEdit(a: Agent) {
  editAgent.value = a
  const p = presets.value[SEEDED[a.id]]
  agentForm.value = {
    name: a.name,
    // Show the preset a seeded agent actually runs with; saving makes it explicit.
    acp_command: a.acp_command || p?.acp_command || '',
    acp_args: JSON.stringify(a.acp_command ? a.acp_args : p?.acp_args ?? []),
    env: JSON.stringify(a.env, null, 2),
    model: a.model ?? '', reasoning_effort: a.reasoning_effort ?? '',
    ...layoutToForm(a.layout_profile),
    command: a.command, update_command: a.update_command ?? '',
  }
  showAgentModal.value = true
  if (!chatStore.agentOptions[a.id]) void check(a, false)
}

async function saveAgent() {
  let acpArgs: string[]
  try { acpArgs = JSON.parse(agentForm.value.acp_args || '[]'); if (!Array.isArray(acpArgs) || acpArgs.some(a => typeof a !== 'string')) throw new Error() }
  catch { appStore.toast('Аргументы должны быть JSON-массивом строк, например ["--acp"]', 'error'); return }
  let envParsed: Record<string, string> = {}
  try { envParsed = JSON.parse(agentForm.value.env || '{}') } catch {
    appStore.toast('Невалидный JSON в переменных окружения', 'error'); return
  }
  const f = agentForm.value
  const data = {
    name: f.name.trim(),
    use_proxy: editAgent.value?.use_proxy ?? false,
    acp_command: f.acp_command.trim(), acp_args: acpArgs, env: envParsed,
    model: f.model, reasoning_effort: f.reasoning_effort,
    layout_profile: formToLayout(),
    command: f.command.trim(), update_command: f.update_command.trim(),
  }
  try {
    if (editAgent.value) {
      const connectionChanged = JSON.stringify([editAgent.value.acp_command, editAgent.value.acp_args, editAgent.value.env]) !== JSON.stringify([data.acp_command, data.acp_args, data.env])
      await agentsStore.update(editAgent.value.id, data)
      if (connectionChanged) delete chatStore.agentOptions[editAgent.value.id]
      appStore.toast('Агент обновлён', 'success')
    } else {
      await agentsStore.create(data)
      appStore.toast('Агент добавлен — нажмите «Проверить», чтобы убедиться, что он запускается', 'success')
    }
    showAgentModal.value = false
  } catch (e: unknown) { appStore.toast(String(e), 'error') }
}

async function remove(id: string) {
  if (!(await appStore.confirm('Удалить агента?', { confirmLabel: 'Удалить', danger: true }))) return
  try { await agentsStore.remove(id); appStore.toast('Удалён') }
  catch (e: unknown) { appStore.toast(String(e), 'error') }
}

const updatingAgents = ref(new Set<string>())

// Same shape the server looks for: an adapter package pinned to an exact version.
const PINNED_PACKAGE = /^(?:@[\w.-]+\/)?[\w.-]+@\d+\.\d+\.\d+(?:-[\w.]+)?$/
const canUpdate = (a: Agent) => (installMode.value !== 'never' || cli.value[a.id]?.installed !== false)
  && (!!a.update_command.trim() || a.acp_args.some(arg => PINNED_PACKAGE.test(arg)))



async function updateAgent(agent: Agent) {
  if (!canUpdate(agent) || updatingAgents.value.has(agent.id)) return
  updatingAgents.value.add(agent.id)
  try {
    const { cli: cliResult, adapter } = await agentsEndpoints.postAgentsByIdUpdate({ params: { id: agent.id } })
    const adapterBumped = adapter?.ok && adapter.from !== adapter.to
    if (adapterBumped) {
      await agentsStore.load()
      // Ask the new adapter version what it offers now (models, reasoning levels).
      await chatStore.fetchAgentOptions(agent.id, true)
    }
    await loadCli(agent)
    const parts: string[] = []
    if (adapter) parts.push(!adapter.ok ? `адаптер не обновлён — ${adapter.error}` : adapterBumped ? `адаптер ${adapter.from} → ${adapter.to}` : 'адаптер уже актуален')
    if (cliResult) parts.push(cliResult.ok ? 'CLI обновлён' : `CLI не обновлён — ${cliResult.error}`)
    const models = adapterBumped ? report(agent.id) : null
    if (models?.ok) parts.push(`моделей: ${models.models}`)
    else if (models) parts.push(`агент не запускается: ${models.error}`)
    const failed = adapter?.ok === false || cliResult?.ok === false || models?.ok === false
    appStore.toast(`${agent.name}: ${parts.join(', ')}`, failed ? 'error' : 'success')
  } catch (e: unknown) {
    appStore.toast(`${agent.name}: ${String(e)}`, 'error')
  } finally {
    updatingAgents.value.delete(agent.id)
  }
}

// Show what each agent last reported (cached on the server; no agent is started for this).
watch(() => agentsStore.agents.map(a => a.id), ids => {
  for (const id of ids) if (!chatStore.agentOptions[id]) void chatStore.fetchAgentOptions(id, 'cached')
}, { immediate: true })

// Whether each agent's CLI is present; this does not start the agent.
watch(() => agentsStore.agents, agents => {
  for (const agent of agents) if (!cli.value[agent.id]) void loadCli(agent)
}, { immediate: true })

async function loadPresets() {
  loadingPresets.value = true
  try { presets.value = await agentsEndpoints.getAgentsPresets({ params: {  } }) }
  catch (e) { appStore.toast(String(e), 'error') }
  finally { loadingPresets.value = false }
}

onMounted(() => {
  void agentsStore.load()
  void loadPresets()
  void loadProxySettings()
  void getAgentInstallMode(true).then(mode => { installMode.value = mode })
})
</script>

<style scoped>
.settings {
  display: flex;
  flex-direction: column;
  height: 100%;
  overflow: hidden;
}

.settings-header {
  padding: calc(var(--titlebar-h) + var(--sp-4)) var(--sp-6) 0;
  border-bottom: 1px solid var(--border);
  flex-shrink: 0;
}
.settings-header h2 { font-size: var(--fs-2xl); font-weight: 700; letter-spacing: -0.01em; margin-bottom: var(--sp-4); }
.tab-body {
  flex: 1;
  overflow-y: auto;
  padding: var(--sp-4) var(--sp-6) var(--sp-5);
  display: flex;
  flex-direction: column;
  gap: var(--sp-4);
}

.plan-template-tab { min-height: 0; overflow: hidden; }

.agent-list { display: flex; flex-direction: column; gap: var(--sp-3); }
.install-policy { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-3); padding: 7px 12px; margin-bottom: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg2); }
.install-policy-title { font-size: var(--fs-sm); font-weight: 600; color: var(--text-muted); white-space: nowrap; }
.proxy-status { display: flex; align-items: center; gap: var(--sp-2); min-width: 0; }
.agent-details { display: flex; flex-direction: column; gap: var(--sp-3); min-width: 0; }
.agent-toolbar { display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: var(--sp-3); border-top: 1px solid var(--border); padding-top: var(--sp-3); }
.agent-actions { display: flex; align-items: center; justify-content: flex-end; flex-wrap: wrap; gap: var(--sp-2); margin-left: auto; }
.agent-meta { display: flex; align-items: baseline; flex-wrap: wrap; gap: var(--sp-2) var(--sp-4); margin: 0; font-size: var(--fs-sm); min-width: 0; }
.agent-meta:empty { display: none; }
.agent-detail { display: flex; align-items: baseline; gap: var(--sp-1); min-width: 0; overflow-wrap: anywhere; }
.agent-detail dt { flex-shrink: 0; color: var(--text-muted); }
.agent-detail dt::after { content: ':'; }
.agent-detail dd { margin: 0; color: var(--text); }
.agent-meta .bad { color: var(--danger-hover); }
.actions { display: flex; gap: 6px; flex-wrap: wrap; justify-content: flex-end; }

.hint { font-size: var(--fs-sm); color: var(--text-muted); }

.presets { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.presets-label { font-size: var(--fs-sm); color: var(--text-muted); }

.group { border: 1px solid var(--border); border-radius: var(--radius); padding: 10px 14px 14px; display: flex; flex-direction: column; gap: 10px; min-width: 0; }
.group legend { font-size: var(--fs-sm); font-weight: 600; color: var(--text-muted); padding: 0 6px; text-transform: uppercase; letter-spacing: 0.04em; }
.row { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; }
.check { display: flex; align-items: center; gap: 8px; font-size: var(--fs-md); color: var(--text-muted); }

.select-field { display: flex; flex-direction: column; gap: 6px; }
.select-field > label { font-size: var(--fs-sm); font-weight: 500; color: var(--text-muted); }
.queue-section-title { margin: 8px 0 0; font-size: var(--fs-xs); font-weight: 600; text-transform: uppercase; letter-spacing: 0.05em; color: var(--text-muted); }
</style>
