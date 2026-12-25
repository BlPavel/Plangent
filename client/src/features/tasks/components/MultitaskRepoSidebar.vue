<template>
  <aside class="mt-sidebar" aria-label="Репозитории мультизадачи">
    <header class="mt-head">
      <span class="mt-title">Репозитории</span>
      <AppBadge>{{ repos.length }}</AppBadge>
    </header>

    <div v-if="error" class="mt-error" role="alert">
      <span>{{ error }}</span>
      <AppButton size="xs" variant="link" @click="error = ''">Скрыть</AppButton>
    </div>

    <div class="mt-list">
      <section v-for="group in groups" :key="group.stage" class="mt-stage" :data-repo-stage="group.stage">
        <header class="mt-stage-head">
          <span class="mt-stage-title">Этап {{ group.stage + 1 }}</span>
          <AppBadge v-if="group.repos.length > 1" tone="info">параллельно</AppBadge>
        </header>
        <AppItemCard
          v-for="repo in group.repos"
          :key="repo.child_task_id"
          compact
          interactive
          :selected="repo.child_task_id === selectedId"
          :accent="accentOf(repo)"
          :data-multitask-repo="repo.child_task_id"
          :data-repo-status="effectiveStatus(repo)"
          @click="$emit('select', repo.child_task_id)"
        >
          <template #title>
            <span class="mt-repo-name" :title="repoName(repo)">{{ repoName(repo) }}</span>
          </template>
          <template #subtitle>
            <span class="mt-repo-meta">
              <code v-if="repoKey(repo)" class="mt-repo-key">@{{ repoKey(repo) }}</code>
              <AppBadge :tone="toneOf(effectiveStatus(repo))" data-status-badge>{{ statusLabel(effectiveStatus(repo)) }}</AppBadge>
            </span>
            <span v-if="repo.stale && repo.stale_reason" class="mt-stale-reason">{{ repo.stale_reason }}</span>
          </template>
          <div v-if="effectiveStatus(repo) !== 'closed'" class="mt-repo-actions" @click.stop>
            <AppButton
              size="xs"
              :variant="repo.approved ? 'ghost' : 'primary'"
              :disabled="busyId === repo.child_task_id || approveBlockedReason(repo) !== ''"
              :title="approveBlockedReason(repo) || (repo.approved ? 'Репозиторий одобрен' : 'Одобрить репозиторий')"
              :data-approve-repo="repo.child_task_id"
              @click="approve(repo)"
            >{{ repo.approved ? 'Одобрено' : 'Одобрить' }}</AppButton>
            <AppButton
              size="xs"
              variant="ghost"
              :disabled="busyId === repo.child_task_id"
              data-finish-repo-action
              title="Завершить репозиторий: коммиты, push или МР"
              @click="$emit('finish', repo.child_task_id)"
            >Завершить</AppButton>
            <AppButton
              size="xs"
              variant="ghost"
              :disabled="busyId === repo.child_task_id"
              data-close-repo
              title="Закрыть репозиторий: рабочее место уберётся, ветка останется"
              @click="closeRepo(repo)"
            >Закрыть</AppButton>
          </div>
        </AppItemCard>
      </section>
      <p v-if="!repos.length" class="mt-empty">В мультизадаче пока нет репозиториев.</p>
    </div>

    <footer class="mt-foot">
      <AppButton
        variant="blue"
        size="sm"
        block
        :disabled="!canFinish || !!busyId"
        :title="finishHint"
        data-multitask-finish
        @click="$emit('finish')"
      >Общий Finish</AppButton>
      <p v-if="!canFinish" class="mt-hint" role="status">{{ finishHint }}</p>
    </footer>
  </aside>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import type { MultitaskRepo, MultitaskRepoApprovalStatus, Project, Task } from '@contracts'
import { AppBadge, AppButton, AppItemCard } from '@shared/ui'
import { errorText } from '@shared/utils/errorText'
import { useAppStore } from '@core/stores/app'
import { multitaskEndpoints, workApi } from '../api'

const props = withDefaults(defineProps<{
  groupId: string
  taskId: string
  repos: MultitaskRepo[]
  selectedId?: string | null
  projects?: Project[]
}>(), { selectedId: null, projects: () => [] })
const emit = defineEmits<{
  select: [childTaskId: string]
  'repo-updated': [repo: MultitaskRepo]
  'parent-updated': [task: Task]
  finish: [childTaskId?: string]
}>()

const app = useAppStore()
const busyId = ref<string | null>(null)
const error = ref('')

