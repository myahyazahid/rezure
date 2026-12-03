<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { open as openFolderDialog } from '@tauri-apps/plugin-dialog'
import { usePhpStore } from '@/stores/php'
import { useBinariesStore } from '@/stores/binaries'
import { useComposerStore } from '@/stores/composer'
import { useNodeStore } from '@/stores/node'
import { usePostgresStore } from '@/stores/postgres'
import TechIcon from '@/components/common/TechIcon.vue'
import CatalogVersionList from '@/components/services/CatalogVersionList.vue'
import LicenseConsentModal from '@/components/common/LicenseConsentModal.vue'
import { useLicensedInstall } from '@/composables/useLicensedInstall'

const emit = defineEmits<{ close: [] }>()

const phpStore = usePhpStore()
const binariesStore = useBinariesStore()
const composerStore = useComposerStore()
const nodeStore = useNodeStore()
const postgresStore = usePostgresStore()

type Runtime =
  | 'php'
  | 'nginx'
  | 'mariadb'
  | 'postgres'
  | 'mailpit'
  | 'redis'
  | 'sqllocaldb'
  | 'composer'
  | 'node'

const RUNTIMES: { id: Runtime; label: string; icon: string }[] = [
  { id: 'php', label: 'PHP', icon: 'php' },
  { id: 'nginx', label: 'Nginx', icon: 'nginx' },
  { id: 'mariadb', label: 'MariaDB', icon: 'mariadb' },
  { id: 'postgres', label: 'PostgreSQL', icon: 'postgres' },
  { id: 'mailpit', label: 'Mailpit', icon: 'mailpit' },
  { id: 'redis', label: 'Redis', icon: 'redis' },
  { id: 'sqllocaldb', label: 'SQL Server LocalDB', icon: 'sqlserver' },
  { id: 'composer', label: 'Composer', icon: 'composer' },
  { id: 'node', label: 'Node.js', icon: 'node' },
]

/** Runtimes with pinned, checksummed builds rather than a live catalog — in
 *  `binaries::MANIFEST`, or for LocalDB in `services::msi`. Nginx, Mailpit
 *  and Redis have one build, whose id is the runtime's; LocalDB has one per SQL Server
 *  release (`sqllocaldb`, `sqllocaldb-2019`, …), installed side by side. */
const PINNED: Runtime[] = ['nginx', 'mailpit', 'redis', 'sqllocaldb']

/** LocalDB is a Microsoft installer: it asks for license consent first. */
const licensed = useLicensedInstall()

const selected = ref<Runtime | null>(null)

const isPinned = computed(() => selected.value !== null && PINNED.includes(selected.value))

/** The builds offered for the selected pinned runtime, newest first. */
const pinnedPackages = computed(() => {
  if (!isPinned.value) return []
  if (selected.value === 'sqllocaldb') {
    return binariesStore.binaries.filter((b) => binariesStore.isLocalDbPackage(b.id))
  }
  return binariesStore.binaries.filter((b) => b.id === selected.value)
})

const pinnedPackage = computed(() => pinnedPackages.value[0] ?? null)

/** The line under a pinned build. By id, not position: the LocalDB list is
 *  newest first, and the newest (2025) isn't the default release. */
function pinnedHint(id: string): string {
  if (selected.value === 'redis') {
    return 'The Redis server for queues, cache, sessions and Horizon, on 127.0.0.1:6379. Built for Windows by the redis-windows project.'
  }
  if (selected.value !== 'sqllocaldb') {
    return "Only one build is offered for now - there's nothing to pick between yet."
  }
  if (id === 'sqllocaldb') {
    return 'A local SQL Server for projects that use one, reached as (localdb)\\Rezure. Windows asks for administrator permission once.'
  }
  if (id === 'sqllocaldb-2025') {
    return 'The newest release. Some features new in 2025 may not work in this LocalDB build yet. Installs beside the others.'
  }
  return "For machines where a newer release won't start. Installs beside the others."
}

/** Any install in flight, across every runtime — closing mid-download would
 *  leave the frontend with no way to see it finish. */
