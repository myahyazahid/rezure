<script setup lang="ts">
import { computed, onActivated, ref } from 'vue'
import { usePhpStore } from '@/stores/php'
import { useBinariesStore } from '@/stores/binaries'
import { useServicesStore } from '@/stores/services'
import { useComposerStore } from '@/stores/composer'
import { useNodeStore } from '@/stores/node'
import { usePostgresStore } from '@/stores/postgres'
import RuntimeSwitchRow, {
  type RuntimeVersionEntry,
} from '@/components/services/RuntimeSwitchRow.vue'
import InstallVersionModal from '@/components/services/InstallVersionModal.vue'
import PhpPathLinkCard from '@/components/services/PhpPathLinkCard.vue'
import PhpConfigCard from '@/components/services/PhpConfigCard.vue'
import PhpCaBundleCard from '@/components/services/PhpCaBundleCard.vue'
import BusyOverlay from '@/components/common/BusyOverlay.vue'

const phpStore = usePhpStore()
const binariesStore = useBinariesStore()
const servicesStore = useServicesStore()
const composerStore = useComposerStore()
const nodeStore = useNodeStore()
const postgresStore = usePostgresStore()

const showInstallModal = ref(false)

/**
 * Switching also reloads the running PHP service on the backend, so the
 * service list is stale afterwards — its version badge and uptime both
 * changed. Nothing polls it, so it's refreshed here rather than leaving
 * the Services page showing the version that was running a moment ago.
 */
async function switchPhp(id: string) {
  const result = await phpStore.setActive(id)
  if (result?.restarted) await servicesStore.fetchAll()
}

// Kept-alive view: fires on first mount and on every return to the page.
onActivated(() => {
  composerStore.fetchStatus()
  composerStore.fetchVersions()
  binariesStore.fetchAll()
  binariesStore.fetchMariaDbVersions()
  binariesStore.fetchLocalDbReleases().catch(() => {})
  nodeStore.fetchVersions()
  postgresStore.fetchVersions()
  phpStore.fetchDropInDir()
  phpStore.fetchConfigDir()
  phpStore.fetchPathStatus()
})

// PHP versions are discovered on disk, so everything listed is installed by
// definition — installing a new one is the modal's job, not the dropdown's.
const phpVersions = computed<RuntimeVersionEntry[]>(() =>
  phpStore.versions.map((v) => ({ id: v.id, version: v.version, installed: v.installed })),
)
const phpInstalledCount = computed(() => phpStore.versions.length)
const customPhpCount = computed(() => phpStore.versions.filter((v) => !v.managed).length)

// Only one build is offered for now (see the open question in
// docs/v3/rezure-app-v3-phases-tasks.md about Nginx having no checksum
// source to build a real catalog from), so there's nothing to switch
// between yet — the row exists so the page has one place that installs it.
const nginx = computed(() => binariesStore.binaries.find((b) => b.id === 'nginx') ?? null)
const nginxVersions = computed<RuntimeVersionEntry[]>(() =>
  nginx.value
    ? [{ id: 'nginx', version: nginx.value.version, installed: nginx.value.installed }]
    : [],
)

// Same shape as Nginx: one build Rezure pins and checksums itself, so the
// row reports whether it's installed rather than offering a switch.
const mailpit = computed(() => binariesStore.binaries.find((b) => b.id === 'mailpit') ?? null)
const mailpitVersions = computed<RuntimeVersionEntry[]>(() =>
  mailpit.value
    ? [{ id: 'mailpit', version: mailpit.value.version, installed: mailpit.value.installed }]
    : [],
)

// Redis too: one pinned build.
const redis = computed(() => binariesStore.binaries.find((b) => b.id === 'redis') ?? null)
const redisVersions = computed<RuntimeVersionEntry[]>(() =>
  redis.value
    ? [{ id: 'redis', version: redis.value.version, installed: redis.value.installed }]
    : [],
)

