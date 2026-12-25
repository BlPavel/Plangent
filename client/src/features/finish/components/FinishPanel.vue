<template>
  <section class="finish" :class="{ 'finish-multitask': isMultitask }">
    <AppErrorNotice v-if="store.error && (!isMultitask || showActiveRun)" :message="store.error" @dismiss="store.error = ''" />
    <AppErrorNotice v-else-if="localError" :message="localError" @dismiss="localError = ''" />

    <template v-if="isMultitask">
      <div v-if="multiRun" class="fp-chain" data-multitask-finish>
        <header class="fp-chain-head">
          <h2>Завершение репозиториев</h2>
          <span v-if="chainProgress" class="fp-chain-progress" data-chain-progress>{{ chainProgress }}</span>
          <AppBadge dot :tone="chainTone">{{ chainStatusLabel }}</AppBadge>
        </header>
        <ol class="fp-chain-items">
          <li
            v-for="(item, index) in multiRun.items" :key="item.child_task_id"
            class="fp-chain-item" :class="'is-' + item.status"
            :data-chain-item="item.child_task_id" :data-chain-status="item.status"
          >
            <span class="fp-chain-num">{{ index + 1 }}</span>
            <span class="fp-chain-repo">{{ repoName(item.project_id) }}</span>
            <AppBadge :tone="chainItemTone(item.status)">{{ chainItemLabel(item.status) }}</AppBadge>
            <a v-if="item.mr_url" class="fp-chain-mr" :href="item.mr_url" target="_blank" rel="noopener">МР</a>
          </li>
        </ol>
        <div v-if="multiRun.status === 'waiting' || multiRun.status === 'error'" class="fp-chain-pause" data-chain-pause>
          <p class="fp-chain-pause-text">{{ chainPauseText }}</p>
          <p v-if="activeMultiItem?.error" class="fp-chain-error" role="alert">{{ activeMultiItem.error }}</p>
          <div class="fp-chain-actions">
            <AppButton variant="blue" size="sm" :disabled="multiBusy" data-continue-finish @click="continueMulti">{{ multiBusy ? 'Продолжение…' : 'Продолжить завершение' }}</AppButton>
          </div>
        </div>
        <div v-if="multiRun.warnings.length" class="fp-warnings" data-finish-warnings role="status">
          <p v-for="(warning, index) in multiRun.warnings" :key="index" class="fp-warning">{{ warning }}</p>
        </div>
      </div>

      <form v-if="showMultiConfig" class="fp-form fp-multi-form" @submit.prevent="startMultitask">
        <header class="fp-heading">
          <h2>Общее завершение</h2>
          <p>Настройте оформление каждого репозитория. Репозитории завершаются последовательно в порядке этапов.</p>
        </header>
        <div v-if="!multiOpenRepos.length" class="fp-muted">Нет открытых репозиториев для завершения.</div>
        <div v-else class="fp-repo-table" role="table" aria-label="Завершение репозиториев">
          <div class="fp-repo-row fp-repo-row-head" role="row">
            <span role="columnheader">Репозиторий</span>
            <span role="columnheader">Сценарий и ветка</span>
            <span role="columnheader">Коммиты</span>
          </div>
          <div v-for="repo in multiOpenRepos" :key="repo.child_task_id" class="fp-repo-row" role="row" :data-finish-repo="repo.child_task_id">
            <div class="fp-repo-title" role="cell">
              <strong>{{ repoName(repo.project_id) }}</strong>
              <code v-if="repoKey(repo.project_id)" class="fp-repo-key">@{{ repoKey(repo.project_id) }}</code>
            </div>
            <div class="fp-repo-fields" role="cell">
              <div class="fp-repo-field" data-field="scenario">
                <AppSelect
                  :model-value="configOf(repo).scenario"
                  :options="multiScenarioOptions"
                  small block label="Сценарий завершения"
                  @update:model-value="updateConfig(repo.child_task_id, { scenario: $event as 'full' | 'push' | 'commits' | 'skip' })"
                />
              </div>
              <div class="fp-repo-field" data-field="target_branch">
                <BranchSelect
                  :model-value="configOf(repo).target_branch"
                  :options="targetOptions(repo)"
                  small block label="Целевая ветка МР" placeholder="Выберите ветку"
                  @update:model-value="updateConfig(repo.child_task_id, { target_branch: $event })"
                />
              </div>
              <div class="fp-repo-field" data-field="commit_mode">
                <AppSelect
                  :model-value="configOf(repo).commit_mode"
                  :options="commitModeOptions"
                  small block label="Режим коммитов"
                  @update:model-value="updateConfig(repo.child_task_id, { commit_mode: $event as 'split' | 'single' })"
                />
              </div>
              <div class="fp-repo-checks">
                <AppCheckbox :model-value="configOf(repo).include_description" @update:model-value="updateConfig(repo.child_task_id, { include_description: $event })">Описание в коммитах</AppCheckbox>
                <AppCheckbox :model-value="configOf(repo).auto_continue" @update:model-value="updateConfig(repo.child_task_id, { auto_continue: $event })">Завершить автоматически</AppCheckbox>
              </div>
            </div>
          </div>
        </div>
        <AppSwitch :model-value="multiCrossLink" data-cross-link-mrs @update:model-value="multiCrossLink = $event">Перекрёстные ссылки МР</AppSwitch>
        <div class="fp-footer">
          <div class="fp-launch">
            <div class="fp-launch-copy">
              <span class="fp-label">Общий Finish</span>
              <p>Репозитории завершатся по очереди; следующий начнётся после подтверждения предыдущего.</p>
            </div>
            <AppButton type="submit" variant="blue" block :disabled="!canStartMulti" :title="multiStartHint" data-start-finish @click.prevent="startMultitask">{{ multiBusy ? 'Запуск…' : 'Начать завершение' }}</AppButton>
          </div>
          <p v-if="multiStartHint" class="fp-hint fp-warn" role="status">{{ multiStartHint }}</p>
        </div>
      </form>
    </template>

    <form v-if="showSingleForm" class="fp-form" :data-repo-finish-form="isMultitask ? (props.multitask?.repo?.child_task_id ?? '') : null" @submit.prevent="start">
      <p v-if="store.run && finished" class="fp-last">
        Прошлое завершение: {{ statuses[store.run.status] || store.run.status }}<template v-if="store.run.mr_url"> · <a :href="store.run.mr_url" target="_blank" rel="noopener">МР</a></template>
      </p>
      <div v-if="closable && store.run?.status === 'complete'" class="fp-close fp-close-top">
        <p>Изменения оформлены. Закройте работу: рабочее место уберётся, ветка останется.</p>
        <AppButton type="button" size="sm" variant="blue" @click="emit('close')">Закрыть работу</AppButton>
      </div>

      <header class="fp-heading">
        <h2>{{ isMultitask ? 'Завершение репозитория' : 'Завершение работы' }}</h2>
        <p v-if="isMultitask">Выберите, как оформить изменения выбранного репозитория. Мультизадача останется открытой, пока не завершены все репозитории.</p>
        <p v-else>Выберите, как оформить изменения. Выберите автоматическое завершение или проверку коммитов перед продолжением.</p>
      </header>

      <fieldset class="fp-field fp-scenarios">
        <legend>Сценарий завершения</legend>
        <AppRadioGroup :model-value="options.scenario" :options="scenarioOptions" label="Сценарий завершения" vertical @update:model-value="options.scenario = $event as typeof options.scenario" />
      </fieldset>

      <div class="fp-settings">
        <section class="fp-field fp-card" aria-label="Оформление коммитов">
          <h3 class="fp-label">Оформление коммитов</h3>
          <AppRadioGroup :model-value="options.commitMode" :options="[{ value: 'split', label: 'Разделить по смыслу', hint: 'Агент определит количество коммитов.' }, { value: 'single', label: 'Всё одним коммитом', hint: 'Объединить все изменения.' }]" label="Оформление коммитов" vertical @update:model-value="options.commitMode = $event as 'split' | 'single'" />
          <div class="fp-extras">
            <AppCheckbox v-model="options.includeDescription">Описание в коммитах</AppCheckbox>
            <CoauthorsField v-model="options.coauthors" :known="git.coauthors" />
          </div>
        </section>

        <section class="fp-field fp-card">
          <h3 class="fp-label">Ветки</h3>
          <span class="fp-caption">Рабочая ветка</span>
          <div class="fp-branch">
            <span class="fp-branch-name" :title="branch || branchPlaceholder">⎇ {{ branch || branchPlaceholder }}</span>
            <AppBadge v-if="branch && !published"  title="Ветки ещё нет в origin">локальная</AppBadge>
          </div>
          <div v-if="!workspaceId" class="fp-branch-actions">
            <AppButton v-if="!sameBranch" type="button" size="sm" :aria-expanded="newBranch" @click="newBranch = !newBranch">{{ newBranch ? 'Оставить текущую' : 'Новая ветка' }}</AppButton>
            <AppButton type="button" size="sm" :disabled="!!git.writeBlocked || !git.repository" :aria-expanded="switching" :title="git.writeBlocked || 'Переключиться на существующую ветку'" @click="switching = !switching">{{ switching ? 'Не менять' : 'Сменить ветку' }}</AppButton>
          </div>
          <template v-if="switching && !workspaceId">
            <BranchSelect block :model-value="branch ?? ''" :options="branchOptions" small placeholder="Выберите ветку" label="Переключиться на ветку" :disabled="switchBusy" @update:model-value="switchTo" />
            <AppErrorNotice :message="switchError" @dismiss="switchError = ''" />
          </template>
          <template v-if="needsBranchName">
            <BranchNameInput v-model="branchName" :prefixes="prefixes" placeholder="ABC-1-short-name" label="Имя новой ветки" />
            <span class="fp-caption">Создать от ветки</span>
            <BranchSelect block v-model="baseBranch" :options="branchOptions" small placeholder="Текущая ветка" label="Создать от ветки" />
          </template>
          <small v-if="sameBranch && workspaceId" class="fp-warn">Ветка работы совпадает с целевой веткой МР: выберите другую цель.</small>
          <small v-else-if="sameBranch">Вы на целевой ветке: коммиты лягут в новую рабочую ветку.</small>
          <small v-else-if="newBranch">Ветка создастся от выбранной ниже (по умолчанию от текущей), коммиты лягут в неё.</small>
          <small v-if="options.scenario !== 'commits' && (!published || newBranch || sameBranch)">При push ветка будет опубликована в origin.</small>

          <div v-if="options.scenario === 'full'" class="fp-field fp-target">
            <span class="fp-caption">Целевая ветка МР</span>
            <BranchSelect block v-model="options.targetBranch" :options="targets.map(name => ({ value: name, label: 'origin/' + name }))" small placeholder="Выберите ветку" label="Целевая ветка МР" />
            <AppButton type="button" size="sm" class="fp-branch-action" :disabled="refreshingBranches" @click="refreshBranches">{{ refreshingBranches ? 'Обновление из origin…' : 'Обновить ветки из origin' }}</AppButton>
            <AppErrorNotice :message="branchesError" @dismiss="branchesError = ''" />
            <small>{{ mrDefaults }}</small>
          </div>
        </section>
      </div>

      <div class="fp-footer">
        <AppCheckbox :model-value="!!options.autoContinue" @update:model-value="options.autoContinue = $event">
          <span class="fp-auto"><span class="fp-choice-label">Завершить автоматически</span><small>Выполнить выбранный сценарий целиком без подтверждения коммитов и МР.</small></span>
        </AppCheckbox>
        <div class="fp-launch">
          <div class="fp-launch-copy">
            <span class="fp-label">{{ FINISH_SCENARIOS[options.scenario].label }}</span>
            <p>{{ options.autoContinue ? (options.scenario === 'commits' ? 'Коммиты будут созданы локально.' : options.scenario === 'push' ? 'После создания коммитов — push в origin.' : 'После создания коммитов — push и МР в целевую ветку.') : options.scenario === 'commits' ? 'Коммиты останутся локально после вашего подтверждения.' : options.scenario === 'push' ? 'После подтверждения коммиты отправятся в origin.' : 'После подтверждения — push и МР в целевую ветку.' }}</p>
          </div>
          <AppButton type="submit" variant="blue" block :disabled="!canStart" :title="startHint">{{ store.busy ? 'Запуск…' : (isMultitask ? 'Начать завершение репозитория' : 'Начать завершение') }}</AppButton>
        </div>
        <p v-if="startHint" class="fp-hint fp-warn" role="status">{{ startHint }}</p>
        <GitAgentNote />
      </div>
      <!-- A work is closed here too: without commits at all. -->
      <div v-if="closable && store.run?.status !== 'complete'" class="fp-close">
        <p>Или закройте работу без коммитов: изменения останутся в ветке как есть.</p>
        <AppButton type="button" size="sm" variant="subtle" @click="emit('close')">Закрыть работу</AppButton>
      </div>
    </form>

    <template v-if="showActiveRun">
      <ol class="fp-steps" :aria-label="'Этапы: ' + (scenarios[viewRun.scenario as keyof typeof scenarios] || viewRun.scenario)">
        <li v-for="(stage, index) in stageList" :key="stage" :class="stepState(index)" :aria-current="viewRun.stage === stage ? 'step' : undefined">
          <span class="fp-dot">{{ stepState(index) === 'done' ? '✓' : stepState(index) === 'error' ? '!' : index + 1 }}</span>{{ stages[stage] || stage }}
        </li>
      </ol>
      <p class="fp-status">
        <AppBadge dot  :tone="statusBadge">{{ statuses[viewRun.status] || viewRun.status }}</AppBadge>
        <span class="fp-muted">{{ statusHint }}</span>
      </p>
      <AppErrorNotice :key="viewRun.id" :message="viewRun.error" />
      <p v-if="viewRun.mr_url" class="fp-mr">МР: <a :href="viewRun.mr_url" target="_blank" rel="noopener">{{ viewRun.mr_url }}</a></p>

      <div v-if="viewRun.stage === 'confirmation'" class="fp-commits">
        <article v-for="(commit, index) in draft" :key="index" class="fp-commit" :class="{ over: dropTarget === index }" @dragover.prevent="dropTarget = index" @dragleave="dropTarget = null" @drop.prevent="drop($event, index)">
          <div class="fp-commit-head">
            <span class="fp-num">{{ index + 1 }}</span>
            <AppInput v-model="commit.title" block size="sm" aria-label="Заголовок коммита" :disabled="!editable" />
          </div>
          <AppTextarea v-if="viewRun.options.includeDescription" v-model="commit.body" block aria-label="Описание коммита" rows="2" :disabled="!editable" />
          <div v-for="path in commit.files" :key="path" class="fp-file" :class="{ selected: selected?.path === path }" :draggable="editable" @dragstart="drag($event, index, path)">
            <span v-if="editable" class="fp-grip" title="Перетащите файл в другой коммит">⋮⋮</span>
            <!-- A long path is cut from the folder side: the file name stays visible, the full path is in the hint. -->
            <AppButton variant="link" size="sm" type="button" start class="fp-path" :title="'Показать diff: ' + path" @click="selected = selected?.path === path ? null : { index, path }"><span class="fp-path-dir">{{ folderOf(path) }}</span><span class="fp-path-name">{{ nameOf(path) }}</span></AppButton>
            <AppSelect v-if="editable && draft.length > 1" class="fp-move" :model-value="String(index)" :options="draft.map((other, to) => ({ value: String(to), label: `→ ${to + 1}`, description: other.title }))" label="Перенести файл в коммит" title="Перенести файл в другой коммит" size="sm" @update:model-value="move(index, Number($event), path)" />
          </div>
          <div v-if="editable && (index > 0 || commit.files.length > 1)" class="fp-commit-actions">
            <AppButton variant="link" size="sm" v-if="index > 0" type="button"  @click="merge(index)">Объединить с предыдущим</AppButton>
            <AppButton variant="link" size="sm" v-if="commit.files.length > 1" type="button"  @click="split(index)">Разделить по файлам</AppButton>
          </div>
        </article>
        <div v-if="selected" class="fp-diff">
          <CommitDiff v-if="selectedCommit?.sha" :project-id="activeRunProjectId" :path="selected.path" :base="selectedBase" :end="selectedCommit.sha" :original-path="context?.changes.find(c => c.path === selected?.path)?.originalPath" :binary="context?.diffs[selected.path]?.includes('Binary files')" :deleted="context?.changes.find(c => c.path === selected?.path)?.status === 'D'" />
        </div>
      </div>
      <p v-if="dirty" class="fp-hint fp-warn">Diff показывает созданные коммиты. Сохраните состав, чтобы увидеть результат правок.</p>
      <div v-if="viewRun.scenario === 'full' && viewRun.stage === 'confirmation'" class="fp-mr-draft">
        <span class="fp-label">Merge request</span>
        <AppInput v-model="mrDraft.title" block size="sm" aria-label="Заголовок МР" placeholder="Заголовок МР" :disabled="!editable" />
        <AppTextarea v-model="mrDraft.description" block aria-label="Описание МР" rows="8" placeholder="Описание МР" :disabled="!editable" />
        <small>Создастся после push: {{ viewRun.options.targetBranch }} ← {{ viewRun.branch }}. Ревьюеров, исполнителей и остальное подставят настройки проекта.</small>
      </div>
      <div v-if="editable" class="fp-actions">
        <AppButton variant="ghost" size="sm" type="button"  :disabled="store.busy || !dirty && !mrDirty && !unsaved" :title="unsaved ? 'Создать коммиты заново' : undefined" @click="save">Сохранить</AppButton>
        <AppButton v-if="skippable" variant="ghost" size="sm" type="button" :disabled="store.busy" title="Создать коммиты, не запуская хуки репозитория" @click="saveWithoutHooks">Закоммитить без хуков</AppButton>
        <span class="fp-spacer" />
        <AppButton variant="blue" size="sm" type="button"  :disabled="store.busy || !!mrProblem" :title="mrProblem" @click="accept">Принять{{ viewRun.scenario === 'commits' ? '' : viewRun.scenario === 'full' ? ', push и МР' : ' и push' }}</AppButton>
      </div>
      <div v-if="viewRun.hook_changes?.length" class="fp-hook">
        <p>Хук репозитория изменил файлы после коммита. Если включить их в коммиты, коммиты пересоздадутся с результатом хука.</p>
        <AppButton variant="blue" size="sm" type="button" :disabled="store.busy" @click="adoptHookChanges">Включить изменения хука в коммиты</AppButton>
      </div>
      <div v-if="editable || viewRun.status === 'error' && viewRun.stage === 'commits'" class="fp-note">
        <AppTextarea v-model="note" block rows="2" :placeholder="retrying ? 'Замечание агенту для повторной попытки' : (viewRun.scenario === 'full' ? 'Попросить агента переделать коммиты или МР' : 'Попросить агента переделать коммиты')" @keydown.enter.ctrl.exact.prevent="askAgent" @keydown.meta.enter.exact.prevent="askAgent" />
        <AppButton variant="ghost" size="sm" type="button"  :disabled="store.busy || !retrying && !note.trim()" :title="retrying ? 'Ctrl+Enter. Замечание необязательно: без него агент просто повторит попытку' : 'Ctrl+Enter'" @click="askAgent">{{ retrying ? 'Повторить' : 'Попросить агента' }}</AppButton>
      </div>
      <div v-if="viewRun.status === 'error' || viewRun.stage !== 'mr'" class="fp-actions">
        <AppButton variant="ghost" size="sm" v-if="viewRun.status === 'error' && viewRun.stage === 'push'" type="button"  :disabled="store.busy" @click="accept">Повторить push</AppButton>
        <AppButton variant="ghost" size="sm" v-if="viewRun.status === 'error' && viewRun.stage === 'mr'" type="button"  :disabled="store.busy" @click="accept">Повторить создание МР</AppButton>
        <span class="fp-spacer" />
        <AppButton variant="ghost" size="sm" v-if="canCancel" type="button" :disabled="store.busy" title="Закрыть завершение, ничего не меняя в git; изменения останутся в рабочей папке" @click="cancelRun">Отменить завершение</AppButton>
        <AppButton variant="danger-ghost" size="sm" v-if="viewRun.stage !== 'mr'" type="button"  :disabled="store.busy || viewRun.stage === 'push' && viewRun.status === 'running'" title="Удалить коммиты этого завершения; изменения останутся в рабочей папке" @click="rollback">Откатить коммиты</AppButton>
      </div>
      <details v-if="viewRun.output" class="fp-log"><summary>Журнал git</summary><pre>{{ viewRun.output }}</pre></details>
    </template>
  </section>
