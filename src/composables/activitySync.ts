/**
 * Turns the activity stream into store refetches - the logic behind
 * `useActivity`, kept free of Vue, Pinia and Tauri so it can be tested on its
 * own (`npm run test:unit`). TahapFND-13 in
 * `docs/v3/rezure-app-v3.8-phases-tasks.md`.
 *
 * Two rules:
 *
 * - **Only other actors' changes.** The UI already refetches after its own
 *   actions, so an entry by `ui` is ignored. One by the supervisor, startup
 *   or (v3.9) an AI app over MCP is something the window hasn't seen.
 * - **Bursts are merged.** The first entry opens a window of
 *   {@link REFETCH_DELAY_MS}; every entry arriving in it joins the same run,
 *   and each refetch runs once per window however many entries asked for it.
 *   A restart (stop, start) or a profile switch (stop, select, start) then
 *   costs one refetch, not three. The window isn't extended by later
 *   entries, so a steady stream still refreshes the page instead of putting
 *   it off forever.
 */
import type { ActivityDomain, ActivityEntry } from '@/types/activity'

/** How long entries are collected before their refetches run. */
export const REFETCH_DELAY_MS = 300

/** Re-reads one store (or part of one) from the backend. */
export type Refetch = () => unknown

/** What to refetch for each domain. A domain left out refetches nothing. Use
 *  the same function for every domain that shares it: a refetch listed under
 *  two domains still runs once per window. */
export type Refetchers = Partial<Record<ActivityDomain, readonly Refetch[]>>

/** `setTimeout`/`clearTimeout`, swappable in a test. */
export interface Timers {
  set(run: () => void, ms: number): unknown
  clear(handle: unknown): void
}

const browserTimers: Timers = {
  set: (run, ms) => setTimeout(run, ms),
  clear: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
}

export interface SchedulerOptions {
  delayMs?: number
  timers?: Timers
  /** A refetch that threw or rejected. Default: ignored - a store that can
   *  fail keeps its own error for its page, and the next change or visit
   *  reads it again. */
  onError?: (error: unknown) => void
}

export interface RefetchScheduler {
  /** An entry from `activity://new`. */
  receive(entry: ActivityEntry): void
  /** A change in `domain` from outside the UI, known without an entry. */
  touch(domain: ActivityDomain): void
  /** Runs whatever is waiting now, instead of at the end of the window. */
  flush(): void
  /** Drops whatever is waiting and stops the timer. */
  dispose(): void
}

/** Whether an entry is a change the window didn't make itself. */
export function isFromElsewhere(entry: ActivityEntry): boolean {
  return entry.actor.kind !== 'ui'
}

export function createRefetchScheduler(
  refetchers: Refetchers,
  options: SchedulerOptions = {},
): RefetchScheduler {
  const delayMs = options.delayMs ?? REFETCH_DELAY_MS
  const timers = options.timers ?? browserTimers
  const onError = options.onError ?? (() => {})

  const pending = new Set<Refetch>()
  let handle: unknown = null

  function run() {
    handle = null
    const due = [...pending]
    pending.clear()
    for (const refetch of due) {
      try {
        Promise.resolve(refetch()).catch(onError)
      } catch (error) {
        onError(error)
      }
    }
  }

  function touch(domain: ActivityDomain) {
    const due = refetchers[domain]
    if (!due?.length) return
    for (const refetch of due) pending.add(refetch)
    if (handle === null) handle = timers.set(run, delayMs)
  }

  function stop() {
    if (handle !== null) timers.clear(handle)
    handle = null
  }

  return {
    receive(entry) {
      if (isFromElsewhere(entry)) touch(entry.domain)
    },
    touch,
    flush() {
      stop()
      if (pending.size) run()
    },
    dispose() {
      stop()
      pending.clear()
    },
  }
}