// MariaDB can have several versions installed (each database profile picks
// its own compatible build — see `db_profiles::resolve_server_exe`), so
// there's no single "active" version at this page's level the way PHP has
// one. The newest installed build is shown as a label, not a real switch.
// SQL Server LocalDB: one Windows install per SQL Server release, side by
// side. "Active" is the release Rezure's instance was created on — switching
// recreates the instance there (`mssql_localdb::recreate`), which detaches
// its databases, so it asks first.
const localdbVersions = computed<RuntimeVersionEntry[]>(() =>
  binariesStore.localdbReleases.map((r) => ({
    id: r.id,
    version: r.release,
    installed: r.installed,
    detail: r.version,
  })),
)
const localdbActive = computed(
  () => binariesStore.localdbReleases.find((r) => r.active)?.release ?? null,
)
const localdbInstalledCount = computed(
  () => binariesStore.localdbReleases.filter((r) => r.installed).length,
)
const localdbInstallingId = computed(
  () => binariesStore.localdbReleases.find((r) => binariesStore.isInstalling(r.id))?.id ?? null,
)

/** The release waiting on the user's confirmation to switch to. */
const pendingLocalDbSwitch = computed(
  () => binariesStore.localdbReleases.find((r) => r.id === pendingLocalDbId.value) ?? null,
)
const pendingLocalDbId = ref<string | null>(null)
const localdbSwitching = ref(false)
const localdbError = ref<string | null>(null)
/** Going to an older release: databases created on the newer one can't be
 *  attached to it at all, not just detached. */
const localdbDowngrade = computed(() => {
  const target = pendingLocalDbSwitch.value
  const active = binariesStore.localdbReleases.find((r) => r.active)
  return !!target && !!active && Number(target.release) < Number(active.release)
})

function onLocalDbSelect(id: string) {
  localdbError.value = null
  const release = binariesStore.localdbReleases.find((r) => r.id === id)
  if (!release || release.active) return
  pendingLocalDbId.value = id
}

function cancelLocalDbSwitch() {
  pendingLocalDbId.value = null
}

async function confirmLocalDbSwitch() {
  const id = pendingLocalDbId.value
  if (!id) return
  localdbSwitching.value = true
  localdbError.value = null
  try {
    await servicesStore.switchLocalDbRelease(id)
    pendingLocalDbId.value = null
  } catch (e) {
    localdbError.value = typeof e === 'string' ? e : 'Switching SQL Server LocalDB failed.'
  } finally {
    localdbSwitching.value = false
    await binariesStore.fetchLocalDbReleases().catch(() => {})
  }
}

const mariadbVersions = computed<RuntimeVersionEntry[]>(() =>
  binariesStore.mariadbVersions.map((v) => ({
    id: v.version,
    version: v.version,
    installed: true,
  })),
)
const mariadbActiveVersion = computed(() => binariesStore.mariadbVersions[0]?.version ?? null)
const mariadbProgress = computed(() =>
  binariesStore.installingMariaDbVersion
    ? binariesStore.progressFor(`mariadb-${binariesStore.installingMariaDbVersion}`)
    : null,
)

const composerVersions = computed<RuntimeVersionEntry[]>(() =>
  composerStore.versions.map((v) => ({ id: v.id, version: v.version, installed: true })),
)
const composerProgress = computed(() =>
  composerStore.installingVersion
    ? composerStore.progressFor(composerStore.installingVersion)
    : null,
)

// Node versions are discovered on disk, same as PHP — everything listed is
// installed by definition, and switching (unlike PHP) never restarts a
// service since Node isn't proxied through nginx here. See `services::node`.
const nodeVersions = computed<RuntimeVersionEntry[]>(() =>
  nodeStore.versions.map((v) => ({
    id: v.id,
    version: v.version,
    installed: v.installed,
    detail: v.npm ? `npm ${v.npm}` : null,
  })),
)
const nodeProgress = computed(() =>
  nodeStore.installingVersion ? nodeStore.progressFor(nodeStore.installingVersion) : null,
)