</template>

<script setup lang="ts">
import AppBadge from '@shared/ui/AppBadge.vue'
import { AppCheckbox, AppRadioGroup, AppSelect, AppSwitch } from '@shared/ui'
import AppInput from '@shared/ui/AppInput.vue'
import AppTextarea from '@shared/ui/AppTextarea.vue'
import { tasksEndpoints } from '@features/tasks'
import { finishEndpoints, multitaskFinishEndpoints, finishApi } from '../api'
import { onMultitaskFinishUpdated } from '../events'

import { useDraft } from '@core/composables/useDraft'
import { computed, ref, watch, onBeforeUnmount } from 'vue'
import { useAppStore } from '@core/stores/app'
import { CommitDiff, CoauthorsField, GitAgentNote, useGitStore, useGitContext, gitApi, codeApi } from '@features/code'
import AppButton from '@shared/ui/AppButton.vue'
import AppErrorNotice from '@shared/ui/AppErrorNotice.vue'
import BranchNameInput from '@shared/ui/BranchNameInput.vue'
import BranchSelect from '@shared/ui/BranchSelect.vue'
import { FINISH_SCENARIOS } from '../finish-scenarios'
import { useFinishStore } from '../stores/finish'
import { scenarios, stages, statuses, type FinishFormOptions as FinishOptions, type FinishCommit, type FinishContext, type Scenario } from '../types'
import type { Task, Project, MultitaskRepo, MultitaskFinishRun, MultitaskFinishRepoPlan, FinishRun } from '@contracts'