const ordered = computed(() => [...props.repos].sort((a, b) => (a.stage_order ?? 0) - (b.stage_order ?? 0) || (a.position ?? 0) - (b.position ?? 0)))
const groups = computed(() => {
  const result: { stage: number; repos: MultitaskRepo[] }[] = []
  for (const repo of ordered.value) {
    const stage = repo.stage_order ?? 0
    let group = result.find(item => item.stage === stage)
    if (!group) { group = { stage, repos: [] }; result.push(group) }
    group.repos.push(repo)
  }
  return result
})
const openRepos = computed(() => ordered.value.filter(repo => effectiveStatus(repo) !== 'closed' && !repo.child_task?.closed_at && repo.child_task?.status !== 'done'))
const canFinish = computed(() => openRepos.value.length > 0 && openRepos.value.every(repo => !repo.stale && effectiveStatus(repo) !== 'stale' && (repo.approved || effectiveStatus(repo) === 'approved')))
const finishHint = computed(() => {
  if (!openRepos.value.length) return 'Нет открытых репозиториев'
  if (openRepos.value.some(repo => repo.stale || effectiveStatus(repo) === 'stale')) return 'Есть репозитории с изменённым upstream: актуализируйте их или игнорируйте изменения'
  if (openRepos.value.some(repo => !repo.approved && effectiveStatus(repo) !== 'approved')) return 'Одобрите все открытые репозитории, чтобы запустить общий Finish'
  return ''
})

function projectOf(projectId: string): Project | null {
  return props.projects.find(project => project.id === projectId) ?? null
}
function repoName(repo: MultitaskRepo): string {
  const project = projectOf(repo.project_id)
  return project?.name ?? repo.child_task?.title ?? repo.child_task?.key ?? repo.project_id
}
function repoKey(repo: MultitaskRepo): string {
  return projectOf(repo.project_id)?.key ?? ''
}
function effectiveStatus(repo: MultitaskRepo): MultitaskRepoApprovalStatus {
  if (repo.status) return repo.status
  if (repo.stale) return 'stale'
  return repo.approved ? 'approved' : 'pending'
}
function statusLabel(status: MultitaskRepoApprovalStatus): string {
  return ({ pending: 'Ожидает одобрения', approved: 'Одобрено', stale: 'Upstream изменён', closed: 'Закрыт' } as Record<string, string>)[status] ?? status
}
function toneOf(status: MultitaskRepoApprovalStatus): string {
  return ({ pending: 'info', approved: 'success', stale: 'warning', closed: 'neutral' } as Record<string, string>)[status] ?? 'neutral'
}
function accentOf(repo: MultitaskRepo): 'blue' | 'warning' | 'success' | 'muted' {
  const status = effectiveStatus(repo)
  if (status === 'stale') return 'warning'
  if (status === 'approved') return 'success'
  if (status === 'closed') return 'muted'
  return 'blue'
}
function approveBlockedReason(repo: MultitaskRepo): string {
  if (effectiveStatus(repo) === 'stale' || repo.stale) return 'Upstream изменён: сначала актуализируйте репозиторий'
  if (repo.approved) return 'Репозиторий уже одобрен'
  if (effectiveStatus(repo) === 'closed') return 'Репозиторий закрыт'
  return ''
}
function notifyError(cause: unknown) {
  error.value = errorText(cause)
  if (typeof app.toast === 'function') app.toast(error.value, 'error')
}
async function confirmAction(message: string, options: { title?: string; confirmLabel?: string; danger?: boolean } = {}): Promise<boolean> {
  return typeof app.confirm === 'function' ? app.confirm(message, options) : true
}
function plural(n: number, one: string, few: string, many: string): string {
  if (n % 10 === 1 && n % 100 !== 11) return one
  if (n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14)) return few
  return many
}

async function approve(repo: MultitaskRepo) {
  if (busyId.value || approveBlockedReason(repo)) return
  busyId.value = repo.child_task_id; error.value = ''
  const params = { groupId: props.groupId, taskId: props.taskId, childTaskId: repo.child_task_id }
  try {
    let updated: MultitaskRepo
    try {
      updated = await multitaskEndpoints.approve({ params, body: { approved: true } })
    } catch (cause) {
      const text = errorText(cause)
      if (/замечан|подтвердите одобрение|remarks/i.test(text)) {
        const ok = await confirmAction(
          `В репозитории «${repoName(repo)}» есть открытые замечания. Одобрить его всё равно?`,
          { title: 'Одобрить с замечаниями?', confirmLabel: 'Одобрить всё равно' },
        )
        if (!ok) return
        updated = await multitaskEndpoints.approve({ params, body: { approved: true, force: true } })
      } else {
        throw cause
      }
    }
    if (updated) emit('repo-updated', updated)
  } catch (cause) {
    notifyError(cause)
  } finally {
    busyId.value = null
  }
}

