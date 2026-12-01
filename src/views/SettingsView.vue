<script setup lang="ts">
import { onActivated } from 'vue'
import { useSettingsStore } from '@/stores/settings'
import { useMcpStore } from '@/stores/mcp'
import BasePill from '@/components/common/BasePill.vue'
import type { McpAccess } from '@/types/mcp'

const settingsStore = useSettingsStore()
const mcpStore = useMcpStore()

// `onActivated`, not `onMounted`: the view is kept alive, so it mounts once
// and this is what runs on every return to the page. It fires on the first
// mount too, so nothing is lost by the swap.
onActivated(() => {
  settingsStore.fetchAll()
  settingsStore.fetchStoragePaths()
  settingsStore.fetchEditors()
  mcpStore.fetchStatus()
})

// The short version: each level's full explanation, the connection status
// and the config to copy into an AI app arrive with the full MCP panel.
const MCP_LEVELS: { id: McpAccess; label: string; hint: string }[] = [
  { id: 'off', label: 'Off', hint: 'No AI app can connect.' },
  { id: 'readOnly', label: 'Read-only', hint: 'Reads status, projects and logs.' },
  { id: 'manage', label: 'Manage', hint: 'Also acts; deleting asks you first.' },
  { id: 'full', label: 'Full access', hint: 'Everything, without asking.' },
]

function onPortChange(event: Event) {
  const port = Number((event.target as HTMLInputElement).value)
  if (Number.isFinite(port) && port > 0 && port <= 65535) {
    settingsStore.setDefaultPort(port)
  }
}

const PATH_ROWS = [
  { key: 'wwwRoot', label: 'Projects' },
  { key: 'binariesDir', label: 'Downloaded binaries' },
  { key: 'dropInDir', label: 'PHP drop-in folder' },
  { key: 'dumpsDir', label: 'Database exports' },
] as const
</script>

