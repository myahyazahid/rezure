import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { LogEntry, LogLevel, LogLine } from '@/types/log'

export const LOG_SERVICES = ['nginx', 'php', 'mariadb', 'postgres', 'mailpit', 'redis'] as const

// Keep in sync with `LOG_EVENT` in src-tauri/src/services/logs.rs
const LOG_EVENT = 'service://log'

/** Rolling buffer cap — a long-running dev database can log indefinitely.
 *  Also how much backlog is asked for on load. */
const MAX_ENTRIES = 1000

function timeOf(at: number) {
  return new Date(at).toLocaleTimeString('en-GB', { hour12: false })
}

/** A backend line as the Logs page shows it. The level comes worked out
 *  from Rust (`services::logs::classify`). */
function toEntry(line: LogLine): LogEntry {
  return {
    id: line.seq,
    time: timeOf(line.at),
    service: line.source,
    level: line.level,
    message: line.text,
  }
}

export const useLogsStore = defineStore('logs', () => {
  /** Newest first. */
  const entries = ref<LogEntry[]>([])
  const paused = ref(false)
  /** The newest `seq` shown, so a line both in the backlog and in an event
   *  that arrived while it loaded is shown once. */
  let lastSeq = 0

  function add(line: LogLine) {
    if (line.seq <= lastSeq) return
    lastSeq = line.seq
    entries.value.unshift(toEntry(line))
    if (entries.value.length > MAX_ENTRIES) {
      entries.value.length = MAX_ENTRIES
    }
  }

  /** Lines that arrived before the backlog did; added after it. */
  let early: LogLine[] | null = []

  async function load() {
    // Listening first, then asking for the backlog: a line written between
    // the two is in the backlog, in an event, or both, never neither.
    await listen<LogLine>(LOG_EVENT, (event) => {
      if (early) {
        early.push(event.payload)
        return
      }
      if (paused.value) return
      add(event.payload)
    })
    try {
      const backlog = await invoke<LogLine[]>('log_backlog', { lines: MAX_ENTRIES })
      backlog.forEach(add)
    } catch {
      // Without the backlog the page still shows what's written from now on.
    }
    const arrived = early ?? []
    early = null
    arrived.forEach(add)
  }

  load()

  const errorCount = computed(() => entries.value.filter((e) => e.level === 'error').length)

  function togglePause() {
    paused.value = !paused.value
  }

  /** Clears the page only: the lines stay in the backend's buffers. */
  function clear() {
    entries.value = []
  }

  function filtered(service: string | null, level: LogLevel | null, search: string) {
    const query = search.trim().toLowerCase()
    return entries.value.filter((entry) => {
      if (service && entry.service !== service) return false
      if (level && entry.level !== level) return false
      if (query && !entry.message.toLowerCase().includes(query)) return false
      return true
    })
  }

  return { entries, paused, errorCount, togglePause, clear, filtered }
})
