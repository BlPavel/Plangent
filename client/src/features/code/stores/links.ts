import { reactive } from 'vue'
import { defineStore } from 'pinia'
import { sidePlaceKey } from './side-panel'

export interface CodeLinkRequest {
  id: number
  projectId: string
  workspaceId: string | null
  path: string
  line: number | null
  mode: 'file' | 'diff'
}

/** A Markdown file link waiting for the code view of its place (side panel or main screen) to open it. */
export const useCodeLinkStore = defineStore('code-links', () => {
  const pending = reactive<Record<string, CodeLinkRequest | undefined>>({})
  let sequence = 0

  function request(projectId: string, workspaceId: string | null, file: { path: string; line?: number | null; mode?: 'file' | 'diff' }) {
    const target = { path: file.path, line: file.line ?? null, mode: file.mode ?? 'file' }
    pending[sidePlaceKey(projectId, workspaceId)] = { id: ++sequence, projectId, workspaceId, ...target }
  }
  function peek(projectId: string, workspaceId: string | null): CodeLinkRequest | null {
    return pending[sidePlaceKey(projectId, workspaceId)] ?? null
  }
  function take(projectId: string, workspaceId: string | null, id?: number): CodeLinkRequest | null {
    const key = sidePlaceKey(projectId, workspaceId)
    const current = pending[key]
    if (!current || (id !== undefined && current.id !== id)) return null
    delete pending[key]
    return current
  }
  function forgetWorkspace(workspaceId: string) {
    for (const [key, value] of Object.entries(pending)) if (value?.workspaceId === workspaceId) delete pending[key]
  }
  function forgetProject(projectId: string) {
    for (const [key, value] of Object.entries(pending)) if (value?.projectId === projectId) delete pending[key]
  }

  return { pending, request, peek, take, forgetWorkspace, forgetProject }
})
