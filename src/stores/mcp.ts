import { defineStore } from 'pinia'
import { ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { McpAccess, McpApprovalRequest, McpApprovalSettled, McpStatus } from '@/types/mcp'

// Keep in sync with `ASK_EVENT` / `SETTLED_EVENT` in
// src-tauri/src/services/mcp/approval.rs
const APPROVAL_EVENT = 'mcp://approval'
const APPROVAL_SETTLED_EVENT = 'mcp://approval-settled'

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

  function apply(status: McpStatus) {
    access.value = status.access
    loaded.value = true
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
    approvals,
    approvalError,
    watchApprovals,
    respondApproval,
  }
})
