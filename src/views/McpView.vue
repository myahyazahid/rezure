<script setup lang="ts">
import { computed, onActivated, onMounted, onUnmounted, ref } from 'vue'
import type { UnlistenFn } from '@tauri-apps/api/event'
import { useMcpStore } from '@/stores/mcp'
import type { McpAccess, McpCall, McpConfigSnippet } from '@/types/mcp'

/**
 * The MCP page (TahapMCP-12): the access level, whether the bridge is there
 * and which AI apps are connected, the config to paste into each app, and the
 * history of every call. Rezure never writes into an AI app's config: the
 * user pastes it.
 *
 * Its own menu rather than a section of Settings: it's visited while setting
 * up or checking on an AI app, and the call history is long enough to bury
 * everything else Settings holds.
 */
const mcp = useMcpStore()

/**
 * Each level as a card: a one-line tagline on the card itself, and what it
 * allows spelled out as chips under the row for the level that's picked, so
 * four long paragraphs don't have to be read to compare them. `tone` holds
 * whole class names (not built from parts) so Tailwind finds them.
 */
interface LevelCard {
  id: McpAccess
  label: string
  tagline: string
  /** SVG path(s) for the 24×24 icon. */
  icon: string
  tone: string
  can: string[]
  asks: string[]
  never: string[]
  note?: string
}

const LEVELS: LevelCard[] = [
  {
    id: 'off',
    label: 'Off',
    tagline: 'AI apps can’t connect.',
    icon: 'M12 3v8M6.3 6.8a8 8 0 1 0 11.4 0',
    tone: 'bg-neutral-500/15 text-neutral-600 dark:text-neutral-300',
    can: [],
    asks: [],
    never: ['Connect'],
    note: 'Nothing is listening.',
  },
  {
    id: 'readOnly',
    label: 'Read-only',
    tagline: 'Looks, never touches.',
    icon: 'M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12ZM12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6Z',
    tone: 'bg-sky-500/15 text-sky-600 dark:text-sky-300',
    can: ['Status', 'Projects', 'Logs', 'Versions'],
    asks: [],
    never: ['Change anything'],
  },
  {
    id: 'manage',
    label: 'Auto (safe)',
    tagline: 'Acts on its own, asks before anything permanent.',
    icon: 'M12 3l7 3v5c0 4.5-3 8.3-7 10-4-1.7-7-5.5-7-10V6l7-3ZM9 12l2 2 4-4',
    tone: 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-300',
    can: [
      'Everything Read-only does',
      'Start & stop services',
      'Install & switch versions',
      'New projects',
    ],
    asks: ['Drop a database', 'Delete a project'],
    never: [],
  },
  {
    id: 'full',
    label: 'Full access',
    tagline: 'Everything, no questions from Rezure.',
    icon: 'M13 3 4 14h7l-1 7 9-11h-7l1-7Z',
    tone: 'bg-amber-500/15 text-amber-600 dark:text-amber-300',
    can: [
      'Everything Auto does',
      'Drop databases',
      'Delete projects',
      'Export data',
      'Set passwords',
    ],
    asks: [],
    never: [],
    note: 'Your AI app may still ask you itself.',
  },
]

const currentLevel = computed(() => LEVELS.find((level) => level.id === mcp.access) ?? null)

const selectedApp = ref<McpConfigSnippet['id']>('claude-desktop')
const selected = computed(
  () => mcp.snippets.find((snippet) => snippet.id === selectedApp.value) ?? mcp.snippets[0],
)
const copied = ref(false)
const copyError = ref<string | null>(null)
const confirmingClear = ref(false)

async function copySnippet() {
  if (!selected.value) return
  copyError.value = null
  try {
    await navigator.clipboard.writeText(selected.value.text)
    copied.value = true
    setTimeout(() => (copied.value = false), 2000)
  } catch {
    copyError.value = 'Copying failed - select the text and copy it yourself.'
  }
}

async function clearHistory() {
  confirmingClear.value = false
  await mcp.clearHistory()
}

function when(ms: number): string {
  return new Date(ms).toLocaleString()
}

const APPROVAL_LABELS: Record<McpCall['approval'], string> = {
  not_needed: '-',
  approved: 'Approved',
  denied: 'Denied',
  timed_out: 'No answer',
}

let unlisten: UnlistenFn | undefined

function refresh() {
  mcp.fetchStatus()
  mcp.fetchHistory()
}

onMounted(async () => {
  mcp.fetchSnippets()
  unlisten = await mcp.watchSessions()
})
onActivated(refresh)
onUnmounted(() => unlisten?.())
</script>

