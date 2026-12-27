const { test } = require('node:test')
const assert = require('node:assert/strict')
const { parseHTML } = require('linkedom')
const { window } = parseHTML('<html><body></body></html>')
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key]
Object.defineProperty(window.HTMLElement.prototype, Symbol.toStringTag, { value: 'HTMLElement' })
global.getComputedStyle = window.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' })
global.requestAnimationFrame = callback => setTimeout(callback, 0)
global.cancelAnimationFrame = clearTimeout
const { createApp, h, nextTick, reactive } = require('vue')
const { loader } = require('./client-test-loader.cjs')

const flush = async () => { await Promise.resolve(); await nextTick(); await new Promise(resolve => setTimeout(resolve, 0)); await nextTick() }
const plain = value => value == null ? value : JSON.parse(JSON.stringify(value))
const Empty = { render: () => null }
const resetButtons = root => [...root.querySelectorAll('button')].filter(button => button.textContent.trim() === 'сбросить')
const isChecked = input => input.getAttribute('checked') === 'true' || input.checked === true

async function mountReactive(path, props) {
  const load = loader()
  const Component = load(path).default
  const emitted = []
  const state = reactive({ value: props.modelValue })
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp({ render: () => h(Component, {
    ...props,
    modelValue: state.value,
    'onUpdate:modelValue': value => { state.value = value; emitted.push(plain(value)) },
  }) })
  app.mount(root)
  await flush()
  return {
    root,
    emitted,
    value: () => plain(state.value),
    unmount() { app.unmount(); root.remove() },
  }
}

test('code review auto-fix fields show inherited sources, edit values and reset own keys', async () => {
  const view = await mountReactive('client/src/features/projects/components/CodeReviewAutoFixFields.vue', {
    inherited: {
      code_review_auto_fix: true,
      code_review_auto_fix_target: 'fixer',
      code_review_auto_fix_iterations: 5,
    },
    modelValue: {},
    sources: {
      code_review_auto_fix: 'global',
      code_review_auto_fix_target: 'group',
      code_review_auto_fix_iterations: 'default',
    },
  })
  try {
    assert.match(view.root.textContent, /Автоматически исправлять замечания ревью/)
    assert.match(view.root.textContent, /Сейчас: включено из глобальных настроек\./)
    assert.match(view.root.textContent, /Сейчас: новый агент из группы\./)
    assert.match(view.root.textContent, /Сейчас: 5 по умолчанию\./)
    assert.equal(resetButtons(view.root).length, 0)

    const toggle = view.root.querySelector('input[type="checkbox"]')
    assert.equal(isChecked(toggle), true)
    toggle.checked = false
    toggle.dispatchEvent(new window.Event('change'))
    await flush()
    assert.deepEqual(view.value(), { code_review_auto_fix: false })
    assert.equal(resetButtons(view.root).length, 1)

    const work = [...view.root.querySelectorAll('button')].find(button => button.textContent.trim() === 'Чат работы')
    assert.ok(work)
    work.click()
    await flush()
    assert.deepEqual(view.value(), { code_review_auto_fix: false, code_review_auto_fix_target: 'work' })

    const input = view.root.querySelector('input[type="number"]')
    assert.equal(input.value, '5')
    input.value = '8'
    input.dispatchEvent(new window.Event('input'))
    await flush()
    assert.deepEqual(view.value(), { code_review_auto_fix: false, code_review_auto_fix_target: 'work', code_review_auto_fix_iterations: 8 })
    assert.equal(resetButtons(view.root).length, 3)

    input.value = '12'
    input.dispatchEvent(new window.Event('input'))
    await flush()
    assert.equal(view.value().code_review_auto_fix_iterations, 10)
    input.value = '0'
    input.dispatchEvent(new window.Event('input'))
    await flush()
    assert.equal(view.value().code_review_auto_fix_iterations, 1)
  } finally {
    view.unmount()
  }

  const own = await mountReactive('client/src/features/projects/components/CodeReviewAutoFixFields.vue', {
    modelValue: { code_review_auto_fix: false, code_review_auto_fix_target: 'work', code_review_auto_fix_iterations: 4 },
    inherited: { code_review_auto_fix: true, code_review_auto_fix_target: 'fixer', code_review_auto_fix_iterations: 7 },
    sources: { code_review_auto_fix: 'global', code_review_auto_fix_target: 'group', code_review_auto_fix_iterations: 'global' },
  })
  try {
    const resets = resetButtons(own.root)
    assert.equal(resets.length, 3)
    assert.equal(resets[0].getAttribute('title'), 'Вернуть значение из глобальных настроек')
    assert.equal(resets[1].getAttribute('title'), 'Вернуть значение из группы')
    assert.equal(resets[2].getAttribute('title'), 'Вернуть значение из глобальных настроек')

    resets[0].click()
    await flush()
    assert.deepEqual(own.value(), { code_review_auto_fix_target: 'work', code_review_auto_fix_iterations: 4 })
    assert.match(own.root.textContent, /Сейчас: включено из глобальных настроек\./)
    assert.equal(isChecked(own.root.querySelector('input[type="checkbox"]')), true)

    resetButtons(own.root)[0].click()
    await flush()
    assert.deepEqual(own.value(), { code_review_auto_fix_iterations: 4 })
    assert.match(own.root.textContent, /Сейчас: новый агент из группы\./)

    resetButtons(own.root)[0].click()
    await flush()
    assert.deepEqual(own.value(), {})
    assert.equal(resetButtons(own.root).length, 0)
    assert.match(own.root.textContent, /Сейчас: 7 из глобальных настроек\./)
    assert.equal(own.root.querySelector('input[type="number"]').value, '7')
  } finally {
    own.unmount()
  }
})

