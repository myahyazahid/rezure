import { defineStore } from 'pinia'
import { ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import type { McpAccess, McpStatus } from '@/types/mcp'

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

  return { access, loaded, saving, error, fetchStatus, setAccess }
})