const busy = computed(
  () =>
    phpStore.installingId !== null ||
    phpStore.adding ||
    PINNED.some((id) => binariesStore.isInstalling(id)) ||
    binariesStore.binaries.some(
      (b) => binariesStore.isLocalDbPackage(b.id) && binariesStore.isInstalling(b.id),
    ) ||
    binariesStore.installingMariaDbVersion !== null ||
    composerStore.installingVersion !== null ||
    nodeStore.installingVersion !== null ||
    postgresStore.installingVersion !== null,
)

function close() {
  if (busy.value) return
  emit('close')
}

function back() {
  if (busy.value) return
  selected.value = null
}

watch(selected, (runtime) => {
  if (runtime === 'php' && phpStore.catalog.length === 0) phpStore.fetchCatalog()
  if (runtime && PINNED.includes(runtime) && binariesStore.binaries.length === 0) {
    binariesStore.fetchAll()
  }
  if (runtime === 'mariadb' && binariesStore.mariadbCatalog.length === 0) {
    binariesStore.fetchMariaDbCatalog()
  }
  if (runtime === 'composer' && composerStore.catalog.length === 0) composerStore.fetchCatalog()
  if (runtime === 'node' && nodeStore.catalog.length === 0) nodeStore.fetchCatalog()
  if (runtime === 'postgres') postgresStore.fetchCatalog()
})

async function pickFolder() {
  const picked = await openFolderDialog({ directory: true, multiple: false })
  if (typeof picked === 'string') await phpStore.addFromFolder(picked)
}

function onKeydown(e: KeyboardEvent) {
  // Escape belongs to the license dialog while it's open on top of this one.
  if (e.key === 'Escape' && !licensed.pending.value) close()
}

onMounted(() => {
  window.addEventListener('keydown', onKeydown)
  if (!phpStore.dropInDir) phpStore.fetchDropInDir()
})
onUnmounted(() => window.removeEventListener('keydown', onKeydown))
</script>