test('preparation review behavior fields use the target document keys', async () => {
  const cases = [
    ['plan', 'плана', 'plan_auto_review', 'plan_review_auto_fix'],
    ['architecture', 'архитектуры', 'architecture_auto_review', 'architecture_review_auto_fix'],
    ['qa', 'QA', 'qa_auto_review', 'qa_review_auto_fix'],
  ]
  for (const [target, documentName, autoKey, fixKey] of cases) {
    const view = await mountReactive('client/src/features/projects/components/PreparationReviewBehaviorFields.vue', {
      target,
      modelValue: {},
      inherited: { [autoKey]: true, [fixKey]: false },
      sources: { [autoKey]: 'global', [fixKey]: 'group' },
    })
    try {
      assert.match(view.root.textContent, new RegExp('Запускать ревью после сохранения ' + documentName))
      assert.match(view.root.textContent, /Сейчас: включено из глобальных настроек\./)
      assert.match(view.root.textContent, /Сейчас: выключено из группы\./)
      assert.equal(resetButtons(view.root).length, 0)
      const [autoToggle, fixToggle] = view.root.querySelectorAll('input[type="checkbox"]')
      assert.equal(isChecked(autoToggle), true)
      assert.equal(isChecked(fixToggle), false)

      autoToggle.checked = false
      autoToggle.dispatchEvent(new window.Event('change'))
      await flush()
      assert.deepEqual(view.value(), { [autoKey]: false })

      const fix = view.root.querySelectorAll('input[type="checkbox"]')[1]
      fix.checked = true
      fix.dispatchEvent(new window.Event('change'))
      await flush()
      assert.deepEqual(view.value(), { [autoKey]: false, [fixKey]: true })
    } finally {
      view.unmount()
    }

    const own = await mountReactive('client/src/features/projects/components/PreparationReviewBehaviorFields.vue', {
      target,
      modelValue: { [autoKey]: false, [fixKey]: true },
      inherited: { [autoKey]: true, [fixKey]: false },
      sources: { [autoKey]: 'global', [fixKey]: 'default' },
    })
    try {
      assert.equal(resetButtons(own.root).length, 2)
      assert.equal(resetButtons(own.root)[0].getAttribute('title'), 'Вернуть значение из глобальных настроек')
      assert.equal(resetButtons(own.root)[1].getAttribute('title'), 'Вернуть значение по умолчанию')

      resetButtons(own.root)[0].click()
      await flush()
      assert.deepEqual(own.value(), { [fixKey]: true })
      assert.match(own.root.textContent, /Сейчас: включено из глобальных настроек\./)

      resetButtons(own.root)[0].click()
      await flush()
      assert.deepEqual(own.value(), {})
      assert.equal(resetButtons(own.root).length, 0)
      assert.match(own.root.textContent, /Сейчас: выключено по умолчанию\./)
    } finally {
      own.unmount()
    }
  }
})