<template>
  <section>
    <h1 class="text-2xl font-semibold text-neutral-900 dark:text-neutral-100">Settings</h1>
    <p class="mt-1 text-sm text-neutral-500">Configure paths, ports, and PHP versions.</p>

    <p v-if="settingsStore.error" class="mt-3 text-sm text-red-600 dark:text-red-400">
      {{ settingsStore.error }}
    </p>

    <div class="mt-6">
      <h2 class="text-sm font-semibold text-neutral-900 dark:text-neutral-100">General</h2>
      <p class="mt-0.5 text-xs text-neutral-500">
        How Rezure starts and what it does in the background.
      </p>

      <div class="glass mt-3 divide-y divide-neutral-900/8 rounded-2xl dark:divide-white/8">
        <div class="flex items-center justify-between gap-4 p-4">
          <div>
            <p class="font-semibold text-neutral-900 dark:text-neutral-100">
              Start Rezure with Windows
            </p>
            <p class="mt-0.5 text-xs text-neutral-500">
              Opens at sign-in. Services ticked "Start when Rezure opens" (in a service's ⋮ menu)
              come up with it{{
                settingsStore.startOnLaunch.length
                  ? ` - now ${settingsStore.startOnLaunch.join(', ')}`
                  : ''
              }}.
            </p>
          </div>
          <button
            type="button"
            role="switch"
            :aria-checked="settingsStore.startWithWindows"
            class="relative h-6 w-11 shrink-0 rounded-full transition"
            :class="
              settingsStore.startWithWindows
                ? 'bg-accent-600'
                : 'bg-neutral-900/15 dark:bg-white/15'
            "
            @click="settingsStore.setStartWithWindows(!settingsStore.startWithWindows)"
          >
            <span
              class="absolute top-0.5 h-5 w-5 rounded-full bg-white shadow transition"
              :class="settingsStore.startWithWindows ? 'left-5' : 'left-0.5'"
            />
          </button>
        </div>

        <div class="flex items-center justify-between gap-4 p-4">
          <div>
            <p class="font-semibold text-neutral-900 dark:text-neutral-100">
              Keep running in tray on close
            </p>
            <p class="mt-0.5 text-xs text-neutral-500">Closing the window leaves services up.</p>
          </div>
          <button
            type="button"
            role="switch"
            :aria-checked="settingsStore.keepInTrayOnClose"
            class="relative h-6 w-11 shrink-0 rounded-full transition"
            :class="
              settingsStore.keepInTrayOnClose
                ? 'bg-accent-600'
                : 'bg-neutral-900/15 dark:bg-white/15'
            "
            @click="settingsStore.setKeepInTrayOnClose(!settingsStore.keepInTrayOnClose)"
          >
            <span
              class="absolute top-0.5 h-5 w-5 rounded-full bg-white shadow transition"
              :class="settingsStore.keepInTrayOnClose ? 'left-5' : 'left-0.5'"
            />
          </button>
        </div>

        <div class="flex items-center justify-between gap-4 p-4">
          <div>
            <p class="font-semibold text-neutral-900 dark:text-neutral-100">
              Notify when a service crashes
            </p>
            <p class="mt-0.5 text-xs text-neutral-500">
              A tray toast the moment a process exits unexpectedly.
            </p>
          </div>
          <button
            type="button"
            role="switch"
            :aria-checked="settingsStore.notifyOnCrash"
            class="relative h-6 w-11 shrink-0 rounded-full transition"
            :class="
              settingsStore.notifyOnCrash ? 'bg-accent-600' : 'bg-neutral-900/15 dark:bg-white/15'
            "
            @click="settingsStore.setNotifyOnCrash(!settingsStore.notifyOnCrash)"
          >
            <span
              class="absolute top-0.5 h-5 w-5 rounded-full bg-white shadow transition"
              :class="settingsStore.notifyOnCrash ? 'left-5' : 'left-0.5'"
            />
          </button>
        </div>
      </div>
    </div>

    <div class="mt-6">
      <h2 class="text-sm font-semibold text-neutral-900 dark:text-neutral-100">Code editor</h2>
      <p class="mt-0.5 text-xs text-neutral-500">
        What the editor button on each project opens its folder in.
      </p>

      <div
        role="radiogroup"
        aria-label="Code editor"
        class="glass mt-3 grid grid-cols-2 gap-2 rounded-2xl p-3 sm:grid-cols-3"
      >
        <button
          v-for="editor in settingsStore.editors"
          :key="editor.id"
          type="button"
          role="radio"
          :aria-checked="settingsStore.codeEditor === editor.id"
          class="flex items-center gap-3 rounded-xl px-3 py-2.5 text-left transition"
          :class="
            settingsStore.codeEditor === editor.id
              ? 'glass-selected ring-2 ring-accent-500/60'
              : 'glass-ghost'
          "
          :title="
            editor.installed
              ? `Open projects in ${editor.name}`
              : `${editor.name} wasn't found on this machine - projects will open in it once it's installed`
          "
          @click="settingsStore.setCodeEditor(editor.id)"
        >
          <img v-if="editor.icon" :src="editor.icon" alt="" class="h-5 w-5 shrink-0" />
          <svg
            v-else
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            class="h-5 w-5 shrink-0 text-neutral-400"
          >
            <path
              stroke-linecap="round"
              stroke-linejoin="round"
              d="m8 7-5 5 5 5M16 7l5 5-5 5M14 4l-4 16"
            />
          </svg>
          <span class="min-w-0">
            <span
              class="block truncate text-sm font-semibold text-neutral-900 dark:text-neutral-100"
            >
              {{ editor.name }}
            </span>
            <span class="block text-xs text-neutral-500">
              {{ editor.installed ? 'Installed' : 'Not found' }}
            </span>
          </span>
        </button>
        <p v-if="!settingsStore.editors.length" class="col-span-full p-1 text-xs text-neutral-400">
          Looking for installed editors…
        </p>
      </div>
    </div>

    <div class="mt-6">
      <h2 class="text-sm font-semibold text-neutral-900 dark:text-neutral-100">Domains</h2>
      <p class="mt-0.5 text-xs text-neutral-500">Applied to every generated virtual host.</p>

      <div class="glass mt-3 divide-y divide-neutral-900/8 rounded-2xl dark:divide-white/8">
        <div class="flex items-center justify-between gap-4 p-4">
          <div>
            <p class="font-semibold text-neutral-900 dark:text-neutral-100">Domain suffix</p>
            <p class="mt-0.5 text-xs text-neutral-500">
              Every project is served at <code class="font-mono">name.test</code>, the suffix
              reserved for local development. <code class="font-mono">.dev</code> is forced to HTTPS
              by browsers and <code class="font-mono">.local</code> is claimed by mDNS, so neither
              reaches a site served over plain HTTP.
            </p>
          </div>
          <BasePill variant="mono" class="shrink-0">.test</BasePill>
        </div>

        <div class="flex items-center justify-between gap-4 p-4">
          <div>
            <p class="font-semibold text-neutral-900 dark:text-neutral-100">
              Auto-write hosts entries
            </p>
            <p class="mt-0.5 text-xs text-neutral-500">
              Syncs once at startup so new projects resolve without an extra UAC prompt each time.
            </p>
          </div>
          <button
            type="button"
            role="switch"
            :aria-checked="settingsStore.autoWriteHosts"
            class="relative h-6 w-11 shrink-0 rounded-full transition"
            :class="
              settingsStore.autoWriteHosts ? 'bg-accent-600' : 'bg-neutral-900/15 dark:bg-white/15'
            "
            @click="settingsStore.setAutoWriteHosts(!settingsStore.autoWriteHosts)"
          >
            <span
              class="absolute top-0.5 h-5 w-5 rounded-full bg-white shadow transition"
              :class="settingsStore.autoWriteHosts ? 'left-5' : 'left-0.5'"
            />
          </button>
        </div>
      </div>
    </div>

    <div class="mt-6">
      <h2 class="text-sm font-semibold text-neutral-900 dark:text-neutral-100">MCP</h2>
      <p class="mt-0.5 text-xs text-neutral-500">
        How much an AI app you connect (Claude, Cursor, VS Code) may do in Rezure.
      </p>
      <p v-if="mcpStore.error" class="mt-2 text-xs text-red-600 dark:text-red-400">
        {{ mcpStore.error }}
      </p>

      <div
        role="radiogroup"
        aria-label="MCP access level"
        class="glass mt-3 grid grid-cols-2 gap-2 rounded-2xl p-3 sm:grid-cols-4"
      >
        <button
          v-for="level in MCP_LEVELS"
          :key="level.id"
          type="button"
          role="radio"
          :aria-checked="mcpStore.access === level.id"
          :disabled="mcpStore.saving"
          class="rounded-xl px-3 py-2.5 text-left transition disabled:opacity-60"
          :class="
            mcpStore.access === level.id
              ? 'glass-selected ring-2 ring-accent-500/60'
              : 'glass-ghost'
          "
          @click="mcpStore.setAccess(level.id)"
        >
          <span class="block text-sm font-semibold text-neutral-900 dark:text-neutral-100">
            {{ level.label }}
          </span>
          <span class="block text-xs text-neutral-500">{{ level.hint }}</span>
        </button>
      </div>
    </div>

    <div class="glass mt-6 rounded-2xl">
      <div class="glass-divider flex items-center justify-between gap-4 border-b p-4">
        <div>
          <p class="font-semibold text-neutral-900 dark:text-neutral-100">Default port</p>
          <p class="mt-0.5 text-xs text-neutral-500">Used to pre-fill new virtual hosts.</p>
        </div>
        <input
          type="number"
          min="1"
          max="65535"
          :value="settingsStore.defaultPort"
          class="glass-inset w-24 rounded-lg px-3 py-1.5 text-right text-sm text-neutral-900 focus:border-accent-400/70 focus:outline-none dark:text-neutral-100"
          @change="onPortChange"
        />
      </div>
    </div>

    <div class="mt-6">
      <h2 class="text-sm font-semibold text-neutral-900 dark:text-neutral-100">
        Where things live
      </h2>
      <p class="mt-0.5 text-xs text-neutral-500">
        Read-only - Rezure scans these folders directly, so there's nothing to redirect.
      </p>

      <div class="glass mt-3 divide-y divide-neutral-900/8 rounded-2xl dark:divide-white/8">
        <div
          v-for="row in PATH_ROWS"
          :key="row.key"
          class="flex items-center justify-between gap-4 p-4 text-sm"
        >
          <span class="shrink-0 text-neutral-500">{{ row.label }}</span>
          <span
            v-if="settingsStore.storagePaths"
            class="truncate font-mono text-xs text-neutral-700 dark:text-neutral-300"
            :title="settingsStore.storagePaths[row.key]"
          >
            {{ settingsStore.storagePaths[row.key] }}
          </span>
          <span v-else class="text-xs text-neutral-400">-</span>
        </div>
      </div>
    </div>
  </section>
</template>
