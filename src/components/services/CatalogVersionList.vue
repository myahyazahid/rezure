<script setup lang="ts">
import { computed, ref } from 'vue'
import type { InstallProgress } from '@/types/binary'
import { cancelOperation, startedBy } from '@/composables/installProgress'

export interface CatalogEntry {
  version: string
  latest: boolean
  installed: boolean
  /** YYYY-MM-DD, when the runtime's index reports one (PHP, MariaDB, Node). */
  released?: string
  /** Archive size as the index reports it (PHP only). */
  size?: string
  /** LTS codename, or null for a Current release (Node only). */
  lts?: string | null
  /** npm version bundled with the release (Node only). */
  npm?: string | null
}

const props = defineProps<{
  releases: CatalogEntry[]
  loading: boolean
  error: string | null
  /** The version currently downloading, or null. */
  installingVersion: string | null
  progress: (version: string) => InstallProgress | null
  /** Shown while loading and in the retry message, e.g. "php.net's release
   *  index". */
  sourceLabel: string
}>()

const emit = defineEmits<{ install: [version: string]; retry: [] }>()

const busy = computed(() => props.installingVersion !== null)

/** Whether `release` is being installed right now: from here, or by someone
 *  else (an AI app over MCP) — their progress events show it just the same. */
function installing(release: CatalogEntry) {
  return (
    !release.installed &&
    (props.installingVersion === release.version || props.progress(release.version) !== null)
  )
}

/** "Claude Code" for an install an AI app started; `null` for the user's. */
function startedByOther(version: string) {
  return startedBy(props.progress(version)?.actor)
}

/** Versions whose Cancel was pressed, until their install stops. */
const cancelling = ref<Set<string>>(new Set())

async function cancel(version: string) {
  const operationId = props.progress(version)?.operationId
  if (!operationId) return
  cancelling.value.add(version)
  try {
    await cancelOperation(operationId)
  } finally {
    cancelling.value.delete(version)
  }
}

function stageLabel(version: string) {
  switch (props.progress(version)?.stage) {
    case 'downloading':
      return 'Downloading…'
    case 'verifying':
      return 'Verifying…'
    case 'extracting':
      return 'Extracting…'
    default:
      return 'Installing…'
  }
}

function progressPercent(version: string) {
  const p = props.progress(version)
  if (!p || !p.totalBytes) return null
  return Math.min(100, Math.round((p.downloadedBytes / p.totalBytes) * 100))
}
</script>

<template>
  <p v-if="loading" class="py-6 text-center text-sm text-neutral-500">Reading {{ sourceLabel }}…</p>

  <div
    v-else-if="error"
    class="rounded-2xl border border-amber-300/60 bg-amber-100/50 px-4 py-3 text-sm text-amber-900 dark:border-amber-500/25 dark:bg-amber-500/10 dark:text-amber-200"
  >
    Couldn't reach {{ sourceLabel }}: {{ error }}
    <button type="button" class="ml-1 font-semibold underline" @click="emit('retry')">Retry</button>
  </div>

  <p v-else-if="releases.length === 0" class="py-6 text-center text-sm text-neutral-500">
    Nothing to install from here right now.
  </p>

  <div v-else class="flex flex-col gap-2">
    <div v-for="release in releases" :key="release.version" class="glass-inset rounded-2xl p-3.5">
      <div class="flex items-center gap-3">
        <div class="min-w-0 flex-1">
          <div class="flex items-center gap-2">
            <span class="font-mono font-semibold text-neutral-900 dark:text-neutral-100">
              {{ release.version }}
            </span>
            <span
              v-if="release.latest"
              class="rounded-full bg-accent-500/15 px-2 py-0.5 text-[10px] font-bold tracking-wide text-accent-600 uppercase dark:bg-accent-500/15 dark:text-accent-400"
            >
              Latest
            </span>
            <span
              v-else-if="release.lts"
              class="rounded-full bg-emerald-500/15 px-2 py-0.5 text-[10px] font-bold tracking-wide text-emerald-600 uppercase dark:bg-emerald-500/15 dark:text-emerald-400"
            >
              LTS {{ release.lts }}
            </span>
          </div>
          <p class="mt-0.5 text-xs text-neutral-500">
            <template v-if="installing(release)">
              {{ stageLabel(release.version) }}
              <template v-if="startedByOther(release.version)">
                by {{ startedByOther(release.version) }}
              </template>
            </template>
            <template v-else-if="release.released || release.size || release.npm">
              {{
                [
                  release.released ? `Released ${release.released}` : null,
                  release.size,
                  release.npm ? `npm ${release.npm}` : null,
                ]
                  .filter(Boolean)
                  .join(' · ')
              }}
            </template>
          </p>
        </div>

        <button
          v-if="installing(release) && progress(release.version)?.operationId"
          type="button"
          class="glass-ghost shrink-0 rounded-full px-4 py-2 text-sm font-semibold transition disabled:opacity-50"
          :disabled="cancelling.has(release.version)"
          title="Stop this install - nothing half-downloaded is left behind"
          @click="cancel(release.version)"
        >
          {{ cancelling.has(release.version) ? 'Cancelling…' : 'Cancel' }}
        </button>
        <button
          v-else-if="!release.installed"
          type="button"
          class="glass-accent shrink-0 rounded-full px-4 py-2 text-sm font-semibold transition disabled:opacity-50"
          :disabled="busy || installing(release)"
          @click="emit('install', release.version)"
        >
          {{ installing(release) ? 'Installing…' : 'Install' }}
        </button>
        <span
          v-else
          class="glass-inset shrink-0 rounded-full px-4 py-2 text-sm font-semibold text-neutral-400 dark:text-neutral-500"
        >
          Installed
        </span>
      </div>

      <div
        v-if="installing(release)"
        class="mt-3 h-1.5 overflow-hidden rounded-full bg-neutral-900/10 dark:bg-white/10"
      >
        <div
          class="h-full rounded-full bg-linear-to-r from-accent-500 to-accent-alt transition-all"
          :class="progressPercent(release.version) === null ? 'w-1/3 animate-pulse' : ''"
          :style="
            progressPercent(release.version) !== null
              ? { width: `${progressPercent(release.version)}%` }
              : undefined
          "
        ></div>
      </div>
    </div>
  </div>
</template>