async function mountPanel({ project, inherited, sources, section, saved }) {
  const load = loader({
    '@features/branch-review': { branchReviewEndpoints: { getProjectsByProjectIdBranchReviewSkills: async () => [] } },
    '@core/api/events': { onServerEvent: () => () => {} },
    '@features/code': { codeEndpoints: { getProjectsByProjectIdGitBranches: async () => [] } },
    '@shared/ui/SaveStatus.vue': { default: Empty },
    '@shared/utils/errorText': { errorText: cause => String(cause) },
    '@core/stores/app': { useAppStore: () => ({ toast() {} }) },
    '../api': { projectsEndpoints: {
      gitSettings: async () => ({ values: inherited, sources }),
      getProjectsGitDefaults: async () => ({ own: {}, values: inherited, sources }),
      getProjectsByIdHostMembers: async () => [],
    } },
    '../stores/projects': { useProjectsStore: () => ({
      byId: id => id === project.id ? project : null,
      update: async (id, value) => { saved.push({ id, value: plain(value) }) },
    }) },
    './GitAgentFields.vue': { default: Empty },
    './GitSettingsFields.vue': { default: Empty },
  })
  const Component = load('client/src/features/projects/components/ProjectGitPanel.vue').default
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp(Component, { projectId: project.id, section })
  app.mount(root)
  await flush()
  let mounted = true
  return {
    root,
    async unmount() {
      if (mounted) { app.unmount(); mounted = false }
      root.remove()
      await flush()
      await flush()
    },
  }
}

test('project settings show and save auto-fix fields with inheritance and reset', async () => {
  const saved = []
  const project = { id: 'project', kind: 'project', group_id: null, git_settings: {} }
  const inherited = {
    code_review_auto_fix: true,
    code_review_auto_fix_target: 'fixer',
    code_review_auto_fix_iterations: 3,
  }
  const view = await mountPanel({
    project,
    inherited,
    sources: { code_review_auto_fix: 'global', code_review_auto_fix_target: 'default', code_review_auto_fix_iterations: 'global' },
    section: 'review-agent',
    saved,
  })
  try {
    assert.match(view.root.textContent, /Автоматически исправлять замечания ревью/)
    assert.match(view.root.textContent, /Сейчас: включено из глобальных настроек\./)
    assert.match(view.root.textContent, /Сейчас: новый агент по умолчанию\./)
    assert.match(view.root.textContent, /Сейчас: 3 из глобальных настроек\./)
    assert.equal(isChecked(view.root.querySelector('input[type="checkbox"]')), true)
    assert.equal(view.root.querySelector('input[type="number"]').value, '3')
    const toggle = view.root.querySelector('input[type="checkbox"]')
    toggle.checked = false
    toggle.dispatchEvent(new window.Event('change'))
    await flush()
  } finally {
    await view.unmount()
  }
  assert.equal(saved.length, 1)
  assert.equal(saved[0].id, 'project')
  assert.deepEqual(saved[0].value.git_settings, { code_review_auto_fix: false })

  const resetSaved = []
  const ownProject = {
    id: 'project-reset', kind: 'project', group_id: null,
    git_settings: { code_review_auto_fix: true, code_review_auto_fix_iterations: 4 },
  }
  const resetView = await mountPanel({
    project: ownProject,
    inherited: { code_review_auto_fix: false, code_review_auto_fix_target: 'work', code_review_auto_fix_iterations: 2 },
    sources: { code_review_auto_fix: 'global', code_review_auto_fix_iterations: 'global' },
    section: 'review-agent',
    saved: resetSaved,
  })
  try {
    assert.equal(resetButtons(resetView.root).length, 2)
    resetButtons(resetView.root)[0].click()
    await flush()
    assert.match(resetView.root.textContent, /Сейчас: выключено из глобальных настроек\./)
    resetButtons(resetView.root)[0].click()
    await flush()
    assert.match(resetView.root.textContent, /Сейчас: 2 из глобальных настроек\./)
    assert.equal(resetView.root.querySelector('input[type="number"]').value, '2')
  } finally {
    await resetView.unmount()
  }
  assert.equal(resetSaved.length, 1)
  assert.equal(resetSaved[0].id, 'project-reset')
  assert.deepEqual(resetSaved[0].value.git_settings, {})
})