<template>
  <div class="glass-scrim fixed inset-0 z-50 flex items-center justify-center p-4">
    <div class="glass-strong flex max-h-[85vh] w-full max-w-xl flex-col rounded-3xl">
      <div class="flex items-start justify-between gap-4 p-6 pb-4">
        <div class="min-w-0">
          <div class="flex items-center gap-2">
            <button
              v-if="selected"
              type="button"
              class="flex h-7 w-7 shrink-0 items-center justify-center rounded-full text-neutral-500 transition hover:bg-white/60 disabled:opacity-40 dark:hover:bg-white/10"
              :disabled="busy"
              title="Choose a different runtime"
              @click="back"
            >
              <svg
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                stroke-width="2.5"
                class="h-4 w-4"
              >
                <path stroke-linecap="round" stroke-linejoin="round" d="m15 18-6-6 6-6" />
              </svg>
            </button>
            <h2 class="text-xl font-bold tracking-tight">
              {{
                selected
                  ? `Install ${RUNTIMES.find((r) => r.id === selected)?.label}`
                  : 'Install a version'
              }}
            </h2>
          </div>
          <p class="mt-0.5 text-sm text-neutral-500">
            {{
              !selected
                ? 'Pick a runtime to see what can be installed.'
                : pinnedPackage?.licenseUrl
                  ? 'Rezure downloads Microsoft’s installer, verifies it, and runs it - a Windows install, listed in Settings → Apps.'
                  : 'Rezure downloads the build and verifies its checksum - nothing else on your machine changes.'
            }}
          </p>
        </div>
        <button
          type="button"
          class="glass-btn flex h-8 w-8 shrink-0 items-center justify-center rounded-full text-neutral-500 transition disabled:opacity-40"
          :disabled="busy"
          title="Close"
          @click="close"
        >
          <svg
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            class="h-4 w-4"
          >
            <path stroke-linecap="round" d="M6 6l12 12M18 6L6 18" />
          </svg>
        </button>
      </div>

      <div class="min-h-0 flex-1 overflow-y-auto px-6">
        <!-- Step 1: pick a runtime -->
        <div v-if="!selected" class="grid grid-cols-2 gap-2 pb-2 sm:grid-cols-3">
          <button
            v-for="runtime in RUNTIMES"
            :key="runtime.id"
            type="button"
            class="glass-inset flex flex-col items-center gap-2 rounded-2xl p-4 text-center transition hover:border-accent-500/30 hover:bg-accent-500/10 dark:hover:border-accent-500/40 dark:hover:bg-accent-500/10"
            @click="selected = runtime.id"
          >
            <span class="glass-inset flex h-10 w-10 items-center justify-center rounded-full">
              <TechIcon :id="runtime.icon" :size="22" />
            </span>
            <span class="text-sm font-semibold text-neutral-800 dark:text-neutral-200">
              {{ runtime.label }}
            </span>
          </button>
        </div>

        <!-- Step 2a: PHP — has its own catalog and drop-in folder -->
        <template v-else-if="selected === 'php'">
          <CatalogVersionList
            :releases="phpStore.catalog"
            :loading="phpStore.catalogLoading"
            :error="phpStore.catalogError"
            :installing-version="phpStore.installingId"
            :progress="phpStore.progressFor"
            source-label="php.net's release index"
            @install="phpStore.install"
            @retry="phpStore.fetchCatalog(true)"
          />

          <div class="glass-divider mt-5 border-t pt-4">
            <h3 class="text-sm font-semibold text-neutral-900 dark:text-neutral-100">
              Already downloaded one?
            </h3>
            <p class="mt-0.5 text-xs text-neutral-500">
              php.net only publishes the newest release of each branch. For anything older - or a
              build you already have - point Rezure at the folder, or unpack it into the folder
              below and it'll be picked up on the next refresh.
            </p>

            <div class="mt-3 flex flex-wrap items-center gap-2">
              <button
                type="button"
                class="flex items-center gap-2 rounded-full bg-neutral-900 px-4 py-2 text-sm font-semibold text-white transition hover:bg-neutral-800 disabled:opacity-50 dark:bg-neutral-100 dark:text-neutral-900 dark:hover:bg-white"
                :disabled="busy"
                @click="pickFolder"
              >
                <svg
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="2"
                  class="h-4 w-4"
                >
                  <path
                    stroke-linecap="round"
                    stroke-linejoin="round"
                    d="M3 7a2 2 0 0 1 2-2h3.6l2 2.5H19a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"
                  />
                </svg>
                {{ phpStore.adding ? 'Copying…' : 'Add from folder…' }}
              </button>
              <button
                type="button"
                class="glass-btn rounded-full px-4 py-2 text-sm font-semibold text-neutral-700 transition dark:text-neutral-200"
                @click="phpStore.openDropInDir"
              >
                Open folder
              </button>
            </div>

            <p
              v-if="phpStore.dropInDir"
              class="mt-2 truncate font-mono text-xs text-neutral-400"
              :title="phpStore.dropInDir"
            >
              {{ phpStore.dropInDir }}
            </p>
          </div>
        </template>

        <!-- Step 2b: Nginx and Mailpit — one pinned version each, no live
             catalog (Nginx: see the open question in
             docs/v3/rezure-app-v3-phases-tasks.md; Mailpit: pinned so the
             checksum is one Rezure itself vouches for) -->
        <template v-else-if="isPinned && selected">
          <p v-if="binariesStore.loading" class="py-6 text-center text-sm text-neutral-500">
            Checking what's installed…
          </p>
          <div v-else-if="pinnedPackages.length" class="flex flex-col gap-2">
            <div v-for="pkg in pinnedPackages" :key="pkg.id" class="glass-inset rounded-2xl p-3.5">
              <div class="flex items-center gap-3">
                <div class="min-w-0 flex-1">
                  <span class="font-semibold text-neutral-900 dark:text-neutral-100">
                    <template v-if="selected === 'sqllocaldb'">{{ pkg.name }}</template>
                    <span
                      class="font-mono"
                      :class="selected === 'sqllocaldb' ? 'ml-1.5 text-xs text-neutral-500' : ''"
                    >
                      {{ pkg.version }}
                    </span>
                  </span>
                  <p class="mt-0.5 text-xs text-neutral-500">{{ pinnedHint(pkg.id) }}</p>
                </div>
                <button
                  v-if="!pkg.installed"
                  type="button"
                  class="glass-accent shrink-0 rounded-full px-4 py-2 text-sm font-semibold transition disabled:opacity-50"
                  :disabled="busy"
                  @click="licensed.request(pkg.id)"
                >
                  {{ binariesStore.isInstalling(pkg.id) ? 'Installing…' : 'Install' }}
                </button>
                <span
                  v-else
                  class="glass-inset shrink-0 rounded-full px-4 py-2 text-sm font-semibold text-neutral-400 dark:text-neutral-500"
                >
                  Installed
                </span>
              </div>
            </div>
            <p v-if="selected === 'sqllocaldb'" class="text-xs text-neutral-500">
              Rezure's instance runs on one release at a time. After installing another, choose it
              for SQL Server LocalDB on the Switch page.
            </p>
          </div>
          <p v-if="licensed.error.value" class="mt-2 text-sm text-red-600 dark:text-red-400">
            {{ licensed.error.value }}
          </p>
        </template>

        <!-- Step 2c: MariaDB — live catalog across a fixed branch list -->
        <template v-else-if="selected === 'mariadb'">
          <CatalogVersionList
            :releases="binariesStore.mariadbCatalog"
            :loading="binariesStore.mariadbCatalogLoading"
            :error="binariesStore.mariadbCatalogError"
            :installing-version="binariesStore.installingMariaDbVersion"
            :progress="(v) => binariesStore.progressFor(`mariadb-${v}`)"
            source-label="MariaDB's release index"
            @install="binariesStore.installMariaDbVersion"
            @retry="binariesStore.fetchMariaDbCatalog(true)"
          />
        </template>

        <!-- Step 2c': PostgreSQL — a pinned list of EDB builds -->
        <template v-else-if="selected === 'postgres'">
          <CatalogVersionList
            :releases="postgresStore.catalog"
            :loading="postgresStore.catalogLoading"
            :error="postgresStore.catalogError"
            :installing-version="postgresStore.installingVersion"
            :progress="postgresStore.progressFor"
            source-label="Rezure's PostgreSQL list"
            @install="postgresStore.installVersion"
            @retry="postgresStore.fetchCatalog()"
          />
          <p class="mt-4 text-xs text-neutral-500">
            EDB's Windows builds - the server and its tools, about 150 MB each (pgAdmin isn't
            included). Each major keeps its own databases. Pick the active version on the Switch
            page.
          </p>
        </template>

        <!-- Step 2d: Composer -->
        <template v-else-if="selected === 'composer'">
          <CatalogVersionList
            :releases="composerStore.catalog"
            :loading="composerStore.catalogLoading"
            :error="composerStore.catalogError"
            :installing-version="composerStore.installingVersion"
            :progress="composerStore.progressFor"
            source-label="Composer's version index"
            @install="composerStore.installVersion"
            @retry="composerStore.fetchCatalog(true)"
          />
        </template>

        <!-- Step 2e: Node.js -->
        <template v-else-if="selected === 'node'">
          <CatalogVersionList
            :releases="nodeStore.catalog"
            :loading="nodeStore.catalogLoading"
            :error="nodeStore.catalogError"
            :installing-version="nodeStore.installingVersion"
            :progress="nodeStore.progressFor"
            source-label="nodejs.org's release index"
            @install="nodeStore.installVersion"
            @retry="nodeStore.fetchCatalog(true)"
          />
          <p class="mt-4 text-xs text-neutral-500">
            Each build ships with its own npm. Pick the active version on the Switch page, or pin
            one per project from its card.
          </p>
        </template>
      </div>

      <div class="glass-divider flex items-center justify-between gap-3 border-t p-6 pt-4">
        <span class="text-xs text-neutral-400">
          Installed versions show up in the Switch dropdown right away.
        </span>
        <button
          type="button"
          class="glass-btn shrink-0 rounded-full px-4 py-2 text-sm font-semibold text-neutral-700 transition disabled:opacity-50 dark:text-neutral-200"
          :disabled="busy"
          @click="close"
        >
          Done
        </button>
      </div>
    </div>

    <LicenseConsentModal
      v-if="licensed.pending.value"
      :pkg="licensed.pending.value"
      @confirm="licensed.confirm"
      @close="licensed.cancel"
    />
  </div>
</template>
