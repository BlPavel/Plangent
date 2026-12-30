<template>
  <AppProposalCard
    v-if="proposal"
    class="proposal"
    :status="proposal.status"
    :kind="kindLabel"
    :title="proposal.title"
    :target="proposal.slug"
    :accent="accent"
    :explanation="proposal.explanation"
    :fields="fields"
    :diff="diff"
    :stale-message="STALE_MESSAGE"
    :applied-message="APPLIED_MESSAGE"
    :rejected-message="REJECTED_MESSAGE"
    :error="error"
    :busy="busy"
    :apply-disabled="invalidWhere"
    :hint="invalidWhere ? 'Выберите, где будет доступно.' : ''"
    @apply="apply"
    @reject="reject"
    @discuss="discuss"
    @refresh="refresh"
  >
    <template #notes>
      <div v-if="proposal.type === 'main'" class="main-note">
        Главный файл всегда в контексте агента: правка влияет на каждую задачу там, где он доступен. Проверьте изменения целиком.
      </div>
      <div v-if="shared" class="shared-note">
        Элемент общий, из группы. При применении этот проект получит свою копию, а у группы и других проектов всё останется как было.
      </div>
    </template>

    <template #diff>
      <CodeView fit-content class="proposal-code" :file="{ path: proposal.slug + '.md', kind: 'text', content: proposal.content, size: proposal.content.length }" :hunks="diffTextHunks(baseContent, proposal.content)" mode="diff" />
    </template>

    <template #after-diff>
      <div v-if="pending && proposal.scope !== 'global'" class="where">
        <span class="where-label">Доступно:</span>
        <span class="where-value">{{ whereLabel }}</span>
        <AppButton variant="link" size="md" v-if="!shared" type="button" @click="editWhere = !editWhere">{{ editWhere ? 'Готово' : 'Изменить' }}</AppButton>
      </div>
      <AvailabilityField
        v-if="editWhere && pending && !shared && proposal.scope !== 'global'"
        v-model="availability" class="availability" own-folder allow-everywhere :within="proposal.project_id"
        label="Где будет доступно"
      />
    </template>
  </AppProposalCard>
  <AppItemCard v-else accent="muted"><span class="missing">Предложение не найдено.</span></AppItemCard>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useAppStore } from '@core/stores/app'
import { AvailabilityField, useProjectsStore, type Availability } from '@features/projects'
import type { LibraryProposal } from '@contracts'
import { AppButton, AppItemCard, AppProposalCard, type ProposalDiff, type ProposalField } from '@shared/ui'
import { useLibraryStore } from '../stores/library'
import { CodeView, diffLines, diffTextHunks } from '@shared/code-viewer'

const props = defineProps<{ proposalId: string }>()
const emit = defineEmits<{ discuss: [text: string] }>()
const store = useLibraryStore(), projects = useProjectsStore(), app = useAppStore()
const proposal = computed<LibraryProposal | undefined>(() => store.proposals[props.proposalId])
const pending = computed(() => proposal.value?.status === 'pending')
const accent = computed(() => ({ applied: 'success', rejected: 'muted', stale: 'muted' } as const)[proposal.value?.status as 'applied'] ?? (proposal.value?.type === 'main' ? 'warning' : 'blue'))
const busy = ref(false), error = ref(''), editWhere = ref(false)

const STALE_MESSAGE = 'Элемент изменили после того, как агент подготовил предложение, поэтому применять его небезопасно.'
const APPLIED_MESSAGE = '✓ Применено — элемент в списке инструкций и разложен по папкам агентов.'
const REJECTED_MESSAGE = 'Отклонено, библиотека не менялась.'

const TYPE: Record<LibraryProposal['type'], [string, string]> = { skill: ['Новый скилл', 'Изменение скилла'], command: ['Новая команда', 'Изменение команды'], main: ['Новый главный файл', 'Изменение главного файла'], 'review-skill': ['Новый скилл ревью', 'Изменение скилла ревью'], 'plan-review-skill': ['Новый скилл ревью плана', 'Изменение скилла ревью плана'], 'architecture-review-skill': ['Новый скилл ревью архитектуры', 'Изменение скилла ревью архитектуры'], 'qa-review-skill': ['Новый скилл ревью QA', 'Изменение скилла ревью QA'],
  'instruction-guide': ['Новое руководство по инструкциям', 'Изменение руководства по инструкциям'], 'code-fixer-instruction': ['Новая инструкция агента доработки', 'Изменение инструкции агента доработки'],
  'commit-rules': ['Новые правила коммитов', 'Изменение правил коммитов'], 'mr-rules': ['Новые правила МР', 'Изменение правил МР'], 'plan-template': ['Новый шаблон плана', 'Изменение шаблона плана'],
  'mr-reply-instruction': ['Новая инструкция для ответов в GitLab', 'Изменение инструкции для ответов в GitLab'],
  'plan-review-instruction': ['Новая инструкция ревью плана', 'Изменение инструкции ревью плана'], 'mr-review-instruction': ['Новая инструкция ревью кода', 'Изменение инструкции ревью кода'], 'interview-instruction': ['Новая инструкция уточняющего интервью', 'Изменение инструкции уточняющего интервью'],
  'architecture-template': ['Новый шаблон «Как писать архитектуру»', 'Изменение шаблона «Как писать архитектуру»'], 'architecture-review-instruction': ['Новая инструкция ревью архитектуры', 'Изменение инструкции ревью архитектуры'],
  'qa-template': ['Новый шаблон «Как писать QA»', 'Изменение шаблона «Как писать QA»'], 'qa-review-instruction': ['Новая инструкция ревью QA', 'Изменение инструкции ревью QA'],
  'queue-orchestrator-instruction': ['Новая инструкция оркестратора очереди', 'Изменение инструкции оркестратора очереди'] }