test('group and project-in-group settings show preparation review fields with inherited sources', async () => {
  const saved = []
  const group = { id: 'group', kind: 'group', group_id: null, git_settings: {} }
  const groupView = await mountPanel({
    project: group,
    inherited: { architecture_auto_review: true, architecture_review_auto_fix: true },
    sources: { architecture_auto_review: 'global', architecture_review_auto_fix: 'global' },
    section: 'architecture-review',
    saved,
  })
  try {
    assert.match(groupView.root.textContent, /Запускать ревью после сохранения архитектуры/)
    assert.match(groupView.root.textContent, /Сейчас: включено из глобальных настроек\./)
    assert.equal(groupView.root.querySelectorAll('input[type="checkbox"]').length, 2)
    const fixToggle = groupView.root.querySelectorAll('input[type="checkbox"]')[1]
    fixToggle.checked = false
    fixToggle.dispatchEvent(new window.Event('change'))
    await flush()
  } finally {
    await groupView.unmount()
  }
  assert.equal(saved.length, 1)
  assert.equal(saved[0].id, 'group')
  assert.deepEqual(saved[0].value.git_settings, { architecture_review_auto_fix: false })

  const resetSaved = []
  const ownGroup = { id: 'group-reset', kind: 'group', group_id: null, git_settings: { architecture_auto_review: true } }
  const resetView = await mountPanel({
    project: ownGroup,
    inherited: { architecture_auto_review: false, architecture_review_auto_fix: false },
    sources: { architecture_auto_review: 'global', architecture_review_auto_fix: 'default' },
    section: 'architecture-review',
    saved: resetSaved,
  })
  try {
    assert.equal(resetButtons(resetView.root).length, 1)
    resetButtons(resetView.root)[0].click()
    await flush()
    assert.match(resetView.root.textContent, /Сейчас: выключено из глобальных настроек\./)
    assert.equal(resetButtons(resetView.root).length, 0)
  } finally {
    await resetView.unmount()
  }
  assert.equal(resetSaved.length, 1)
  assert.equal(resetSaved[0].id, 'group-reset')
  assert.deepEqual(resetSaved[0].value.git_settings, {})

  const projectSaved = []
  const project = { id: 'project-in-group', kind: 'project', group_id: 'group', git_settings: {} }
  const projectView = await mountPanel({
    project,
    inherited: { qa_auto_review: true, qa_review_auto_fix: false },
    sources: { qa_auto_review: 'project', qa_review_auto_fix: 'global' },
    section: 'qa-review',
    saved: projectSaved,
  })
  try {
    assert.match(projectView.root.textContent, /Запускать ревью после сохранения QA/)
    assert.match(projectView.root.textContent, /Сейчас: включено из группы\./)
    assert.match(projectView.root.textContent, /Сейчас: выключено из глобальных настроек\./)
    const autoToggle = projectView.root.querySelector('input[type="checkbox"]')
    autoToggle.checked = false
    autoToggle.dispatchEvent(new window.Event('change'))
    await flush()
  } finally {
    await projectView.unmount()
  }
  assert.equal(projectSaved.length, 1)
  assert.equal(projectSaved[0].id, 'project-in-group')
  assert.deepEqual(projectSaved[0].value.git_settings, { qa_auto_review: false })
})