/** «Завершение работ» in the right column of «Код»: defaults come from the project's git settings, the agent from the settings too. */
/** closable: the finish of a work, which can also just be closed from here. */
const props = defineProps<{
  projectId: string
  task?: { id: string; key: string } | null
  blocked?: string
  branch?: string | null
  workspaceId?: string
  closable?: boolean
  /** Multitask chain mode: configuration table, chain progress and active repo finish panel. */
  multitask?: {
    groupId: string
    parentTaskId: string
    repos: MultitaskRepo[]
    repo?: MultitaskRepo | null
    projects?: Project[]
    run?: MultitaskFinishRun | null
  } | null
}>()
const emit = defineEmits<{ attention: []; close: [] }>()
const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value))
const folderOf = (path: string) => path.slice(0, path.lastIndexOf('/') + 1)
const nameOf = (path: string) => path.slice(path.lastIndexOf('/') + 1)
const message = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause)).replace(/^Error:\s*/, '')
const app = useAppStore(), store = useFinishStore()
const git = typeof useGitContext === 'function' ? useGitContext() : useGitStore()
const localError = ref(''), branchesError = ref(''), refreshingBranches = ref(false)

// ── Multitask chain finish ───────────────────────────────────────────────
const isMultitask = computed(() => !!props.multitask)
const multiRepos = computed(() => [...(props.multitask?.repos ?? [])].sort((a, b) => a.stage_order - b.stage_order || a.position - b.position))
const multiOpenRepos = computed(() => multiRepos.value.filter(repo => repo.status !== 'closed' && !repo.child_task?.closed_at && repo.child_task?.status !== 'done'))
const multiProjects = computed(() => props.multitask?.projects ?? [])
type MultiScenario = 'full' | 'push' | 'commits' | 'skip'
interface MultiRepoConfig {
  scenario: MultiScenario
  target_branch: string
  commit_mode: 'split' | 'single'
  include_description: boolean
  auto_continue: boolean
  branches: string[]
  loaded: boolean
}
const multiScenarioOptions = [
  { value: 'full', label: FINISH_SCENARIOS.full.label, description: FINISH_SCENARIOS.full.hint },
  { value: 'push', label: FINISH_SCENARIOS.push.label, description: FINISH_SCENARIOS.push.hint },
  { value: 'commits', label: FINISH_SCENARIOS.commits.label, description: FINISH_SCENARIOS.commits.hint },
  { value: 'skip', label: 'Пропустить', description: 'Не завершать этот репозиторий в цепочке' },
]
const commitModeOptions = [
  { value: 'split', label: 'Разделить по смыслу' },
  { value: 'single', label: 'Всё одним коммитом' },
]
const multiConfigs = ref<Record<string, MultiRepoConfig>>({})
const multiCrossLink = ref(true)
const multiRun = ref<MultitaskFinishRun | null>(props.multitask?.run ?? null)
const multiBusy = ref(false)
let multiVersion = 0
let defaultsGeneration = 0
function projectOf(projectId: string) {
  return multiProjects.value.find(project => project.id === projectId) ?? null
}
function repoName(projectId: string): string {
  const project = projectOf(projectId)
  if (project?.name) return project.name
  const repo = multiRepos.value.find(candidate => candidate.project_id === projectId)
  return repo?.child_task?.title || repo?.child_task?.key || projectId
}
function repoKey(projectId: string): string {
  return projectOf(projectId)?.key ?? ''
}
function normalizeMultiScenario(value: unknown): MultiScenario {
  if (value === 'full' || value === 'push' || value === 'commits' || value === 'skip') return value
  if (value === 'nothing') return 'commits'
  return 'commits'
}
function defaultMultiConfig(repo: MultitaskRepo): MultiRepoConfig {
  const task = repo.child_task as Task & { target_branch?: string | null; base_branch?: string | null }
  return {
    scenario: 'commits',
    target_branch: (task?.target_branch || task?.base_branch || '').replace(/^origin\//, ''),
    commit_mode: 'split',
    include_description: false,
    auto_continue: true,
    branches: [],
    loaded: false,
  }
}
function configOf(repo: MultitaskRepo): MultiRepoConfig {
  return multiConfigs.value[repo.child_task_id] ?? defaultMultiConfig(repo)
}
function updateConfig(childTaskId: string, patch: Partial<MultiRepoConfig>) {
  const repo = multiRepos.value.find(candidate => candidate.child_task_id === childTaskId)
  const current = multiConfigs.value[childTaskId] ?? (repo ? defaultMultiConfig(repo) : undefined)
  if (!current) return
  multiConfigs.value = { ...multiConfigs.value, [childTaskId]: { ...current, ...patch } }
}
function targetOptions(repo: MultitaskRepo) {
  const config = configOf(repo)
  const names = [...new Set([...config.branches, config.target_branch].filter(Boolean))]
  return names.map(name => ({ value: name, label: `origin/${name}` }))
}
function hasCodeHost(repo: MultitaskRepo): boolean {
  const project = projectOf(repo.project_id) as (Project & { connection_id?: string | null }) | null
  if (!project || !('connection_id' in project)) return true
  const group = projectOf(props.multitask?.groupId ?? '') as (Project & { connection_id?: string | null }) | null
  return !!(project.connection_id || group?.connection_id)
}
async function loadRepoDefaults(repo: MultitaskRepo, generation: number) {
  const id = repo.child_task_id
  const settingsRequest = typeof gitApi?.settings === 'function'
    ? gitApi.settings(repo.project_id, repo.workspace?.id).catch(() => null)
    : Promise.resolve(null)
  const branchesRequest = typeof gitApi?.branches === 'function'
    ? gitApi.branches(repo.project_id, repo.workspace?.id).catch(() => [])
    : Promise.resolve([])
  const changesRequest = typeof codeApi?.changes === 'function'
    ? codeApi.changes(repo.project_id, undefined, repo.workspace?.id).catch(() => null)
    : Promise.resolve(null)
  const repositoryRequest = typeof gitApi?.repository === 'function'
    ? gitApi.repository(repo.project_id, repo.workspace?.id).catch(() => null)
    : Promise.resolve(null)
  const [settings, branches, changes, repository] = await Promise.all([settingsRequest, branchesRequest, changesRequest, repositoryRequest])
  if (generation !== defaultsGeneration || !multiOpenRepos.value.some(candidate => candidate.child_task_id === id)) return
  const current = multiConfigs.value[id] ?? defaultMultiConfig(repo)
  if (current.loaded) return
  const values = (settings ?? {}) as { finish_scenario?: string; base_branch?: string; include_description?: boolean }
  const task = repo.child_task as (Task & { target_branch?: string | null; base_branch?: string | null; finish_scenario?: string | null; base_commit?: string | null })
  const repoState = repository as { upstream?: string | null; ahead?: number; head?: string | null } | null
  const hasLocalCommits = !!repoState && (
    (repoState.ahead ?? 0) > 0
    || (!!repoState.head && !!task?.base_commit && repoState.head !== task.base_commit)
  )
  let scenario = normalizeMultiScenario(task?.finish_scenario ?? values.finish_scenario)
  // Skip only a repository with neither uncommitted changes nor local commits to push or open an MR for.
  if (Array.isArray(changes) && changes.length === 0 && !hasLocalCommits) scenario = 'skip'
  else if (scenario === 'full' && !hasCodeHost(repo)) scenario = values.finish_scenario === 'push' ? 'push' : 'commits'
  const target = (task?.target_branch || task?.base_branch || values.base_branch || '').replace(/^origin\//, '')
  const branchNames = [...new Set([
    target,
    values.base_branch ? values.base_branch.replace(/^origin\//, '') : '',
    ...(Array.isArray(branches) ? branches : []).map(branch => String((branch as { name?: string })?.name ?? '').replace(/^origin\//, '')),
  ].filter(Boolean))] as string[]
  multiConfigs.value = {
    ...multiConfigs.value,
    [id]: {
      scenario,
      target_branch: target,
      commit_mode: 'split',
      include_description: !!values.include_description,
      auto_continue: true,
      branches: branchNames,
      loaded: true,
    },
  }
}
watch(() => [
  props.multitask?.groupId ?? '',
  props.multitask?.parentTaskId ?? '',
  multiOpenRepos.value.map(repo => `${repo.child_task_id}:${repo.project_id}:${repo.workspace?.id ?? ''}`).join('|'),
], () => {
  const generation = ++defaultsGeneration
  if (!isMultitask.value) { multiConfigs.value = {}; return }
  const next: Record<string, MultiRepoConfig> = {}
  for (const repo of multiOpenRepos.value) next[repo.child_task_id] = multiConfigs.value[repo.child_task_id] ?? defaultMultiConfig(repo)
  multiConfigs.value = next
  for (const repo of multiOpenRepos.value) if (!next[repo.child_task_id].loaded) void loadRepoDefaults(repo, generation)
}, { immediate: true })
async function loadMultiRun() {
  if (!isMultitask.value || !props.multitask || typeof multitaskFinishEndpoints?.get !== 'function') return
  const version = ++multiVersion
  try {
    const run = await multitaskFinishEndpoints.get({ params: { groupId: props.multitask.groupId, taskId: props.multitask.parentTaskId } })
    if (version === multiVersion) multiRun.value = run ?? null
  } catch (cause) {
    if (version === multiVersion) localError.value = message(cause)
  }
}
watch(() => [isMultitask.value, props.multitask?.groupId, props.multitask?.parentTaskId] as const, () => {
  multiVersion++
  multiRun.value = props.multitask?.run ?? null
  if (isMultitask.value) void loadMultiRun()
}, { immediate: true })
watch(() => props.multitask?.run, run => { if (run !== undefined) multiRun.value = run })
const stopMultiEventsRef = ref<(() => void) | null>(null)
function subscribeMultiEvents() {
  if (stopMultiEventsRef.value || !isMultitask.value || typeof onMultitaskFinishUpdated !== 'function') return
  try {
    stopMultiEventsRef.value = onMultitaskFinishUpdated(event => {
      if (props.multitask && event.taskId === props.multitask.parentTaskId) multiRun.value = event.run
    })
  } catch { stopMultiEventsRef.value = null }
}
function unsubscribeMultiEvents() {
  stopMultiEventsRef.value?.()
  stopMultiEventsRef.value = null
}
watch(() => isMultitask.value, active => {
  if (active) subscribeMultiEvents()
  else unsubscribeMultiEvents()
}, { immediate: true })
const multiFinished = computed(() => !!multiRun.value && ['complete', 'cancelled'].includes(multiRun.value.status))
const multiActive = computed(() => multiRun.value && !multiFinished.value ? multiRun.value : null)
const activeMultiItem = computed(() => {
  const run = multiActive.value
  if (!run) return null
  return run.items[run.current_index] ?? run.items.find(item => ['waiting', 'error', 'running'].includes(item.status)) ?? null
})
const activeMultiRepo = computed(() => {
  const item = activeMultiItem.value
  if (!item) return null
  return multiRepos.value.find(repo => repo.child_task_id === item.child_task_id) ?? null
})
const chainProgress = computed(() => (multiRun.value?.items?.length ? multiRun.value.items.map((_, index) => index + 1).join(' → ') : ''))
const chainStatusLabel = computed(() => ({ running: 'Выполняется', waiting: 'Пауза', error: 'Ошибка', complete: 'Завершено', cancelled: 'Отменено' } as Record<string, string>)[multiRun.value?.status ?? ''] ?? '')
const chainTone = computed(() => ({ running: 'progress', waiting: 'warning', error: 'danger', complete: 'done', cancelled: 'neutral' } as Record<string, string>)[multiRun.value?.status ?? ''] ?? 'neutral')
const chainItemLabel = (status: string) => ({ queued: 'В очереди', running: 'Выполняется', waiting: 'Ждёт', error: 'Ошибка', complete: 'Готово', skipped: 'Пропущен', cancelled: 'Отменено' } as Record<string, string>)[status] ?? status
const chainItemTone = (status: string) => ({ queued: 'neutral', running: 'progress', waiting: 'warning', error: 'danger', complete: 'done', skipped: 'neutral', cancelled: 'neutral' } as Record<string, string>)[status] ?? 'neutral'
const chainPauseText = computed(() => {
  const run = multiRun.value, item = activeMultiItem.value
  if (!run) return ''
  if (run.status === 'waiting') return `Завершение приостановлено на репозитории ${item ? repoName(item.project_id) : ''}. Подтвердите действия и продолжите цепочку.`
  if (run.status === 'error') return `Ошибка завершения репозитория ${item ? repoName(item.project_id) : ''}. Исправьте причину и продолжите цепочку.`
  return ''
})
const chainActive = computed(() => isMultitask.value && !!multiActive.value)
const selectedRepoOpen = computed(() => {
  const repo = props.multitask?.repo
  if (!repo) return false
  return repo.status !== 'closed' && !repo.child_task?.closed_at && repo.child_task?.status !== 'done'
})
const showSingleForm = computed(() => {
  if (chainActive.value) return false
  if (!isMultitask.value) return !store.run || finished.value
  return selectedRepoOpen.value && (!store.run || finished.value)
})
const showMultiConfig = computed(() => isMultitask.value && (!multiRun.value || multiFinished.value))
const multiStartHint = computed(() => {
  if (!multiOpenRepos.value.length) return 'Нет открытых репозиториев для завершения'
  const blocked = multiOpenRepos.value.find(repo => repo.stale || (!repo.approved && repo.status === 'pending'))
  return blocked ? 'Есть неодобренные или устаревшие репозитории: сначала одобрите их слева' : ''
})
const canStartMulti = computed(() => !multiBusy.value && multiOpenRepos.value.length > 0)
async function startMultitask() {
  if (!isMultitask.value || !props.multitask || !canStartMulti.value) return
  multiBusy.value = true; localError.value = ''
  try {
    const plans: MultitaskFinishRepoPlan[] = multiOpenRepos.value.map(repo => {
      const config = configOf(repo)
      return {
        child_task_id: repo.child_task_id,
        project_id: repo.project_id,
        scenario: config.scenario,
        target_branch: config.target_branch.trim().replace(/^origin\//, ''),
        commit_mode: config.commit_mode,
        include_description: config.include_description,
        auto_continue: config.auto_continue,
      }
    })
    const run = await multitaskFinishEndpoints.start({
      params: { groupId: props.multitask.groupId, taskId: props.multitask.parentTaskId },
      body: { cross_link_mrs: multiCrossLink.value, repos: plans },
    })
    multiRun.value = run
  } catch (cause) { localError.value = message(cause) }
  finally { multiBusy.value = false }
}
async function continueMulti() {
  if (!props.multitask || !multiRun.value || multiBusy.value) return
  multiBusy.value = true; localError.value = ''
  try {
    const run = await multitaskFinishEndpoints.continue({
      params: { groupId: props.multitask.groupId, taskId: props.multitask.parentTaskId, runId: multiRun.value.id },
    })
    if (run) multiRun.value = run
  } catch (cause) { localError.value = message(cause) }
  finally { multiBusy.value = false }
}
const activeRunProjectId = computed(() => chainActive.value
  ? (activeMultiRepo.value?.project_id ?? activeMultiItem.value?.project_id ?? props.projectId)
  : props.projectId)
const activeRunTask = computed<{ id: string; key: string } | null>(() => chainActive.value
  ? (activeMultiRepo.value ? { id: activeMultiRepo.value.child_task_id, key: activeMultiRepo.value.child_task.key } : activeMultiItem.value ? { id: activeMultiItem.value.child_task_id, key: activeMultiItem.value.child_task_id } : null)
  : (props.task ?? null))
const activeRunWorkspaceId = computed(() => chainActive.value ? activeMultiRepo.value?.workspace?.id : props.workspaceId)
const activeRunBranch = computed(() => chainActive.value ? activeMultiRepo.value?.workspace?.branch ?? null : props.branch ?? null)
function finishOwnerKey(): string {
  if (chainActive.value) return `task:${activeRunTask.value?.id ?? 'multitask'}:finish:${activeRunWorkspaceId.value ?? 'main'}`
  return `task:${props.task?.id ?? 'project-' + props.projectId}:finish:${props.workspaceId ?? 'main'}`
}
function hydrateFinishRun(projectId: string, workspaceId: string | undefined, run: FinishRun) {
  try {
    store.projectId = projectId
    store.scope = workspaceId ?? ''
    store.runs = { ...(store.runs ?? {}), [workspaceId ?? '']: run }
    store.error = ''
  } catch { /* the store keeps its own snapshot */ }
}
const showActiveRun = computed(() => {
  if (chainActive.value) {
    const item = activeMultiItem.value, run = store.run
    if (!item || !run) return false
    if (item.finish_run_id && run.id !== item.finish_run_id) return false
    return !['complete', 'cancelled'].includes(run.status)
  }
  return !!store.run && !finished.value
})
const scenarioOptions = (['commits', 'push', 'full'] as const).map(value => ({ value, ...FINISH_SCENARIOS[value] }))
const options = useDraft<FinishOptions>(() => `${finishOwnerKey()}:options`, () => ({ scenario: 'commits', autoContinue: true, commitMode: 'split', includeDescription: false, includeCoauthors: false, coauthors: [], targetBranch: '' }))
const switching = ref(false), switchBusy = ref(false), switchError = ref(''), baseBranch = ref('')
const branchOptions = computed(() => git.branches.map(b => ({ value: b.name, label: b.name })))
/** The picked branch becomes the working one: no extra new branch on top of it. */
async function switchTo(name: string) {
  if (!name || name === git.repository?.branch || switchBusy.value) return
  switchBusy.value = true; switchError.value = ''
  try { await git.run('switch', { branch: name }); newBranch.value = false; switching.value = false }
  catch (cause) { switchError.value = message(cause) }
  finally { switchBusy.value = false }
}
const newBranch = ref(false), branchName = useDraft(() => `${finishOwnerKey()}:branchName`, () => '')
const prefixes = computed(() => git.settings?.branch_prefixes ?? [])
/** A workspace has its own branch: it is published when origin has a branch of that name. */
const published = computed(() => activeRunWorkspaceId.value ? !!activeRunBranch.value && git.branches.some(b => b.remote && b.name === 'origin/' + activeRunBranch.value) : !!git.repository?.upstream)
/** Only origin branches can be MR targets; the host API expects their unprefixed names. */
const targets = computed(() => {
  const names = [...new Set(git.branches.filter(b => b.remote).map(b => b.name.replace(/^origin\//, '')))].filter(name => name !== 'HEAD')
  const wanted = options.value.targetBranch
  return wanted && !names.includes(wanted) ? [wanted, ...names] : names
})
const sameBranch = computed(() => !!props.branch && props.branch === options.value.targetBranch.replace(/^origin\//, ''))
const mrDefaults = computed(() => {
  const s = git.settings
  if (!s) return ''
  const parts = [s.mr_reviewers.length ? 'ревьюеры: ' + s.mr_reviewers.length : 'без ревьюеров', s.mr_assignees?.length ? 'исполнители: ' + s.mr_assignees.length : '', s.mr_squash ? 'squash' : '', s.mr_remove_branch ? 'удалить ветку после слияния' : ''].filter(Boolean)
  return 'Из настроек проекта: ' + parts.join(', ') + '. Заголовок и описание напишет агент.'
})
const needsBranchName = computed(() => !props.workspaceId && (newBranch.value || sameBranch.value))
const branchPlaceholder = computed(() => git.repository ? 'Ветка не выбрана' : git.error ? 'Ветка недоступна' : 'Загрузка ветки…')
const startHint = computed(() => props.blocked || (!git.repository ? (git.error || 'Загрузка данных Git…')
  : !git.repository.branch ? 'Git находится вне ветки. Выберите рабочую ветку на вкладке «Код».'
  : !git.repository.head ? 'Для завершения нужен исходный коммит в рабочей ветке.'
  : !git.settings?.agent ? 'Выберите агента для коммитов и МР в настройках'
  : options.value.scenario === 'full' && !options.value.targetBranch ? 'Выберите целевую ветку МР'
  : props.workspaceId && sameBranch.value ? 'Ветка работы совпадает с целевой'
  : needsBranchName.value && (!branchName.value.trim() || branchName.value.endsWith('/')) ? 'Введите имя новой ветки' : ''))
const canStart = computed(() => !store.busy && !startHint.value)

const draft = useDraft<FinishCommit[]>(() => `${finishOwnerKey()}:draft`, () => []), note = useDraft(() => `${finishOwnerKey()}:note`, () => ''), selected = ref<{ index: number; path: string } | null>(null), context = ref<FinishContext>()
const dropTarget = ref<number | null>(null)
const finished = computed(() => !!store.run && ['complete', 'cancelled'].includes(store.run.status))
const viewRun = computed<FinishRun>(() => store.run as FinishRun)
const stageList = computed(() => store.run ? ['branch', 'commits', ...(store.run.options.autoContinue ? [] : ['confirmation']), ...(store.run.scenario === 'commits' ? [] : ['push']), ...(store.run.scenario === 'full' ? ['mr'] : []), 'done'] : [])
function stepState(index: number) {
  const run = store.run!, current = stageList.value.indexOf(run.stage)
  if (run.status === 'complete' || index < current) return 'done'
  if (index > current) return 'pending'
  return run.status === 'error' ? 'error' : run.status === 'waiting' ? 'waiting' : run.status === 'cancelled' ? 'pending' : 'current'
}
const statusBadge = computed(() => ({ running: 'progress', waiting: 'open', error: 'danger', complete: 'done' } as Record<string, string>)[store.run?.status ?? ''] ?? 'neutral')
const statusHint = computed(() => {
  const run = store.run
  if (!run) return ''
  if (run.status === 'waiting' && run.stage === 'confirmation') return 'Проверьте коммиты' + (run.scenario === 'full' ? ' и МР' : '') + ': поправьте тексты, перенесите файлы или попросите агента переделать.'
  if (run.status === 'running' && run.stage === 'commits') return run.options.commitMode === 'single' ? 'Агент оформляет коммит…' : 'Агент разбивает изменения на коммиты…'
  if (run.status === 'running' && run.stage === 'push') return 'Отправка в origin…'
  if (run.status === 'running' && run.stage === 'mr') return 'Создание МР…'
  return ''
})
const selectedCommit = computed(() => selected.value ? store.run?.commits.find(c => c.files.includes(selected.value!.path)) : undefined)
const selectedBase = computed(() => {
  const index = store.run?.commits.findIndex(c => c.files.includes(selected.value?.path ?? '')) ?? -1
  return (index > 0 ? store.run?.commits[index - 1]?.sha : store.run?.base_head) ?? 'HEAD'
})
const editable = computed(() => store.run?.stage === 'confirmation' && ['waiting', 'error'].includes(store.run.status))
/** Commits that were proposed but not created (git rejected one): saving recreates them. */
const unsaved = computed(() => !!store.run?.commits.some(commit => !commit.sha))
/** After a failure the agent can simply try again, a note only asks it for changes. */
const retrying = computed(() => store.run?.status === 'error')
/** Skipping the hooks is offered only for a commit that failed, never when a hook changed files (they did run). */
const skippable = computed(() => store.run?.status === 'error' && store.run.stage === 'confirmation' && !store.run.hook_changes?.length)
const canCancel = computed(() => !!store.run && !(['push', 'mr'].includes(store.run.stage) && store.run.status === 'running'))
const clean = (list: FinishCommit[]) => JSON.stringify(list.map(({ files, title, body }) => ({ files, title, body })))
const dirty = computed(() => clean(draft.value) !== clean(store.run?.commits ?? []))
// The MR text of a full cycle is confirmed and edited together with the commits.
const mrDraft = useDraft(() => `${finishOwnerKey()}:mrDraft`, () => ({ title: '', description: '' }))
const mrDirty = computed(() => store.run?.scenario === 'full' && (mrDraft.value.title !== (store.run.mr_draft?.title ?? '') || mrDraft.value.description !== (store.run.mr_draft?.description ?? '')))
const mrProblem = computed(() => store.run?.scenario === 'full' && store.run.stage === 'confirmation' && (!mrDraft.value.title.trim() || /[\r\n]/.test(mrDraft.value.title)) ? 'Заголовок МР — одна непустая строка' : '')
const mrSource = useDraft(() => `${finishOwnerKey()}:mr-source`, () => ({ initialized: false, text: '' }))
watch(() => store.run?.mr_draft, value => {
  const next = { title: value?.title ?? '', description: value?.description ?? '' }
  if (!mrSource.value.initialized || JSON.stringify(mrDraft.value) === mrSource.value.text) mrDraft.value = next
  mrSource.value = { initialized: true, text: JSON.stringify(next) }
}, { immediate: true })

// The task may pin its own scenario and target; otherwise the project's settings decide.
const taskData = ref<Task | null>(null)
const defaultsApplied = useDraft(() => `${finishOwnerKey()}:defaults`, () => false)
function applyDefaults() {
  if (defaultsApplied.value) return
  const s = git.settings
  if (!s) return
  defaultsApplied.value = true
  const scenario = (taskData.value?.finish_scenario ?? s.finish_scenario) as Scenario
  options.value = {
    ...options.value, scenario: scenario === 'nothing' ? 'commits' : scenario, includeDescription: s.include_description,
    targetBranch: (taskData.value?.target_branch || taskData.value?.base_branch || s.base_branch || ['main', 'master'].find(name => git.branches.some(b => b.name === 'origin/' + name)) || '').replace(/^origin\//, ''),
  }
  branchName.value = (s.branch_prefixes[0] ? s.branch_prefixes[0] + '/' : '') + (activeRunTask.value?.key ?? props.task?.key ?? '')
}
let generation = 0
onBeforeUnmount(() => { generation++; unsubscribeMultiEvents() })
watch(() => [
  activeRunProjectId.value,
  activeRunTask.value?.id,
  activeRunWorkspaceId.value,
  isMultitask.value ? chainActive.value : false,
  isMultitask.value ? multiActive.value?.id : '',
  isMultitask.value ? activeMultiItem.value?.child_task_id : '',
  isMultitask.value ? activeMultiItem.value?.finish_run_id : '',
  isMultitask.value ? activeMultiItem.value?.finish_run?.updated_at : '',
] as const, async () => {
  const mine = ++generation; localError.value = ''; selected.value = null; context.value = undefined; taskData.value = null; newBranch.value = false
  if (chainActive.value && (!multiActive.value || !activeRunTask.value)) return
  if (isMultitask.value && !chainActive.value && !selectedRepoOpen.value) return
  const projectId = activeRunProjectId.value, task = activeRunTask.value, workspaceId = activeRunWorkspaceId.value
  try {
    const p = encodeURIComponent(projectId)
    taskData.value = task ? await tasksEndpoints.getProjectsByProjectIdTasksByTaskId({ params: { projectId: p, taskId: task.id } }) : null
    if (mine !== generation) return
    applyDefaults()
    if (chainActive.value) {
      const activeItem = activeMultiItem.value
      let id: string | undefined
      if (activeItem?.finish_run_id) id = activeItem.finish_run_id
      else if (task) { const state = await finishEndpoints.getProjectsByProjectIdFinishTaskByTaskId({ params: { projectId: p, taskId: task.id } }); id = state?.id }
      if (mine !== generation) return
      if (activeItem?.finish_run && activeItem.finish_run_id && activeItem.finish_run_id === id) hydrateFinishRun(projectId, workspaceId, activeItem.finish_run)
      else await store.load(projectId, id, workspaceId)
      return
    }
    let id: string | undefined
    if (task) {
      const state = await finishEndpoints.getProjectsByProjectIdFinishTaskByTaskId({ params: { projectId: p, taskId: task.id } })
      id = state?.id
    }
    if (mine !== generation) return
    await store.load(projectId, id, workspaceId)
  } catch (cause) { if (mine === generation) localError.value = message(cause) }
}, { immediate: true })
async function refreshBranches() {
  if (refreshingBranches.value) return
  const mine = generation, projectId = props.projectId
  refreshingBranches.value = true; branchesError.value = ''
  try {
    const refs = await git.refreshBranches()
    if (mine === generation && projectId === git.projectId) {
      git.branches = refs
      if (!options.value.targetBranch) options.value.targetBranch = ['main', 'master'].find(name => refs.some(b => b.name === 'origin/' + name)) ?? ''
    }
  } catch (cause) { if (mine === generation) branchesError.value = message(cause) }
  finally { if (mine === generation) refreshingBranches.value = false }
}
watch(() => options.value.scenario, scenario => { if (scenario === 'full') void refreshBranches() }, { immediate: true })
// The git store loads the settings by itself; the form picks them up once they arrive.
watch(() => git.settings, (value, previous) => { if (value && !previous) applyDefaults() })
watch(() => store.run?.commits, (commits, previous) => { if (clean(draft.value) === clean(previous ?? []) || !draft.value.length) draft.value = copy(commits ?? []) }, { deep: true })
// Immediate: without a task the run can be loaded before this watcher is set up.
watch(() => store.run?.id, async id => {
  if (!draft.value.length) draft.value = copy(store.run?.commits ?? [])
  if (!id) return
  try { const value = await finishApi.context(activeRunProjectId.value, id, activeRunWorkspaceId.value); if (store.run?.id === id) context.value = value } catch (cause) { localError.value = message(cause) }
}, { immediate: true })
// A run that needs the user brings its tab forward.
watch(() => store.run?.status, status => { if (status === 'waiting' || status === 'error') emit('attention') }, { immediate: true })


async function start() {
  if (!canStart.value) return
  try {
    await store.start({ ...options.value, includeCoauthors: options.value.coauthors.length > 0, task_id: props.task?.id, branchName: needsBranchName.value ? branchName.value.trim() : undefined, baseBranch: needsBranchName.value && baseBranch.value ? baseBranch.value : undefined })
    draft.value = copy(store.run?.commits ?? [])
  } catch { /* store error */ }
}
function move(from: number, to: number, path: string) { if (!editable.value || from === to || !draft.value[from]?.files.includes(path) || !draft.value[to]) return; draft.value[from].files = draft.value[from].files.filter(f => f !== path); draft.value[to].files.push(path); draft.value = draft.value.filter(c => c.files.length) }
function drag(event: DragEvent, index: number, path: string) { event.dataTransfer?.setData('application/plangent-file', JSON.stringify({ index, path })) }
function drop(event: DragEvent, to: number) { dropTarget.value = null; try { const data = JSON.parse(event.dataTransfer?.getData('application/plangent-file') || ''); move(data.index, to, data.path) } catch { /* foreign drag */ } }
function merge(index: number) { const c = draft.value[index]; draft.value[index - 1].files.push(...c.files); draft.value.splice(index, 1) }
function split(index: number) { const c = draft.value[index]; draft.value.splice(index, 1, ...c.files.map(path => ({ title: c.title, body: c.body, files: [path] }))) }
async function save() {
  try {
    if (dirty.value || unsaved.value) { await store.save(draft.value.map(({ files, title, body }) => ({ files, title, body }))); draft.value = copy(store.run?.commits ?? []) }
    if (mrDirty.value) await store.saveMr({ title: mrDraft.value.title.trim(), description: mrDraft.value.description })
  } catch { /* store error */ }
}
async function saveWithoutHooks() {
  if (!await app.confirm('Создать коммиты, не запуская хуки репозитория? Проверки команды (формат сообщения, линтеры) будут пропущены.', { confirmLabel: 'Закоммитить без хуков', danger: true })) return
  try {
    await store.save(draft.value.map(({ files, title, body }) => ({ files, title, body })), true)
    draft.value = copy(store.run?.commits ?? [])
    if (mrDirty.value) await store.saveMr({ title: mrDraft.value.title.trim(), description: mrDraft.value.description })
  } catch { /* store error */ }
}
const adoptHookChanges = () => act('adopt-hook-changes')
async function cancelRun() {
  const made = store.run?.commits.some(commit => commit.sha)
  const text = made ? 'Отменить завершение? Созданные коммиты останутся в ветке (чтобы убрать их, нажмите «Откатить коммиты»), изменения файлов не пропадут.'
    : 'Отменить завершение? Git не изменится, изменения останутся в рабочей папке.'
  if (await app.confirm(text, { confirmLabel: 'Отменить завершение', danger: true })) await act('cancel')
}
async function act(name: string, data: object = {}) { try { await store.action(name, data); if (name === 'revise') note.value = '' } catch { /* store error */ } }
function askAgent() { if (!store.busy && (retrying.value || note.value.trim())) void act('revise', { note: note.value }) }
async function accept() {
  if (store.run?.scenario !== 'commits' && !await app.confirm('Принять коммиты, отправить их в origin' + (store.run?.scenario === 'full' ? ' и создать МР?' : '?') + (published.value ? '' : ' Ветка будет опубликована.'), { confirmLabel: store.run?.scenario === 'full' ? 'Принять, push и МР' : 'Принять и push' })) return
  if (dirty.value || mrDirty.value || unsaved.value || store.run?.status === 'error' && store.run.stage === 'confirmation') { await save(); if (store.error) return }
  await act('accept')
}
async function rollback() { if (await app.confirm('Откатить коммиты этого завершения? Изменения файлов останутся в рабочей папке.', { confirmLabel: 'Откатить коммиты', danger: true })) await act('rollback', { confirmed: true }) }
</script>

<style scoped>
.finish { container-type: inline-size; display: flex; flex-direction: column; gap: 14px; padding: 14px; font-size: var(--fs-md); }
.fp-form { display: flex; flex-direction: column; gap: 16px; }
.fp-last { font-size: var(--fs-sm); color: var(--text-muted); }
.fp-last a, .fp-mr a { color: var(--blue-hover); overflow-wrap: anywhere; }
.fp-field { display: flex; flex-direction: column; gap: 6px; min-width: 0; margin: 0; padding: 0; border: none; }
.fp-field legend, .fp-label { margin-bottom: 2px; padding: 0; font-size: var(--fs-md); font-weight: 500; color: var(--text); }
.fp-field small { font-size: var(--fs-xs); line-height: 1.4; color: var(--text-faint); }
.fp-choice { display: flex; align-items: flex-start; gap: 8px; cursor: pointer; }
.fp-choice input { margin: 2px 0 0; accent-color: var(--blue); }
.fp-choice > span { display: flex; flex-direction: column; gap: 1px; }
.fp-choice-label { color: var(--text); }
.fp-check { display: inline-flex; align-items: center; gap: 8px; color: var(--text); cursor: pointer; }
.fp-check input { margin: 0; accent-color: var(--blue); }
.fp-branch { display: flex; align-items: center; gap: 6px; min-width: 0; }
.fp-branch-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; }
.fp-tag { flex-shrink: 0; padding: 0 6px; font-size: var(--fs-xs); color: var(--warning-text); background: var(--warning-soft); border-radius: var(--radius-pill); }
.fp-link { flex-shrink: 0; padding: 0; font: inherit; font-size: var(--fs-sm); color: var(--blue-hover); background: none; border: none; cursor: pointer; }
.fp-link:hover { text-decoration: underline; }
.control { width: 100%; }
textarea.control { height: auto; padding: 6px 10px; resize: vertical; line-height: 1.45; }
.fp-footer { display: flex; flex-direction: column; gap: 8px; padding-top: 12px; border-top: 1px solid var(--border); }
.fp-actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.fp-spacer { flex: 1; }
.fp-muted { color: var(--text-muted); }
.fp-hint { font-size: var(--fs-sm); color: var(--text-faint); }
.fp-warn { color: var(--warning-text); }
.fp-steps { display: flex; flex-wrap: wrap; gap: 4px 14px; list-style: none; }
.fp-steps li { display: inline-flex; align-items: center; gap: 6px; color: var(--text-faint); }
.fp-dot { display: inline-flex; align-items: center; justify-content: center; width: 18px; height: 18px; font-size: var(--fs-xs); font-weight: 600; border-radius: var(--radius-round); border: 1px solid var(--border-strong); }
.fp-steps .done { color: var(--text-muted); } .fp-steps .done .fp-dot { color: var(--accent-hover); border-color: var(--accent-soft); background: var(--accent-soft); }
.fp-steps .current { color: var(--text); font-weight: 600; } .fp-steps .current .fp-dot { color: var(--warning-text); border-color: var(--warning); }
.fp-steps .waiting { color: var(--text); font-weight: 600; } .fp-steps .waiting .fp-dot { color: var(--on-accent); border-color: var(--blue); background: var(--blue); }
.fp-steps .error { color: var(--danger-hover); font-weight: 600; } .fp-steps .error .fp-dot { color: var(--on-accent); border-color: var(--danger); background: var(--danger); }
.fp-status { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.fp-commits { display: flex; flex-direction: column; gap: 8px; min-width: 0; }
.fp-commit { display: flex; flex-direction: column; gap: 6px; min-width: 0; padding: 8px; border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg2); transition: border-color var(--motion-fast), background var(--motion-fast); }
.fp-commit.over { border-color: var(--blue-hover); background: var(--blue-soft); }
.fp-commit-head { display: flex; align-items: center; gap: 6px; min-width: 0; }
.fp-num { flex-shrink: 0; width: 18px; text-align: center; font-weight: 600; color: var(--text-faint); }
.fp-file { display: flex; align-items: center; gap: 4px; min-width: 0; padding: 1px 4px; border-radius: var(--radius-sm); }
.fp-file.selected { background: var(--blue-soft); }
.fp-grip { flex-shrink: 0; cursor: grab; font-size: var(--fs-xs); color: var(--text-faint); user-select: none; }
.fp-path { flex: 1 1 auto; min-width: 0; max-width: 100%; }
.fp-path-dir, .fp-path-name { font-family: var(--font-mono); font-size: var(--fs-sm); white-space: nowrap; }
.fp-path-dir { min-width: 0; overflow: hidden; text-overflow: ellipsis; color: var(--text-faint); }
.fp-path-name { flex-shrink: 0; }
.fp-move { flex-shrink: 0; }
.fp-commit-actions { display: flex; gap: 12px; flex-wrap: wrap; }
.fp-diff { height: 360px; min-width: 0; border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; background: var(--bg); }
.fp-mr-draft { display: flex; flex-direction: column; gap: 6px; padding: 8px; border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg2); }
.fp-mr-draft small { font-size: var(--fs-xs); color: var(--text-faint); }
.fp-note { display: flex; flex-direction: column; gap: 6px; align-items: flex-end; }
.fp-hook { display: flex; flex-direction: column; align-items: flex-start; gap: 6px; padding: 8px; border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg2); }
.fp-hook p { margin: 0; font-size: var(--fs-sm); color: var(--text-muted); }
.fp-log summary { cursor: pointer; color: var(--text-muted); }
.fp-log pre { margin-top: 6px; padding: 6px 8px; white-space: pre-wrap; overflow-wrap: anywhere; max-height: 200px; overflow: auto; font-size: var(--fs-sm); background: var(--bg2); border-radius: var(--radius-sm); }

.fp-heading h2 { margin: 0 0 6px; font-size: var(--fs-2xl); font-weight: 600; letter-spacing: -.3px; }
.fp-heading p { color: var(--text-muted); line-height: 1.6; }
.fp-scenarios legend { margin-bottom: 10px; }
.fp-scenario-grid { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 10px; }
.fp-scenario { position: relative; display: flex; flex-direction: column; gap: 6px; min-width: 0; padding: 12px 34px 12px 12px; border: 1px solid var(--border); border-radius: var(--radius-lg); background: var(--bg2); cursor: pointer; transition: border-color var(--motion-modal), background var(--motion-modal); }
.fp-scenario:hover { border-color: var(--border-strong); background: var(--bg3); }
.fp-scenario.active { border-color: var(--blue); background: var(--blue-soft); }
.fp-scenario:has(input:focus-visible) { outline: 2px solid var(--blue-hover); outline-offset: 3px; }
.fp-scenario-top { position: absolute; right: 12px; top: 15px; display: flex; align-items: center; }
.fp-scenario-icon { display: none; }
.fp-scenario.active .fp-scenario-icon { color: var(--blue-hover); background: var(--blue-soft); }
.fp-scenario input { accent-color: var(--blue); }
.fp-scenario .fp-choice-label { font-size: var(--fs-base); font-weight: 600; }
.fp-form small { font-size: var(--fs-sm); line-height: 1.5; color: var(--text-muted); }
.fp-settings { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; align-items: stretch; }
.fp-card { padding: 14px; gap: 8px; border: 1px solid var(--border); border-radius: var(--radius-lg); background: var(--bg2); }
.fp-card .fp-label { font-size: var(--fs-md); font-weight: 600; margin-bottom: 4px; }
.fp-card .fp-choice { padding: 4px 0; }
.fp-choice > span { min-width: 0; gap: 4px; }
.fp-extras { display: flex; flex-wrap: wrap; align-items: center; gap: 10px 16px; padding-top: 10px; margin-top: 2px; border-top: 1px solid var(--border); }
.fp-caption { font-size: var(--fs-sm); color: var(--text-muted); }
.fp-branch { padding: 9px 10px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg); }
.fp-branch-name { flex: 1; font-family: var(--font-mono); font-size: var(--fs-sm); }
.fp-branch-action { align-self: flex-start; }
.fp-branch-actions { display: flex; flex-wrap: wrap; gap: 6px; }
.fp-target { margin-top: 4px; padding-top: 16px; border-top: 1px solid var(--border); gap: 10px; }
.fp-footer { padding: 14px; gap: 12px; border: 1px solid var(--border); border-radius: var(--radius-lg); background: var(--bg2); }
.fp-auto { display: flex; flex-direction: column; gap: 2px; }
.fp-close { display: flex; align-items: center; gap: var(--sp-3); }
.fp-close-top { padding: 10px 12px; border: 1px solid var(--border); border-radius: var(--radius-lg); background: var(--bg2); }
.fp-close p { flex: 1; margin: 0; font-size: var(--fs-sm); color: var(--text-muted); }
.fp-launch {display: flex; flex-direction: column; gap: 10px; padding-top: 12px; border-top: 1px solid var(--border); }
.fp-launch-copy { min-width: 0; }
.fp-launch-copy p { margin-top: 4px; font-size: var(--fs-sm); color: var(--text-muted); }
.fp-launch > .btn { flex-shrink: 0; }
.fp-form .fp-warn { color: var(--warning-text); }
/* Multitask finish chain and per-repo configuration */
.fp-chain { display: flex; flex-direction: column; gap: 10px; padding: 10px 12px; border: 1px solid var(--border); border-radius: var(--radius-lg); background: var(--bg2); }
.fp-chain-head { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; }
.fp-chain-head h2 { margin: 0; font-size: var(--fs-lg); font-weight: 600; }
.fp-chain-progress { font-family: var(--font-mono); font-size: var(--fs-sm); color: var(--blue-hover); }
.fp-chain-items { display: flex; flex-direction: column; gap: 6px; margin: 0; padding: 0; list-style: none; }
.fp-chain-item { display: flex; align-items: center; gap: 8px; padding: 6px 8px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg); font-size: var(--fs-sm); }
.fp-chain-item.is-waiting, .fp-chain-item.is-error { border-color: var(--warning); }
.fp-chain-item.is-running { border-color: var(--blue); background: var(--blue-soft); }
.fp-chain-item.is-complete { border-color: var(--accent); }
.fp-chain-num { display: inline-flex; align-items: center; justify-content: center; width: 20px; height: 20px; flex-shrink: 0; border-radius: var(--radius-round); background: var(--bg3); font-size: var(--fs-xs); font-weight: 600; color: var(--text-muted); }
.fp-chain-repo { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; }
.fp-chain-mr { color: var(--blue-hover); font-size: var(--fs-xs); }
.fp-chain-pause { display: flex; flex-direction: column; gap: 6px; padding: 8px; border: 1px solid var(--warning); border-radius: var(--radius-sm); background: var(--warning-soft); }
.fp-chain-pause-text { margin: 0; font-size: var(--fs-sm); color: var(--text); }
.fp-chain-error { margin: 0; font-size: var(--fs-sm); color: var(--danger-hover); white-space: pre-wrap; overflow-wrap: anywhere; }
.fp-chain-actions { display: flex; flex-wrap: wrap; gap: 6px; }
.fp-warnings { display: flex; flex-direction: column; gap: 4px; padding: 8px; border: 1px dashed var(--warning); border-radius: var(--radius-sm); background: var(--bg); }
.fp-warning { margin: 0; font-size: var(--fs-sm); color: var(--warning-text); overflow-wrap: anywhere; }
.fp-multi-form { gap: 12px; }
.fp-repo-table { display: flex; flex-direction: column; gap: 8px; }
.fp-repo-row { display: flex; flex-direction: column; gap: 8px; padding: 8px; border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg2); }
.fp-repo-row-head { display: none; }
.fp-repo-title { display: flex; align-items: baseline; flex-wrap: wrap; gap: 6px; font-size: var(--fs-md); }
.fp-repo-key { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--blue-hover); }
.fp-repo-fields { display: flex; flex-direction: column; gap: 6px; min-width: 0; }
.fp-repo-field { min-width: 0; }
.fp-repo-checks { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 12px; }
@container (max-width: 620px) {
  .fp-scenario-grid, .fp-settings { grid-template-columns: 1fr; }
  .fp-scenario { padding: 10px 34px 10px 12px; }
  .fp-heading h2 { font-size: var(--fs-xl); }
}
</style>
