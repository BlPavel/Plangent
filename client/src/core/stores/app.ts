import { defineStore } from 'pinia'
import { ref, watch } from 'vue'
import type { Project, Task } from '@contracts'

export interface ToastAction { label: string; run: () => void }

/** Collapses whitespace and trims long notification text to a single compact line. */
export function compactNotificationText(text: string, maxLength = 120): string {
  const normalized = text.replace(/\s+/g, ' ').trim()
  if (normalized.length <= maxLength) return normalized
  return normalized.slice(0, Math.max(0, maxLength - 1)).trimEnd() + '…'
}

export const useAppStore = defineStore('app', () => {
  const currentProject = ref<Project | null>(null)
  const lastProjectKey = 'plangent:last-project-id'
  let lastProjectId: string | null = null
  try { lastProjectId = localStorage.getItem(lastProjectKey) } catch { /* storage unavailable */ }
  watch(() => currentProject.value?.id, id => {
    if (!id) return
    lastProjectId = id
    try { localStorage.setItem(lastProjectKey, id) } catch { /* storage unavailable */ }
  }, { flush: 'sync' })

  function restoreProject(projects: Project[]) {
    if (currentProject.value) return
    currentProject.value = projects.find(p => p.id === lastProjectId)
      ?? projects.find(p => p.kind === 'project') ?? projects[0] ?? null
  }
  const currentTask = ref<Task | null>(null)
  const codeScreenCount = ref(0)
  const homeTab = ref<string | null>(null)
  const toasts = ref<Array<{ id: number; msg: string; type: string; action?: ToastAction }>>([])
  let toastId = 0

  function toast(msg: string, type: 'info' | 'success' | 'error' | 'warning' = 'info', action?: ToastAction) {
    const id = ++toastId
    toasts.value.push({ id, msg, type, action })
    // A toast with a button is a prompt, not a status line: it stays longer.
    setTimeout(() => { toasts.value = toasts.value.filter(t => t.id !== id) }, action ? 12000 : 4000)
  }

  function dismissToast(id: number) {
    toasts.value = toasts.value.filter(t => t.id !== id)
  }

  interface ConfirmOptions {
    title?: string
    confirmLabel?: string
    cancelLabel?: string
    danger?: boolean
  }
  const confirmState = ref<(ConfirmOptions & { message: string }) | null>(null)
  let confirmResolve: ((v: boolean) => void) | null = null

  function confirm(message: string, opts: ConfirmOptions = {}): Promise<boolean> {
    return new Promise((resolve) => {
      confirmResolve?.(false)
      confirmState.value = { message, ...opts }
      confirmResolve = resolve
    })
  }

  function resolveConfirm(result: boolean) {
    confirmResolve?.(result)
    confirmResolve = null
    confirmState.value = null
  }

  let targetNavigator: ((target: string) => void | Promise<void>) | undefined
  let currentRoutePath: (() => string) | undefined

  function setTargetHandlers(navigate: (target: string) => void | Promise<void>, getFullPath: () => string) {
    targetNavigator = navigate
    currentRoutePath = getFullPath
  }

  function openTarget(target: string) {
    return targetNavigator?.(target)
  }

  function parseTarget(raw: string): { path: string; params: Record<string, string> } {
    const [pathPart, queryPart = ''] = raw.split('#')[0].split('?')
    const params: Record<string, string> = {}
    for (const pair of queryPart.split('&')) {
      if (!pair) continue
      const [k, v = ''] = pair.split('=')
      params[decodeURIComponent(k)] = decodeURIComponent(v)
    }
    return { path: pathPart, params }
  }

  function isAtTarget(target: string): boolean {
    const targetUrl = parseTarget(target)
    if (targetUrl.params.tab === 'code') {
      return codeScreenCount.value > 0 && currentProject.value?.id === targetUrl.params.project
    }
    const current = currentRoutePath?.() ?? (typeof window !== 'undefined' ? window.location.pathname + window.location.search : '')
    if (!current) return false
    const currentUrl = parseTarget(current)
    if (currentUrl.path !== targetUrl.path) return false
    if (targetUrl.path === '/' && targetUrl.params.project && currentProject.value?.id !== targetUrl.params.project) return false
    const targetTab = targetUrl.params.tab
    if (targetTab) {
      if (targetUrl.path === '/') return homeTab.value === targetTab
      if (currentUrl.params.tab !== targetTab) return false
    }
    return true
  }

  return { currentProject, restoreProject, currentTask, codeScreenCount, homeTab, toasts, toast, dismissToast, setTargetHandlers, openTarget, isAtTarget, confirmState, confirm, resolveConfirm }
})
