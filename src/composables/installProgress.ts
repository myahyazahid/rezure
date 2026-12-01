import type { Ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { InstallProgress } from '@/types/binary'
import type { Actor, OperationTag } from '@/types/activity'

// Keep in sync with `PROGRESS_EVENT` in src-tauri/src/services/binaries.rs
const PROGRESS_EVENT = 'binary://install-progress'
// Keep in sync with `FINISHED_EVENT` in src-tauri/src/services/progress.rs
const FINISHED_EVENT = 'operation://finished'

/**
 * Keeps `progress` (keyed by each store's own install id) up to date with
 * every install's progress events — the ones started here and the ones an AI
 * app started over MCP alike — and drops an entry once its operation says
 * it's finished, so a progress bar never outlives its install.
 */
export function trackInstallProgress(progress: Ref<Record<string, InstallProgress>>) {
  const listening = [
    listen<InstallProgress>(PROGRESS_EVENT, (event) => {
      progress.value[event.payload.id] = event.payload
    }),
    listen<OperationTag>(FINISHED_EVENT, (event) => {
      for (const [id, entry] of Object.entries(progress.value)) {
        if (entry.operationId === event.payload.operationId) delete progress.value[id]
      }
    }),
  ]
  // Not running inside Tauri (a unit test): nothing to listen to.
  for (const started of listening) started.catch(() => null)
}

/**
 * Asks the running operation behind a progress event to stop — the Cancel
 * on an install's progress bar. Resolves `false` when it had already
 * finished.
 */
export function cancelOperation(operationId: string): Promise<boolean> {
  return invoke<boolean>('cancel_operation', { operationId })
}

/** Who started an operation, for "by …" beside its progress — `null` for
 *  the user themselves, who needs no label. */
export function startedBy(actor: Actor | undefined): string | null {
  switch (actor?.kind) {
    case 'mcp':
      return actor.client
    case 'supervisor':
      return 'the supervisor'
    case 'startup':
      return 'Rezure at startup'
    default:
      return null
  }
}