test('global settings show and save auto-fix and preparation review fields', async () => {
  const baseLoad = loader()
  const CodeReviewAutoFixFields = baseLoad('client/src/features/projects/components/CodeReviewAutoFixFields.vue').default
  const PreparationReviewBehaviorFields = baseLoad('client/src/features/projects/components/PreparationReviewBehaviorFields.vue').default

  async function mountGlobal({ section, own: initialOwn }) {
    const saved = []
    let own = initialOwn
    const load = loader({
      '@features/projects': {
        projectsEndpoints: {
          getProjectsGitDefaults: async () => ({ own, values: own, sources: {} }),
          putProjectsGitDefaults: async ({ body }) => {
            saved.push(plain(body))
            own = plain(body)
            return { own, values: own, sources: {} }
          },
        },
        CodeReviewAutoFixFields,
        PreparationReviewBehaviorFields,
        ConflictBehaviorFields: Empty,
        GitAgentFields: Empty,
        GitSettingsFields: Empty,
      },
      '@core/stores/app': { useAppStore: () => ({ toast() {} }) },
      '@shared/ui/SaveStatus.vue': { default: Empty },
      '@shared/utils/errorText': { errorText: cause => String(cause) },
    })
    const Component = load('client/src/features/settings/components/GlobalGitAgent.vue').default
    const root = document.createElement('div')
    document.body.append(root)
    const app = createApp(Component, { section })
    app.mount(root)
    await flush()
    return { root, saved, unmount() { app.unmount(); root.remove() } }
  }

  const review = await mountGlobal({ section: 'review', own: {} })
  try {
    assert.match(review.root.textContent, /Автоматически исправлять замечания ревью/)
    assert.match(review.root.textContent, /Сейчас: выключено по умолчанию\./)
    assert.match(review.root.textContent, /Сейчас: чат работы по умолчанию\./)
    assert.match(review.root.textContent, /Сейчас: 1 по умолчанию\./)
    assert.equal(resetButtons(review.root).length, 0)
    const toggle = review.root.querySelector('input[type="checkbox"]')
    toggle.checked = true
    toggle.dispatchEvent(new window.Event('change'))
    await flush()
    assert.deepEqual(review.saved[0], { code_review_auto_fix: true })
    assert.equal(resetButtons(review.root).length, 1)
    resetButtons(review.root)[0].click()
    await flush()
    assert.deepEqual(review.saved[1], {})
    assert.equal(resetButtons(review.root).length, 0)
  } finally {
    review.unmount()
  }

  const prep = await mountGlobal({ section: 'qa-review', own: { qa_review_auto_fix: true } })
  try {
    assert.match(prep.root.textContent, /Запускать ревью после сохранения QA/)
    assert.match(prep.root.textContent, /Сейчас: выключено по умолчанию\./)
    assert.equal(resetButtons(prep.root).length, 1)
    resetButtons(prep.root)[0].click()
    await flush()
    assert.deepEqual(prep.saved[0], {})
    const autoToggle = prep.root.querySelector('input[type="checkbox"]')
    autoToggle.checked = true
    autoToggle.dispatchEvent(new window.Event('change'))
    await flush()
    assert.deepEqual(prep.saved[1], { qa_auto_review: true })
  } finally {
    prep.unmount()
  }
})

