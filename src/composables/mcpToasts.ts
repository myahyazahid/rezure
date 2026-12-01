/**
 * Toasts for what an AI app does over MCP (TahapMCP-12) - the logic, kept
 * free of Vue, Pinia and Tauri so it can be tested on its own
 * (`npm run test:unit`).
 *
 * - **Only AI changes.** An `activity://new` entry by `mcp` is a change an AI
 *   app made: read tools record nothing, so every such entry changed
 *   something. The user's own actions, the supervisor's and startup's get no
 *   toast.
 * - **Bursts are merged, per app.** The first entry from an app opens a
 *   window of {@link TOAST_WINDOW_MS}; whatever else that app does in it
 *   becomes one toast ("Claude Code did 4 things").
 * - **Destructive changes and sharing warn.** A drop, delete, remove,
 *   recreate, force-stop or import, a LocalDB switch, and a project going
 *   public use the warning style.
 *
 * This only words what the backend recorded; nothing here decides anything.
 */
import type { ActivityEntry } from '@/types/activity'
import type { Timers } from '@/composables/activitySync'

/** How long an app's changes are gathered into one toast. */
export const TOAST_WINDOW_MS = 3000

/** One toast to show. */
export interface McpToast {
  /** Unique, for the list's keys and for dismissing. */
  id: number
  client: string
  /** The headline: "Claude Code restarted mysql". */
  message: string
  /** Each change on its own line, when there were several. */
  lines: string[]
  warning: boolean
  /** Whether any of them failed. */
  failed: boolean
}

/** Whether `entry` is a change an AI app made. */
export function isAiChange(entry: ActivityEntry): boolean {
  return entry.actor.kind === 'mcp'
}

const WARNING_ACTIONS = new Set(['drop', 'delete', 'remove', 'recreate', 'force_stop', 'import'])

/** Whether `entry` deserves the warning style. */
export function isWarning(entry: ActivityEntry): boolean {
  if (WARNING_ACTIONS.has(entry.action)) return true
  if (entry.domain === 'localDb' && entry.action === 'switch') return true
  return entry.domain === 'share' && entry.action !== 'stop'
}

const PAST: Record<string, string> = {
  start: 'started',
  stop: 'stopped',
  restart: 'restarted',
  force_stop: 'force-stopped',
  install: 'installed',
  remove: 'removed',
  create: 'created',
  drop: 'dropped',
  delete: 'deleted',
  link: 'linked',
  unlink: 'unlinked',
  switch: 'switched to',
  export: 'exported',
  import: 'imported into',
  add: 'added',
  recreate: 'recreated',
  free_port: 'freed port',
  set_extension: 'changed extensions of PHP',
}

/** One change in words, without the app's name: "restarted mysql". */
export function describe(entry: ActivityEntry): string {
  let what: string
  if (entry.domain === 'share') {
    what = `${entry.action === 'stop' ? 'stopped sharing' : 'shared'} ${entry.target}`
  } else {
    const verb = PAST[entry.action] ?? entry.action.replace(/_/g, ' ')
    what = `${verb} ${entry.target}`
  }
  if (entry.outcome.status === 'failed') {
    return `tried: ${what} - failed (${entry.outcome.message})`
  }
  return what
}

/** The toast for one app's `entries` (oldest first). */
export function toastFor(id: number, client: string, entries: ActivityEntry[]): McpToast {
  const failed = entries.some((entry) => entry.outcome.status === 'failed')
  const message =
    entries.length === 1
      ? `${client} ${describe(entries[0]!)}`
      : `${client} did ${entries.length} things${failed ? ' (some failed)' : ''}`
  return {
    id,
    client,
    message,
    lines: entries.length === 1 ? [] : entries.map(describe),
    warning: entries.some(isWarning),
    failed,
  }
}

const browserTimers: Timers = {
  set: (run, ms) => setTimeout(run, ms),
  clear: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
}

export interface ToastBatcher {
  /** An entry from `activity://new`; anything not by an AI app is ignored. */
  receive(entry: ActivityEntry): void
  /** Drops what's waiting and stops the timers. */
  dispose(): void
}

/** Gathers AI apps' changes into toasts, one per app per window. */
export function createToastBatcher(
  show: (toast: McpToast) => void,
  options: { windowMs?: number; timers?: Timers } = {},
): ToastBatcher {
  const windowMs = options.windowMs ?? TOAST_WINDOW_MS
  const timers = options.timers ?? browserTimers
  const waiting = new Map<string, { entries: ActivityEntry[]; handle: unknown }>()
  let next = 1

  return {
    receive(entry) {
      if (entry.actor.kind !== 'mcp') return
      const client = entry.actor.client
      const open = waiting.get(client)
      if (open) {
        open.entries.push(entry)
        return
      }
      const batch = { entries: [entry], handle: null as unknown }
      batch.handle = timers.set(() => {
        waiting.delete(client)
        show(toastFor(next++, client, batch.entries))
      }, windowMs)
      waiting.set(client, batch)
    },
    dispose() {
      for (const batch of waiting.values()) timers.clear(batch.handle)
      waiting.clear()
    },
  }
}