async function closeRepo(repo: MultitaskRepo) {
  if (busyId.value || effectiveStatus(repo) === 'closed') return
  busyId.value = repo.child_task_id; error.value = ''
  const params = { groupId: props.groupId, taskId: props.taskId, childTaskId: repo.child_task_id }
  try {
    const check = await workApi.closeCheck({ params: { projectId: repo.project_id, taskId: repo.child_task_id } }) as {
      files?: string[]; commits?: string[]; repos?: { child_task_id: string; blockers: { files?: string[]; commits?: string[] } }[]
    } | undefined
    const blockers = check?.repos?.find(item => item.child_task_id === repo.child_task_id)?.blockers ?? check ?? {}
    const files = blockers.files ?? []
    const commits = blockers.commits ?? []
    const message = (files.length
      ? `В репозитории «${repoName(repo)}» есть незакоммиченные изменения (${files.length} ${plural(files.length, 'файл', 'файла', 'файлов')}). При закрытии они пропадут безвозвратно.\n\n`
      : `Закрыть репозиторий «${repoName(repo)}»? Рабочее место уберётся, ветка останется.`)
      + (commits.length ? `\n\n${commits.length} ${plural(commits.length, 'коммит', 'коммита', 'коммитов')} ещё не отправлены в origin. Они останутся в ветке.` : '')
    const ok = await confirmAction(message, files.length
      ? { title: 'Закрыть репозиторий', confirmLabel: 'Закрыть и потерять изменения', danger: true }
      : { title: 'Закрыть репозиторий', confirmLabel: 'Закрыть' })
    if (!ok) return
    let result: { repo: MultitaskRepo; parent_task: Task }
    try {
      result = await multitaskEndpoints.close({ params, body: { discard: files.length > 0 } })
    } catch (cause) {
      const late = (cause as { blockers?: { files?: string[] } }).blockers
      if (late?.files?.length) {
        const retry = await confirmAction(`Пока вы подтверждали, в репозитории появились новые изменения (${late.files.length}). Они пропадут при закрытии.`, { title: 'Закрыть репозиторий', confirmLabel: 'Закрыть и потерять изменения', danger: true })
        if (!retry) return
        result = await multitaskEndpoints.close({ params, body: { discard: true } })
      } else {
        throw cause
      }
    }
    if (result?.repo) emit('repo-updated', result.repo)
    if (result?.parent_task) emit('parent-updated', result.parent_task)
  } catch (cause) {
    notifyError(cause)
  } finally {
    busyId.value = null
  }
}
</script>

<style scoped>
.mt-sidebar { display: flex; flex-direction: column; min-height: 0; min-width: 0; border-right: 1px solid var(--border); background: var(--bg2); }
.mt-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 10px 12px; border-bottom: 1px solid var(--border); flex-shrink: 0; }
.mt-title { font-size: var(--fs-xs); font-weight: 600; color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.5px; }
.mt-error { display: flex; align-items: flex-start; justify-content: space-between; gap: 6px; margin: 8px; padding: 6px 8px; border: 1px solid var(--danger-outline); border-radius: var(--radius-sm); background: var(--danger-soft); color: var(--danger-hover); font-size: var(--fs-sm); }
.mt-list { flex: 1; min-height: 0; overflow-y: auto; padding: 8px; display: flex; flex-direction: column; gap: 10px; }
.mt-stage { display: flex; flex-direction: column; gap: 6px; }
.mt-stage-head { display: flex; align-items: center; justify-content: space-between; gap: 6px; padding: 0 2px; }
.mt-stage-title { font-size: var(--fs-xs); font-weight: 600; color: var(--text-faint); text-transform: uppercase; letter-spacing: 0.4px; }
.mt-repo-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.mt-repo-meta { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
.mt-repo-key { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--blue-hover); }
.mt-repo-actions { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; }
.mt-stale-reason { display: block; margin-top: 2px; font-size: var(--fs-xs); line-height: 1.4; color: var(--warning-text); overflow-wrap: anywhere; }
.mt-empty { margin: 0; padding: 12px 4px; font-size: var(--fs-sm); color: var(--text-muted); }
.mt-foot { display: flex; flex-direction: column; gap: 6px; padding: 10px; border-top: 1px solid var(--border); background: var(--bg); flex-shrink: 0; }
.mt-hint { margin: 0; font-size: var(--fs-xs); line-height: 1.4; color: var(--text-faint); }
</style>