const kindLabel = computed(() => proposal.value ? TYPE[proposal.value.type][proposal.value.action === 'create' ? 0 : 1] : '')

// A group's item proposed from one of its projects is applied as that project's own copy: the level is fixed.
const shared = computed(() => {
  const p = proposal.value, snap = p?.snapshot, project = projects.byId(p?.project_id)
  return !!snap && !!project?.group_id && snap.scope === 'project' && !snap.targets.includes(project.id) && snap.targets.includes(project.group_id)
})

const availability = ref<Availability>({ everywhere: false, targets: [] })
watch(() => proposal.value?.id, () => {
  const p = proposal.value
  if (p) availability.value = { everywhere: p.scope === 'global', targets: [...p.targets], ownOnly: [...p.own_only] }
  editWhere.value = false
}, { immediate: true })
const chosen = computed(() => ({
  scope: availability.value.everywhere ? 'global' as const : 'project' as const,
  targets: availability.value.everywhere ? [] : availability.value.targets,
  own_only: availability.value.everywhere ? [] : (availability.value.ownOnly ?? []).filter(id => availability.value.targets.includes(id)),
}))
const invalidWhere = computed(() => chosen.value.scope === 'project' && !chosen.value.targets.length)
const whereChanged = computed(() => {
  const p = proposal.value
  return !!p && (chosen.value.scope !== p.scope || chosen.value.targets.join() !== p.targets.join() || chosen.value.own_only.join() !== p.own_only.join())
})
const whereLabel = computed(() => {
  const { scope, targets, own_only } = chosen.value
  if (scope === 'global') return 'везде'
  return targets.map(id => {
    const t = projects.byId(id)
    if (!t) return '—'
    return t.kind === 'group' ? `группа «${t.name}»${own_only.includes(id) ? ' (только папка группы)' : ''}` : `проект «${t.name}»`
  }).join(', ') || '—'
})

// Metadata the developer should see next to the text: everything for a new item, only what changes otherwise.
const fields = computed<ProposalField[]>(() => {
  const p = proposal.value
  if (!p) return []
  const fm = (v: Record<string, unknown> | undefined) => Object.keys(v ?? {}).length ? JSON.stringify(v) : ''
  const list: ProposalField[] = [
    { label: 'Название', after: p.title, before: p.snapshot?.title },
    { label: p.type === 'skill' ? 'Когда применять' : 'Описание', after: p.description, before: p.snapshot?.description },
    { label: 'Frontmatter', after: fm(p.frontmatter), before: p.snapshot ? fm(p.snapshot.frontmatter) : undefined },
  ]
  return p.snapshot
    ? list.filter(f => f.before !== f.after)
    : list.filter(f => f.after).map(f => ({ ...f, before: undefined }))
})

const baseContent = computed(() => proposal.value?.base_content ?? proposal.value?.snapshot?.content ?? '')
const hasBase = computed(() => proposal.value?.action === 'update' || baseContent.value.length > 0)
const lines = computed(() => proposal.value ? diffLines(baseContent.value, proposal.value.content) : [])
const diff = computed<ProposalDiff | undefined>(() => {
  const p = proposal.value
  if (!p) return undefined
  return {
    before: baseContent.value,
    after: p.content,
    hasBase: hasBase.value,
    // Main is always in context, so its diff is shown open; a long new text starts folded.
    open: p.type === 'main' || hasBase.value || lines.value.length <= 40,
  }
})

function discuss() {
  const p = proposal.value
  if (p) emit('discuss', `По предложению «${p.slug}»: `)
}
function refresh() {
  const p = proposal.value
  if (p) emit('discuss', `Элемент «${p.slug}» изменился. Перечитай его и подготовь предложение заново.`)
}

async function apply() {
  const p = proposal.value
  if (!p) return
  busy.value = true
  error.value = ''
  try {
    await store.applyProposal(p.id, whereChanged.value ? chosen.value : undefined)
    editWhere.value = false
    app.toast(`${TYPE[p.type][p.action === 'create' ? 0 : 1]} «${p.title}» применено`, 'success')
  } catch (e) { error.value = e instanceof Error ? e.message : String(e) }
  finally { busy.value = false }
}
async function reject() {
  busy.value = true
  error.value = ''
  try { await store.rejectProposal(props.proposalId) }
  catch (e) { error.value = e instanceof Error ? e.message : String(e) }
  finally { busy.value = false }
}
</script>

<style scoped>
.missing { font-size: var(--fs-sm); color: var(--text-muted); }
.main-note, .shared-note { font-size: var(--fs-sm); line-height: 1.45; padding: 7px 10px; border-radius: var(--radius-sm); }
.main-note { background: var(--warning-soft); color: var(--warning-text); }
.shared-note { background: var(--blue-soft); color: var(--text-muted); }

.where { display: flex; align-items: baseline; gap: 6px; font-size: var(--fs-md); }
.where-label { color: var(--text-muted); }
.availability { padding: 8px 10px; background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-sm); }
.proposal-code { max-height: 420px; }
</style>