<template>
  <section>
    <h1 class="text-[28px] leading-tight font-bold tracking-tight">MCP</h1>
    <p class="mt-1 text-sm text-neutral-500">
      How much an AI app you connect (Claude, Cursor, VS Code) may do in Rezure. Every call is
      recorded below, and Rezure shows a notice whenever an AI app changes something.
    </p>
    <p v-if="mcp.error" class="mt-3 text-sm text-red-600 dark:text-red-400">{{ mcp.error }}</p>

    <h2 class="mt-6 text-sm font-semibold text-neutral-900 dark:text-neutral-100">Access level</h2>
    <div class="glass mt-3 rounded-2xl p-2">
      <div
        role="radiogroup"
        aria-label="MCP access level"
        class="grid grid-cols-2 gap-2 lg:grid-cols-4"
      >
        <button
          v-for="level in LEVELS"
          :key="level.id"
          type="button"
          role="radio"
          :aria-checked="mcp.access === level.id"
          :disabled="mcp.saving"
          class="rounded-xl p-3 text-left transition disabled:opacity-60"
          :class="
            mcp.access === level.id ? 'glass-selected ring-2 ring-accent-500/60' : 'glass-ghost'
          "
          @click="mcp.setAccess(level.id)"
        >
          <span class="flex items-center gap-2.5">
            <span
              class="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg transition"
              :class="
                mcp.access === level.id
                  ? level.tone
                  : 'glass-inset text-neutral-500 dark:text-neutral-400'
              "
            >
              <svg
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                stroke-width="2"
                class="h-4 w-4"
                aria-hidden="true"
              >
                <path stroke-linecap="round" stroke-linejoin="round" :d="level.icon" />
              </svg>
            </span>
            <span class="text-sm font-semibold text-neutral-900 dark:text-neutral-100">
              {{ level.label }}
            </span>
          </span>
          <span class="mt-2 block text-xs leading-snug text-neutral-500">
            {{ level.tagline }}
          </span>
        </button>
      </div>

      <div
        v-if="currentLevel"
        class="flex flex-wrap items-center gap-1.5 px-2 pt-3 pb-1 text-xs"
        aria-live="polite"
      >
        <span
          v-for="item in currentLevel.can"
          :key="`can-${item}`"
          class="inline-flex items-center gap-1 rounded-full bg-emerald-500/10 px-2 py-0.5 font-medium text-emerald-700 dark:text-emerald-300"
        >
          <span aria-hidden="true">✓</span>{{ item }}
        </span>
        <span
          v-for="item in currentLevel.asks"
          :key="`asks-${item}`"
          class="inline-flex items-center gap-1 rounded-full bg-amber-500/10 px-2 py-0.5 font-medium text-amber-700 dark:text-amber-300"
          title="Rezure asks you first, every time"
        >
          <span aria-hidden="true">?</span>{{ item }}
          <span class="sr-only">(asks you first)</span>
        </span>
        <span
          v-for="item in currentLevel.never"
          :key="`never-${item}`"
          class="inline-flex items-center gap-1 rounded-full bg-neutral-500/10 px-2 py-0.5 font-medium text-neutral-500 line-through dark:text-neutral-400"
        >
          {{ item }}
        </span>
        <span v-if="currentLevel.asks.length" class="text-neutral-400">
          <span class="text-amber-600 dark:text-amber-400">?</span> asks you first
        </span>
        <span v-if="currentLevel.note" class="text-neutral-400">{{ currentLevel.note }}</span>
      </div>
    </div>

    <div class="glass mt-3 divide-y divide-neutral-900/8 rounded-2xl text-sm dark:divide-white/8">
      <div class="flex items-center justify-between gap-4 p-4">
        <span class="shrink-0 text-neutral-500">Bridge</span>
        <span
          v-if="mcp.bridge"
          class="truncate font-mono text-xs"
          :class="
            mcp.bridge.exists
              ? 'text-neutral-700 dark:text-neutral-300'
              : 'text-red-600 dark:text-red-400'
          "
          :title="mcp.bridge.path"
        >
          {{ mcp.bridge.exists ? mcp.bridge.path : `Not found: ${mcp.bridge.path}` }}
        </span>
      </div>
      <div
        v-if="mcp.access !== 'off' && mcp.pipe?.error"
        class="flex items-start justify-between gap-4 p-4"
        role="alert"
      >
        <span class="shrink-0 text-neutral-500">Pipe</span>
        <span class="text-right text-xs text-red-600 dark:text-red-400">
          {{ mcp.pipe.error }}
          <span v-if="mcp.pipe.failedAt" class="block text-neutral-400">
            {{ when(mcp.pipe.failedAt) }}
          </span>
        </span>
      </div>
      <div class="flex items-start justify-between gap-4 p-4">
        <span class="shrink-0 text-neutral-500">Connected</span>
        <span v-if="mcp.access === 'off'" class="text-xs text-neutral-400">MCP is off</span>
        <span v-else-if="!mcp.sessions.length" class="text-xs text-neutral-400"
          >No AI app right now</span
        >
        <ul v-else class="text-right text-xs text-neutral-700 dark:text-neutral-300">
          <li v-for="session in mcp.sessions" :key="session.id">
            {{ session.client ?? 'An AI app' }}
            <span class="text-neutral-400">since {{ when(session.since) }}</span>
          </li>
        </ul>
      </div>
    </div>

    <div class="glass mt-3 rounded-2xl p-4">
      <p class="font-semibold text-neutral-900 dark:text-neutral-100">Connect an AI app</p>
      <p class="mt-0.5 text-xs text-neutral-500">
        Copy the config for your app and paste it where it says. Rezure doesn't change your AI app's
        files itself.
      </p>
      <div class="mt-3 flex flex-wrap gap-2" role="tablist" aria-label="AI app">
        <button
          v-for="snippet in mcp.snippets"
          :key="snippet.id"
          type="button"
          role="tab"
          :aria-selected="selected?.id === snippet.id"
          class="rounded-full px-3 py-1 text-xs font-semibold transition"
          :class="
            selected?.id === snippet.id ? 'glass-selected ring-2 ring-accent-500/60' : 'glass-ghost'
          "
          @click="selectedApp = snippet.id"
        >
          {{ snippet.app }}
        </button>
      </div>
      <template v-if="selected">
        <p class="mt-3 text-xs text-neutral-500">
          Paste into {{ selected.target }}.
          <template v-if="selected.language !== 'shell'">
            Already have other MCP servers there? Keep them and add only the
            <code class="font-mono">rezure</code> entry.
          </template>
        </p>
        <pre
          class="glass-inset mt-2 overflow-x-auto rounded-xl p-3 font-mono text-xs text-neutral-800 select-all dark:text-neutral-200"
          >{{ selected.text }}</pre>
        <div class="mt-2 flex items-center gap-3">
          <button
            type="button"
            class="glass-accent rounded-full px-4 py-1.5 text-xs font-semibold transition"
            @click="copySnippet"
          >
            {{ copied ? 'Copied' : 'Copy config' }}
          </button>
          <span v-if="copyError" class="text-xs text-red-600 dark:text-red-400">{{
            copyError
          }}</span>
          <span v-if="mcp.access === 'off'" class="text-xs text-neutral-500">
            Pick a level above too - with MCP off, the app connects but can't do anything.
          </span>
        </div>
      </template>
    </div>

    <div id="mcp-history" class="glass mt-3 rounded-2xl p-4">
      <div class="flex items-center justify-between gap-4">
        <div>
          <p class="font-semibold text-neutral-900 dark:text-neutral-100">Call history</p>
          <p class="mt-0.5 text-xs text-neutral-500">
            The last 200 of up to 1,000 kept. Passwords and secrets are hidden.
          </p>
        </div>
        <div class="flex shrink-0 gap-2">
          <button
            type="button"
            class="glass-btn rounded-full px-3 py-1.5 text-xs font-semibold text-neutral-700 dark:text-neutral-200"
            @click="mcp.fetchHistory()"
          >
            Refresh
          </button>
          <button
            v-if="!confirmingClear"
            type="button"
            class="glass-btn rounded-full px-3 py-1.5 text-xs font-semibold text-neutral-700 disabled:opacity-50 dark:text-neutral-200"
            :disabled="!mcp.calls.length"
            @click="confirmingClear = true"
          >
            Clear
          </button>
          <button
            v-else
            type="button"
            class="rounded-full bg-red-600 px-3 py-1.5 text-xs font-semibold text-white hover:bg-red-700"
            @click="clearHistory"
          >
            Clear all
          </button>
        </div>
      </div>
      <p v-if="mcp.historyError" class="mt-2 text-xs text-red-600 dark:text-red-400">
        {{ mcp.historyError }}
      </p>
      <p v-if="!mcp.calls.length" class="mt-3 text-xs text-neutral-400">No calls yet.</p>
      <div v-else class="mt-3 max-h-96 overflow-auto">
        <table class="w-full text-left text-xs">
          <thead class="text-neutral-500">
            <tr>
              <th class="py-1 pr-3 font-medium">When</th>
              <th class="py-1 pr-3 font-medium">App</th>
              <th class="py-1 pr-3 font-medium">Tool</th>
              <th class="py-1 pr-3 font-medium">Approval</th>
              <th class="py-1 pr-3 font-medium">Result</th>
              <th class="py-1 text-right font-medium">Took</th>
            </tr>
          </thead>
          <tbody
            class="divide-y divide-neutral-900/8 text-neutral-700 dark:divide-white/8 dark:text-neutral-300"
          >
            <tr v-for="call in mcp.calls" :key="call.id" :title="call.args">
              <td class="py-1.5 pr-3 whitespace-nowrap">{{ when(call.at) }}</td>
              <td class="py-1.5 pr-3">{{ call.client }}</td>
              <td class="py-1.5 pr-3 font-mono">{{ call.tool }}</td>
              <td class="py-1.5 pr-3">{{ APPROVAL_LABELS[call.approval] }}</td>
              <td
                class="max-w-xs truncate py-1.5 pr-3"
                :class="call.outcome === 'error' ? 'text-red-600 dark:text-red-400' : ''"
                :title="call.message ?? ''"
              >
                {{ call.outcome === 'ok' ? 'OK' : (call.message ?? 'Error') }}
              </td>
              <td class="py-1.5 text-right tabular-nums">{{ call.durationMs }} ms</td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>
  </section>
</template>