test('project and global settings pages render preparation review fields above the instruction editor', async () => {
  const editorStub = { props: ['scope', 'type', 'projectId'], setup(props) { return () => h('div', { 'data-editor': props.type ?? 'default' }) } }
  const libraries = {
    CodeFixerInstructionEditor: editorStub,
    CommitSettings: Empty,
    InstructionGuideEditor: Empty,
    LibrarianPanel: Empty,
    PlanTemplateEditor: Empty,
    SkillsManager: Empty,
    libraryAgentKey: Symbol('library-agent'),
    pageTitledKey: Symbol('page-titled'),
  }
  const layoutStub = { setup(_, { slots }) { return () => h('div', [slots.nav?.(), slots.header?.(), slots.default?.(), slots.panel?.()]) } }
  const panels = []
  const gitPanelStub = {
    props: ['projectId', 'section'],
    setup(props) { return () => { panels.push(props.section); return h('div', { 'data-git-panel': props.section }) } },
  }
  const projectProject = { id: 'project', kind: 'project', group_id: null, git_settings: {} }

  async function mountProjectSettings(page) {
    panels.length = 0
    const load = loader({
      '@shared/ui': { AppButton: Empty, AppNavTree: Empty, AppPageHeader: Empty, AppSettingsLayout: layoutStub, navTreePage: () => ({}) },
      '@features/library': libraries,
      '@features/settings': { RestrictionsAgentPanel: Empty, RestrictionsManager: Empty },
      '../stores/projects': { useProjectsStore: () => ({ agentFor: () => null }) },
      './ProjectGeneralSettings.vue': { default: Empty },
      './ProjectGitPanel.vue': { default: gitPanelStub },
      './GroupRepoLinksSettings.vue': { default: Empty },
    })
    const Component = load('client/src/features/projects/components/ProjectSettings.vue').default
    const root = document.createElement('div')
    document.body.append(root)
    const app = createApp(Component, { project: projectProject, requested: { page, at: 1 } })
    app.mount(root)
    await flush()
    return { root, panels, unmount() { app.unmount(); root.remove() } }
  }

  for (const page of ['plan-review', 'architecture-review', 'qa-review']) {
    const view = await mountProjectSettings(page)
    try {
      assert.deepEqual(view.panels, [page])
      const nodes = [...view.root.querySelectorAll('[data-git-panel], [data-editor]')]
      assert.equal(nodes[0].getAttribute('data-git-panel'), page)
      assert.ok(nodes[1].hasAttribute('data-editor'))
      assert.equal(nodes.length, 2)
    } finally {
      view.unmount()
    }
  }
  const mrView = await mountProjectSettings('mr-review')
  try {
    assert.deepEqual(mrView.panels, [])
    assert.equal(mrView.root.querySelector('[data-git-panel]'), null)
    assert.ok(mrView.root.querySelector('[data-editor]'))
  } finally {
    mrView.unmount()
  }

  const sections = []
  const globalAgentStub = {
    props: ['section'],
    setup(props) { return () => { sections.push(props.section); return h('div', { 'data-global-agent': props.section }) } },
  }
  const NavStub = {
    props: ['modelValue', 'items', 'label'],
    emits: ['update:modelValue'],
    setup(props, { emit }) {
      const items = list => (list ?? []).flatMap(item => [
        ...(item.page ? [h('button', { 'data-nav-page': item.page, onClick: () => emit('update:modelValue', item.page) }, item.label)] : []),
        ...items(item.children),
      ])
      return () => h('nav', items(props.items))
    },
  }
  const loadSettings = loader({
    '@shared/ui': {
      AppBadge: Empty, AppSwitch: Empty, AppCheckbox: Empty, AppItemCard: Empty, AppNavTree: NavStub,
      AppPageHeader: Empty, AppSettingsLayout: layoutStub, navTreePage: () => ({}),
    },
    '@shared/ui/AppEmptyState.vue': { default: Empty },
    '@shared/ui/AppModal.vue': { default: Empty },
    '@shared/ui/FormField.vue': { default: Empty },
    '@shared/ui/AppSelect.vue': { default: Empty },
    '@shared/ui/AppButton.vue': { default: Empty },
    '@shared/ui/IconTrash.vue': { default: Empty },
    '../api': { settingsEndpoints: { getAgentProxy: async () => ({ url: '', username: '', hasPassword: false, ca: '' }) } },
    '../components/AgentProxySettings.vue': { default: Empty },
    '../components/ConnectionsSettings.vue': { default: Empty },
    '../components/ImprovementNotes.vue': { default: Empty },
    '../components/GlobalGitAgent.vue': { default: globalAgentStub },
    '../components/CommandSlots.vue': { default: Empty },
    '../components/RestrictionsManager.vue': { default: Empty },
    '../components/RestrictionsAgentPanel.vue': { default: Empty },
    '@core/stores/app': { useAppStore: () => ({ toast() {}, currentProject: null }) },
    '@features/agents': {
      agentsEndpoints: { getAgentsPresets: async () => ({}), getAgentsByIdCli: async () => ({}) },
      ensureAgentCli: async () => ({}), agentAuthHint: () => '',
      getAgentInstallMode: async () => 'ask', saveAgentInstallMode: async () => {},
      DEFAULT_AGENT_INSTALL_MODE: 'ask',
      useAgentsStore: () => ({ agents: [], load: async () => {} }),
    },
    '@features/agent-chat': {
      useChatStore: () => ({ agentOptions: {}, fetchAgentOptions: async () => {} }),
      modelAndEffort: () => ({ models: [], efforts: [] }),
    },
    '@features/library': libraries,
    '@features/projects': { useProjectsStore: () => ({ workProjects: [], agentFor: () => null }) },
    'vue-router': { useRoute: () => reactive({ query: {} }) },
  })
  const SettingsView = loadSettings('client/src/features/settings/views/SettingsView.vue').default
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp(SettingsView)
  app.mount(root)
  await flush()
  try {
    for (const page of ['plan-review', 'architecture-review', 'qa-review']) {
      const navButton = root.querySelector(`[data-nav-page="${page}"]`)
      assert.ok(navButton, page)
      navButton.click()
      await flush()
      const panel = root.querySelector(`[data-global-agent="${page}"]`)
      assert.ok(panel, page)
      const siblings = [...panel.parentElement.children]
      const panelIndex = siblings.indexOf(panel)
      const editorIndex = siblings.findIndex(element => element.hasAttribute('data-editor'))
      assert.ok(editorIndex > panelIndex && panelIndex >= 0, page)
    }
  } finally {
    app.unmount()
    root.remove()
  }
})
