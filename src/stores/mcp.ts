import { defineStore } from 'pinia'
import { ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type {
  McpAccess,
  McpApprovalRequest,
  McpApprovalSettled,
  McpBridge,
  McpCall,
  McpConfigSnippet,
  McpPipeStatus,
  McpSession,
  McpStatus,
} from '@/types/mcp'
import type { ActivityEntry } from '@/types/activity'
import { createToastBatcher, type McpToast } from '@/composables/mcpToasts'

// Keep in sync with `ASK_EVENT` / `SETTLED_EVENT` in
// src-tauri/src/services/mcp/approval.rs
const APPROVAL_EVENT = 'mcp://approval'
const APPROVAL_SETTLED_EVENT = 'mcp://approval-settled'
// Keep in sync with `CHANGED_EVENT` in src-tauri/src/services/mcp/sessions.rs
const SESSIONS_EVENT = 'mcp://sessions'
// Keep in sync with `CHANGED_EVENT` in src-tauri/src/services/mcp/pipe.rs
const PIPE_EVENT = 'mcp://pipe'
// Keep in sync with `NEW_EVENT` in src-tauri/src/services/activity.rs
const ACTIVITY_EVENT = 'activity://new'

/** How long a toast stays up. */
const TOAST_SHOWN_MS = 7000

function errorMessage(e: unknown): string {
  if (typeof e === 'string') return e
  if (e instanceof Error) return e.message
  return 'Something went wrong.'
}

/** Settings → MCP: the access level an AI app connected over MCP gets. */
export const useMcpStore = defineStore('mcp', () => {
  const access = ref<McpAccess>('off')
  /** Whether `fetchStatus` has run — the activity sync only refreshes a
   *  store something has already shown. */
  const loaded = ref(false)
  const saving = ref(false)
  const error = ref<string | null>(null)

  const sessions = ref<McpSession[]>([])
  const bridge = ref<McpBridge | null>(null)
  /** Whether AI apps can connect, or why not (a release build has no log
   *  file, so this is where a pipe that won't open shows). */
  const pipe = ref<McpPipeStatus | null>(null)

  function apply(status: McpStatus) {
    access.value = status.access
    sessions.value = status.sessions
    bridge.value = status.bridge
    pipe.value = status.pipe
    loaded.value = true
  }

  /** Keeps the connected apps and the pipe's state current while Settings
   *  → MCP is open. */
  async function watchSessions(): Promise<UnlistenFn> {
    const unlisteners = await Promise.all([
      listen(SESSIONS_EVENT, () => fetchStatus()),
      listen(PIPE_EVENT, () => fetchStatus()),
    ])
    return () => unlisteners.forEach((unlisten) => unlisten())
  }

  // ---- call history

  const calls = ref<McpCall[]>([])
  const historyError = ref<string | null>(null)

  async function fetchHistory() {
    historyError.value = null
    try {
      calls.value = await invoke<McpCall[]>('list_mcp_calls', { limit: 200 })
    } catch (e) {
      historyError.value = errorMessage(e)
    }
  }

  async function clearHistory() {
    historyError.value = null
    try {
      await invoke('clear_mcp_calls')
      calls.value = []
    } catch (e) {
      historyError.value = errorMessage(e)
    }
  }

  // ---- config to copy

  const snippets = ref<McpConfigSnippet[]>([])

  async function fetchSnippets() {
    try {
      snippets.value = await invoke<McpConfigSnippet[]>('mcp_config_snippets')
    } catch (e) {
      error.value = errorMessage(e)
    }
  }

  // ---- toasts for what AI apps do

  const toasts = ref<McpToast[]>([])

  function dismissToast(id: number) {
    toasts.value = toasts.value.filter((toast) => toast.id !== id)
  }

  /** Shows a toast for each burst of changes an AI app makes. Call once,
   *  from the component that shows them. */
  async function watchToasts(): Promise<UnlistenFn> {
    const batcher = createToastBatcher((toast) => {
      toasts.value = [...toasts.value, toast]
      setTimeout(() => dismissToast(toast.id), TOAST_SHOWN_MS)
    })
    const unlisten = await listen<ActivityEntry>(ACTIVITY_EVENT, (event) =>
      batcher.receive(event.payload),
    )
    return () => {
      unlisten()
      batcher.dispose()
    }
  }

  async function fetchStatus() {
    try {
      apply(await invoke<McpStatus>('mcp_status'))
    } catch (e) {
      error.value = errorMessage(e)
    }
  }

  async function setAccess(level: McpAccess) {
    saving.value = true
    error.value = null
    try {
      apply(await invoke<McpStatus>('set_mcp_access', { level }))
    } catch (e) {
      error.value = errorMessage(e)
    } finally {
      saving.value = false
    }
  }

  /** Approvals waiting on Rezure's dialog, oldest first. The backend asks
   *  and decides; this only shows the question and sends the answer. */
  const approvals = ref<McpApprovalRequest[]>([])
  const approvalError = ref<string | null>(null)

  function addApproval(request: McpApprovalRequest) {
    if (approvals.value.some((a) => a.id === request.id)) return
    approvals.value = [...approvals.value, request].sort((a, b) => a.expiresAt - b.expiresAt)
  }

  function removeApproval(id: string) {
    approvals.value = approvals.value.filter((a) => a.id !== id)
  }

  /** Follows the questions as they're asked and settled, after loading the
   *  ones already waiting (asked before this window was listening). */
  async function watchApprovals(): Promise<UnlistenFn> {
    const unlisteners = await Promise.all([
      listen<McpApprovalRequest>(APPROVAL_EVENT, (event) => addApproval(event.payload)),
      listen<McpApprovalSettled>(APPROVAL_SETTLED_EVENT, (event) =>
        removeApproval(event.payload.id),
      ),
    ])
    try {
      for (const request of await invoke<McpApprovalRequest[]>('pending_mcp_approvals')) {
        addApproval(request)
      }
    } catch (e) {
      approvalError.value = errorMessage(e)
    }
    return () => unlisteners.forEach((unlisten) => unlisten())
  }

  async function respondApproval(id: string, allow: boolean) {
    approvalError.value = null
    try {
      await invoke('respond_mcp_approval', { id, allow })
    } catch (e) {
      // Most likely it ran out of time just now: the backend already said no.
      approvalError.value = errorMessage(e)
    } finally {
      removeApproval(id)
    }
  }

  return {
    access,
    loaded,
    saving,
    error,
    fetchStatus,
    setAccess,
    sessions,
    bridge,
    pipe,
    watchSessions,
    calls,
    historyError,
    fetchHistory,
    clearHistory,
    snippets,
    fetchSnippets,
    toasts,
    dismissToast,
    watchToasts,
    approvals,
    approvalError,
    watchApprovals,
    respondApproval,
  }
})