// PostgreSQL: discovered on disk like Node, but switching restarts a running
// server — on the new major's own data (see `services::postgres`).
const postgresVersions = computed<RuntimeVersionEntry[]>(() =>
  postgresStore.versions.map((v) => ({
    id: v.id,
    version: v.version,
    installed: v.installed,
    detail: `data: postgres\\${v.major}`,
  })),
)
const postgresProgress = computed(() =>
  postgresStore.installingVersion
    ? postgresStore.progressFor(postgresStore.installingVersion)
    : null,
)

// A PHP install can be started from the modal and keeps running after it's
// closed, so the row reports the progress of whichever version is in flight.
const phpProgress = computed(() =>
  phpStore.installingId ? phpStore.progressFor(phpStore.installingId) : null,
)

// The rows below fill in as their paths arrive, so the section's frame is
// held back until there's at least one to put in it.
const hasPhpConfig = computed(
  () => phpStore.pathStatus !== null || phpStore.configDir !== '' || phpStore.dropInDir !== '',
)
</script>

<template>
  <section>
    <div class="flex items-start justify-between gap-4">
      <div>
        <h1 class="text-[28px] leading-tight font-bold tracking-tight">Switch</h1>
        <p class="mt-1 text-sm text-neutral-500">
          Pick the runtime version each new shell and vhost should use.
        </p>
      </div>

      <button
        type="button"
        class="glass-accent flex shrink-0 items-center gap-2 rounded-full px-4 py-2 text-sm font-semibold transition"
        @click="showInstallModal = true"
      >
        <svg
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="2.5"
          aria-hidden="true"
          class="h-4 w-4"
        >
          <path
            stroke-linecap="round"
            stroke-linejoin="round"
            d="M12 4v11m0 0-4-4m4 4 4-4M5 20h14"
          />
        </svg>
        Install version
      </button>
    </div>

    <InstallVersionModal v-if="showInstallModal" @close="showInstallModal = false" />

    <p v-if="phpStore.error" class="mt-3 text-sm text-red-600 dark:text-red-400">
      {{ phpStore.error }}
    </p>
    <p v-else-if="phpStore.notice" class="mt-3 text-sm text-emerald-600 dark:text-emerald-400">
      {{ phpStore.notice }}
    </p>
    <p v-if="composerStore.error" class="mt-3 text-sm text-red-600 dark:text-red-400">
      {{ composerStore.error }}
    </p>
    <p v-if="binariesStore.mariadbCatalogError" class="mt-3 text-sm text-red-600 dark:text-red-400">
      {{ binariesStore.mariadbCatalogError }}
    </p>
    <p v-if="nodeStore.catalogError" class="mt-3 text-sm text-red-600 dark:text-red-400">
      {{ nodeStore.catalogError }}
    </p>
    <p v-if="nodeStore.error" class="mt-3 text-sm text-red-600 dark:text-red-400">
      {{ nodeStore.error }}
    </p>
    <p v-if="postgresStore.error" class="mt-3 text-sm text-red-600 dark:text-red-400">
      {{ postgresStore.error }}
    </p>

    <h2 class="mt-6 mb-2 text-xs font-semibold tracking-wide text-neutral-400 uppercase">
      Runtimes
    </h2>
    <div class="glass flex flex-col divide-y divide-neutral-900/8 rounded-2xl dark:divide-white/8">
      <RuntimeSwitchRow
        icon="php"
        name="PHP"
        :active-version="phpStore.active?.version ?? null"
        :installed-count="phpInstalledCount"
        :versions="phpVersions"
        :installing-id="phpStore.installingId"
        :progress="phpProgress"
        :busy="phpStore.switching !== null"
        @select="switchPhp"
      />
      <RuntimeSwitchRow
        icon="nginx"
        name="Nginx"
        :active-version="nginx?.installed ? nginx.version : null"
        :installed-count="nginx?.installed ? 1 : 0"
        :versions="nginxVersions"
        :installing-id="binariesStore.isInstalling('nginx') ? 'nginx' : null"
        :progress="binariesStore.progressFor('nginx')"
      />
      <RuntimeSwitchRow
        icon="mariadb"
        name="MariaDB"
        :active-version="mariadbActiveVersion"
        :installed-count="binariesStore.mariadbVersions.length"
        :versions="mariadbVersions"
        :installing-id="binariesStore.installingMariaDbVersion"
        :progress="mariadbProgress"
      />
      <RuntimeSwitchRow
        icon="postgres"
        name="PostgreSQL"
        :active-version="postgresStore.active?.version ?? null"
        :installed-count="postgresStore.versions.length"
        :versions="postgresVersions"
        :installing-id="postgresStore.installingVersion"
        :progress="postgresProgress"
        :busy="postgresStore.switching !== null"
        @select="postgresStore.setActive"
      />
      <RuntimeSwitchRow
        icon="mailpit"
        name="Mailpit"
        :active-version="mailpit?.installed ? mailpit.version : null"
        :installed-count="mailpit?.installed ? 1 : 0"
        :versions="mailpitVersions"
        :installing-id="binariesStore.isInstalling('mailpit') ? 'mailpit' : null"
        :progress="binariesStore.progressFor('mailpit')"
      />
      <RuntimeSwitchRow
        icon="redis"
        name="Redis"
        :active-version="redis?.installed ? redis.version : null"
        :installed-count="redis?.installed ? 1 : 0"
        :versions="redisVersions"
        :installing-id="binariesStore.isInstalling('redis') ? 'redis' : null"
        :progress="binariesStore.progressFor('redis')"
      />
      <RuntimeSwitchRow
        icon="sqlserver"
        name="SQL Server LocalDB"
        :active-version="localdbActive"
        :installed-count="localdbInstalledCount"
        :versions="localdbVersions"
        :installing-id="localdbInstallingId"
        :progress="localdbInstallingId ? binariesStore.progressFor(localdbInstallingId) : null"
        :busy="localdbSwitching"
        @select="onLocalDbSelect"
      />
      <!-- Switching recreates the instance, so it's confirmed in place rather
           than done on the dropdown click. -->
      <div v-if="pendingLocalDbSwitch || localdbError" class="px-4 py-3.5">
        <div
          v-if="pendingLocalDbSwitch"
          class="rounded-xl border border-amber-300/60 bg-amber-100/50 p-3.5 dark:border-amber-500/25 dark:bg-amber-500/10"
        >
          <p class="text-sm font-semibold text-amber-900 dark:text-amber-200">
            Switch SQL Server LocalDB to {{ pendingLocalDbSwitch.release }}?
          </p>
          <p class="mt-1 text-xs text-amber-800 dark:text-amber-300">
            Rezure deletes its <span class="font-mono">(localdb)\Rezure</span> instance and creates
            it again on SQL Server {{ pendingLocalDbSwitch.release }}. Projects keep the same
            address. Databases in the old instance are detached - their files stay in
            <span class="font-mono">C:\rezure\data\mssql</span>.
          </p>
          <p
            v-if="localdbDowngrade"
            class="mt-1 text-xs font-semibold text-amber-900 dark:text-amber-200"
          >
            This is an older release: databases created on the newer one can't be attached to it.
            Export them first if you need them.
          </p>
          <div class="mt-3 flex gap-2">
            <button
              type="button"
              class="glass-accent rounded-full px-4 py-1.5 text-sm font-semibold transition disabled:opacity-50"
              :disabled="localdbSwitching"
              @click="confirmLocalDbSwitch"
            >
              {{ localdbSwitching ? 'Switching…' : `Switch to ${pendingLocalDbSwitch.release}` }}
            </button>
            <button
              type="button"
              class="rounded-full px-4 py-1.5 text-sm font-semibold text-amber-900 dark:text-amber-200"
              :disabled="localdbSwitching"
              @click="cancelLocalDbSwitch"
            >
              Cancel
            </button>
          </div>
        </div>
        <p v-if="localdbError" class="mt-2 text-xs text-red-600 dark:text-red-400">
          {{ localdbError }}
        </p>
      </div>
      <RuntimeSwitchRow
        icon="composer"
        name="Composer"
        :active-version="composerStore.active?.version ?? null"
        :installed-count="composerStore.versions.length"
        :versions="composerVersions"
        :installing-id="composerStore.installingVersion"
        :progress="composerProgress"
        @select="composerStore.setActive"
      />
      <RuntimeSwitchRow
        icon="node"
        name="Node.js"
        :active-version="nodeStore.active?.version ?? null"
        :installed-count="nodeStore.versions.length"
        :versions="nodeVersions"
        :installing-id="nodeStore.installingVersion"
        :progress="nodeProgress"
        :busy="nodeStore.switching !== null"
        @select="nodeStore.setActive"
      />
      <RuntimeSwitchRow
        icon="python"
        name="Python"
        active-version=""
        :installed-count="0"
        :versions="[]"
        disabled
      />
    </div>
    <p v-if="customPhpCount > 0" class="mt-2 text-xs text-neutral-400">
      {{ customPhpCount }} PHP {{ customPhpCount === 1 ? 'version was' : 'versions were' }} added by
      hand - Rezure didn't checksum those.
    </p>
    <p class="mt-2 text-xs text-neutral-400">
      The PHP and Node.js versions picked here are what a project's terminal uses unless that
      project pins its own (see the PHP and Node icons on a project's card). Python isn't available
      yet - it publishes no checksum Rezure can verify a download against.
    </p>
    <p v-if="postgresStore.versions.length > 1" class="mt-2 text-xs text-neutral-400">
      Each PostgreSQL major keeps its own databases: switching from one to another starts on that
      version's data, it doesn't carry yours across. Export and import to move them.
    </p>

    <h2
      v-if="hasPhpConfig"
      class="mt-6 mb-2 text-xs font-semibold tracking-wide text-neutral-400 uppercase"
    >
      PHP configuration
    </h2>
    <div
      v-if="hasPhpConfig"
      class="glass divide-y divide-neutral-900/8 rounded-2xl dark:divide-white/8"
    >
      <PhpPathLinkCard />
      <PhpConfigCard />
      <PhpCaBundleCard />

      <div v-if="phpStore.dropInDir" class="p-4">
        <div class="flex items-start justify-between gap-4">
          <div class="min-w-0">
            <p class="font-semibold text-neutral-900 dark:text-neutral-100">Drop-in folder</p>
            <p class="mt-0.5 text-xs text-neutral-500">
              A PHP build copied in here shows up in the list above, alongside the ones Rezure
              installed.
            </p>
          </div>
          <button
            type="button"
            class="glass-btn shrink-0 rounded-full px-4 py-1.5 text-xs font-semibold text-neutral-700 transition dark:text-neutral-200"
            @click="phpStore.openDropInDir"
          >
            Open folder
          </button>
        </div>
        <p
          class="glass-inset mt-3 truncate rounded-lg px-2.5 py-1.5 font-mono text-xs text-neutral-500"
          :title="phpStore.dropInDir"
        >
          {{ phpStore.dropInDir }}
        </p>
      </div>
    </div>

    <BusyOverlay
      :show="phpStore.switching !== null"
      label="Switching PHP…"
      :detail="`Re-pointing the PATH link and reloading the service onto ${phpStore.switching}.`"
    />
    <BusyOverlay
      :show="postgresStore.switching !== null"
      label="Switching PostgreSQL…"
      :detail="`Stopping the running server cleanly and starting ${postgresStore.switching}.`"
    />
  </section>
</template>
