<script setup lang="ts">
import { computed, ref } from 'vue'
import type { PortHolder, ServiceInfo } from '@/types/service'
import { LOCALDB_SERVICE_ID, useServicesStore } from '@/stores/services'
import { useBinariesStore } from '@/stores/binaries'
import { useSettingsStore } from '@/stores/settings'
import BasePill from '@/components/common/BasePill.vue'
import ServiceSparkline from '@/components/services/ServiceSparkline.vue'
import ServiceLogPanel from '@/components/services/ServiceLogPanel.vue'
import LocalDbHealthPanel from '@/components/services/LocalDbHealthPanel.vue'
import TechIcon from '@/components/common/TechIcon.vue'
import LicenseConsentModal from '@/components/common/LicenseConsentModal.vue'
import { useLicensedInstall } from '@/composables/useLicensedInstall'

const props = defineProps<{ service: ServiceInfo }>()

const store = useServicesStore()

/** The toolbar's icon buttons; each adds `glass-ghost`, or `glass-raised`
 *  while the thing it toggles is open. */
const ICON_BUTTON_CLASS =
  'flex h-7 w-7 items-center justify-center rounded-full transition disabled:opacity-40'
const expanded = ref(false)
const menuOpen = ref(false)
/** Force stop asks before acting — it skips the clean shutdown, which for a
 *  database means crash recovery on the next start. */
const confirmingForceStop = ref(false)

const isRunning = computed(() => props.service.status === 'running')
const isPending = computed(() => store.isPending(props.service.id))
/** A database can take minutes to come up (crash recovery on a large
 *  datadir) — the row says so instead of sitting on "Stopped". */
const statusLabel = computed(() => {
  if (props.service.status === 'starting') return 'Starting…'
  if (props.service.status === 'stopping') return 'Stopping…'
  if (isRunning.value) return 'Running'
  if (isPending.value) return 'Starting…'
  return props.service.installed ? 'Stopped' : 'Not installed'
})
/** Someone other than this window is starting, stopping or restarting it —
 *  the supervisor after a crash, Rezure at startup, an AI app over MCP. The
 *  row says who, kept current by `ops://held`; this window's own actions
 *  already show as pending. */
const busyElsewhere = computed(() =>
  props.service.busy && props.service.busy.actor.kind !== 'ui' ? props.service.busy : null,
)
const isTransitioning = computed(
  () =>
    props.service.status === 'starting' ||
    props.service.status === 'stopping' ||
    busyElsewhere.value !== null,
)
const error = ref<string | null>(null)

/** Every port the service binds — one per worker, plus a web UI's. */
const ports = computed(() => props.service.ports)

/** Workers sit on consecutive ports and read best as a range; separate
 *  listeners (Mailpit's SMTP and web UI) are listed side by side. A service
 *  with no port at all (LocalDB's named pipe) shows how it's reached
 *  instead. */
const portLabel = computed(() => {
  // LocalDB: its pipe address, plus the TCP port Rezure bridges to it for
  // clients that can't open a pipe.
  if (props.service.endpoint) {
    const bridged = ports.value[0]
    return bridged ? `${props.service.endpoint} · :${bridged}` : props.service.endpoint
  }
  const list = ports.value
  if (props.service.workers && list.length > 1) return `:${list[0]}–${list[list.length - 1]}`
  return list.map((port) => `:${port}`).join(' ')
})

const binaries = useBinariesStore()

/** Not installed, but one download away — the card offers Install instead
 *  of a Start that could only fail. */
const needsInstall = computed(() => !props.service.installed && props.service.installId !== null)

const installing = computed(
  () => props.service.installId !== null && binaries.isInstalling(props.service.installId),
)

const installLabel = computed(() => {
  const id = props.service.installId
  const p = id ? binaries.progressFor(id) : null
  if (!p) return 'Installing…'
  if (p.stage === 'verifying') return 'Verifying…'
  if (p.stage === 'extracting') return 'Extracting…'
  if (p.stage === 'installing') return 'Installing…'
  return p.totalBytes
    ? `Downloading… ${Math.min(100, Math.round((p.downloadedBytes / p.totalBytes) * 100))}%`
    : 'Downloading…'
})

/** Asks for license consent first when the package is a Microsoft
 *  installer (LocalDB); installs straight away otherwise. */
const licensed = useLicensedInstall()

async function onInstall() {
  const id = props.service.installId
  if (!id) return
  error.value = null
  // Refetches the service list itself, which is what flips this row to
  // Start.
  await licensed.request(id)
  if (licensed.error.value) error.value = licensed.error.value
}

async function onConsent() {
  await licensed.confirm()
  if (licensed.error.value) error.value = licensed.error.value
}

async function onOpenUi() {
  error.value = null
  try {
    await store.openUi(props.service.id)
  } catch (e) {
    error.value = errorMessage(e)
  }
}

/** Running, but with some workers down. Still serving — nginx routes
 *  around the gap and the supervisor brings them back — so this is a
 *  warning, not an error. */
const degraded = computed(
  () =>
    isRunning.value &&
    !!props.service.workers &&
    props.service.workers.running < props.service.workers.total,
)

/** Every one of this service's ports something else is holding. With several
 *  workers a leftover from an earlier run usually holds all of them, one
 *  process per port — freeing only the first left the next start failing on
 *  the second. */
async function findBlockers(): Promise<PortHolder[]> {
  const holders = await Promise.all(
    ports.value.map((port) => store.portHolder(port).catch(() => null)),
  )
  return holders.filter((holder): holder is PortHolder => holder !== null)
}

function toggleExpanded() {
  expanded.value = !expanded.value
}

function errorMessage(e: unknown): string {
  if (typeof e === 'string') return e
  if (e instanceof Error) return e.message
  return 'Something went wrong.'
}

/** Set when a start failed because something else owns the port. Drives the
 *  "take it back" offer, which is the only way out of that failure short of
 *  hunting the process down by hand. */
const blockers = ref<PortHolder[]>([])
/** The one the panel describes. A system holder goes first: it can't be
 *  freed, so offering to free the rest would only lead to another failure. */
const blocker = computed<PortHolder | null>(
  () => blockers.value.find((b) => b.kind === 'system') ?? blockers.value[0] ?? null,
)
/** How many other ports are held besides the one described. */
const moreBlocked = computed(() => Math.max(0, blockers.value.length - 1))
const freeing = ref(false)
/** For a Windows service that starts with Windows: also set it to Manual,
 *  so it doesn't take the port back after the next restart. Opt-in — it
 *  changes how something the user installed behaves from then on. */
const disableAutostart = ref(false)

/** SQL Server LocalDB gets its own panel: why it won't start (a disk SQL
 *  Server can't run on) and the way out. */
const isLocalDb = computed(() => props.service.id === LOCALDB_SERVICE_ID)
/** A LocalDB start just failed — the panel re-checks and offers recreating
 *  the instance. */
const localDbStartFailed = ref(false)

function onLocalDbRecovered() {
  error.value = null
  localDbStartFailed.value = false
}

async function onPrimaryAction() {
  error.value = null
  blockers.value = []
  disableAutostart.value = false
  localDbStartFailed.value = false
  const starting = !isRunning.value
  try {
    await (isRunning.value ? store.stop(props.service.id) : store.start(props.service.id))
  } catch (e) {
    error.value = errorMessage(e)
    if (isLocalDb.value && starting) localDbStartFailed.value = true
    // A port conflict is the one failure with an obvious next action, so
    // find out who's responsible rather than leaving the message as advice.
    if (error.value.includes('port')) {
      blockers.value = await findBlockers()
    }
  }
}

/** Kills whatever holds each of the service's ports — or stops it through a
 *  UAC prompt when it's a Windows service — then starts it. Two steps on
 *  purpose — if freeing fails, that's what gets reported, not a confusing
 *  start error. A Windows service holding several ports is stopped once:
 *  the later ports are free by the time their turn comes. */
async function freePortAndStart() {
  freeing.value = true
  error.value = null
  try {
    for (const held of blockers.value) {
      await store.freePort(held.port, disableAutostart.value)
    }
    blockers.value = []
    await store.start(props.service.id)
  } catch (e) {
    error.value = errorMessage(e)
    // Something new may have taken a port meanwhile; say who, again.
    if (error.value.includes('port')) blockers.value = await findBlockers()
  } finally {
    freeing.value = false
  }
}

async function onRestart() {
  error.value = null
  localDbStartFailed.value = false
  try {
    await store.restart(props.service.id)
  } catch (e) {
    error.value = errorMessage(e)
    if (isLocalDb.value) localDbStartFailed.value = true
  }
}

/** Redis keeps its data in memory and writes it out when asked to stop. */
const isRedis = computed(() => props.service.id === 'redis')

/** Whether this service has state a hard kill could damage: a database, or
 *  Redis — nginx and php-cgi hold nothing worth flushing. */
const losesStateOnKill = computed(() => props.service.category === 'Database' || isRedis.value)

async function onForceStop() {
  menuOpen.value = false
  confirmingForceStop.value = false
  error.value = null
  try {
    await store.forceStop(props.service.id)
  } catch (e) {
    error.value = errorMessage(e)
  }
}

const settings = useSettingsStore()
/** Started as soon as Rezure opens — for something outside Rezure that
 *  expects it from boot. */
const startsOnLaunch = computed(() => settings.startOnLaunch.includes(props.service.id))

async function toggleStartOnLaunch() {
  menuOpen.value = false
  error.value = null
  const ok = await settings.setServiceStartsOnLaunch(props.service.id, !startsOnLaunch.value)
  if (!ok) error.value = settings.error
}

function requestForceStop() {
  // Nothing at stake for a stateless service — kill it without ceremony.
  if (!losesStateOnKill.value) {
    onForceStop()
    return
  }
  menuOpen.value = false
  confirmingForceStop.value = true
}
</script>

<template>
  <div class="glass glass-hover rounded-2xl transition">
    <div class="flex items-center gap-3 p-3.5">
      <div
        class="glass-inset flex h-9 w-9 shrink-0 items-center justify-center rounded-full"
        :class="isRunning ? '' : 'opacity-50 grayscale'"
      >
        <TechIcon :id="service.id" :size="20" />
      </div>

      <div class="min-w-0 flex-1">
        <div class="flex items-center gap-2">
          <span
            class="truncate font-semibold text-neutral-900 dark:text-neutral-100"
            :title="service.name"
            >{{ service.name }}</span
          >
          <BasePill class="shrink-0">{{ service.category }}</BasePill>
          <!-- Beside the name rather than among the controls on the right:
               that column is already full, and one more button there squeezed
               the name out of the row entirely. -->
          <button
            v-if="service.webUrl && isRunning"
            type="button"
            :title="`Open ${service.webUrl}`"
            class="glass-btn flex shrink-0 items-center gap-1 rounded-full px-2 py-0.5 text-xs font-semibold text-neutral-700 transition dark:text-neutral-200"
            @click="onOpenUi"
          >
            <svg
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              aria-hidden="true"
              class="h-3 w-3"
            >
              <path
                stroke-linecap="round"
                stroke-linejoin="round"
                d="M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5"
              />
            </svg>
            Open
          </button>
        </div>
        <!-- One line always: a wrapped "· 4/4 workers" made PHP rows taller
             than their neighbours. What doesn't fit is cut, not overlapped. -->
        <div class="mt-0.5 flex min-w-0 items-center gap-1.5 text-sm whitespace-nowrap">
          <span
            class="h-1.5 w-1.5 rounded-full"
            :class="
              isRunning
                ? 'bg-emerald-500 shadow-[0_0_6px_1px_rgb(16_185_129/0.6)]'
                : isTransitioning || isPending
                  ? 'animate-pulse bg-amber-500'
                  : 'bg-neutral-400 dark:bg-neutral-600'
            "
          ></span>
          <span
            :class="
              isRunning
                ? 'font-medium text-emerald-600 dark:text-emerald-400'
                : isTransitioning || isPending
                  ? 'font-medium text-amber-600 dark:text-amber-400'
                  : 'text-neutral-500'
            "
          >
            {{ statusLabel }}
          </span>
          <span
            v-if="isRunning && service.workers"
            class="truncate text-xs"
            :class="degraded ? 'text-amber-600 dark:text-amber-400' : 'text-neutral-400'"
            :title="
              degraded
                ? 'Some workers stopped unexpectedly and are being restarted. The rest keep serving.'
                : undefined
            "
          >
            · {{ service.workers.running }}/{{ service.workers.total }} workers
          </span>
          <span
            v-if="busyElsewhere"
            class="truncate text-xs text-amber-600 dark:text-amber-400"
            :title="busyElsewhere.description"
          >
            · {{ busyElsewhere.description }}
          </span>
        </div>
        <p v-if="error" class="mt-0.5 text-xs text-red-600 dark:text-red-400">
          {{ error }}
        </p>
      </div>

      <!-- Dropped on narrow windows so the controls never get pushed off-screen,
           and drawn at half width below `xl` — at the default window size a
           full-width graph left the name column too narrow to read. -->
      <div
        v-if="isRunning && service.cpuHistory.length"
        class="hidden shrink-0 items-center gap-2 lg:flex"
      >
        <ServiceSparkline :values="service.cpuHistory" class="w-16 xl:w-30" />
        <span class="font-mono text-xs whitespace-nowrap text-neutral-500">
          {{ service.cpuPercent }}% cpu
        </span>
      </div>

      <BasePill variant="mono" class="shrink-0">{{ service.version }}</BasePill>
      <BasePill variant="mono" class="shrink-0">{{ portLabel }}</BasePill>

      <!-- The row's actions as one toolbar: the primary action is the raised
           segment, the rest stay bare until hovered. Loose bordered buttons
           side by side read as four separate things competing for a click.

           Start and Stop share one neutral look and differ by their icon's
           colour (green play, red square), so a list of services reads calm
           whichever state each one is in. -->
      <div class="glass-inset flex shrink-0 items-center gap-0.5 rounded-full p-1">
        <button
          v-if="needsInstall"
          type="button"
          class="glass-accent flex h-7 items-center gap-1.5 rounded-full px-3 text-[13px] font-semibold transition disabled:opacity-60"
          :disabled="installing"
          @click="onInstall"
        >
          <svg
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2.5"
            aria-hidden="true"
            class="h-3.5 w-3.5"
          >
            <path
              stroke-linecap="round"
              stroke-linejoin="round"
              d="M12 4v11m0 0-4-4m4 4 4-4M5 20h14"
            />
          </svg>
          {{ installing ? installLabel : 'Install' }}
        </button>

        <button
          v-else
          type="button"
          class="glass-raised flex h-7 items-center gap-1.5 rounded-full px-3 text-[13px] font-semibold text-neutral-700 transition disabled:opacity-50 dark:text-neutral-100"
          :disabled="isPending"
          @click="onPrimaryAction"
        >
          <svg
            v-if="isRunning"
            viewBox="0 0 10 10"
            fill="currentColor"
            aria-hidden="true"
            class="h-2 w-2 text-red-500"
          >
            <rect width="10" height="10" rx="1.5" />
          </svg>
          <svg
            v-else
            viewBox="0 0 10 10"
            fill="currentColor"
            aria-hidden="true"
            class="h-2.5 w-2.5 text-emerald-500"
          >
            <path d="M1.5 0.8 9 5 1.5 9.2Z" />
          </svg>
          {{ isRunning ? 'Stop' : 'Start' }}
        </button>

        <button
          type="button"
          title="Restart"
          :class="[ICON_BUTTON_CLASS, 'glass-ghost']"
          :disabled="isPending || needsInstall"
          @click="onRestart"
        >
          <svg
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            class="h-3.5 w-3.5"
          >
            <path
              stroke-linecap="round"
              stroke-linejoin="round"
              d="M4.5 12a7.5 7.5 0 0 1 12.8-5.3L20 9M20 9V4M20 9h-5"
            />
            <path
              stroke-linecap="round"
              stroke-linejoin="round"
              d="M19.5 12a7.5 7.5 0 0 1-12.8 5.3L4 15m0 0v5m0-5h5"
            />
          </svg>
        </button>

        <!-- Force stop lives behind a menu rather than beside Stop: it's the
             exception, and putting it one click away keeps it from being hit
             by accident. Only offered while there's a process to kill. Start
             when Rezure opens is always there, for an installed service. -->
        <div v-if="!needsInstall" class="relative">
          <button
            type="button"
            title="More actions"
            :class="[ICON_BUTTON_CLASS, menuOpen ? 'glass-raised' : 'glass-ghost']"
            @click="menuOpen = !menuOpen"
          >
            <svg viewBox="0 0 24 24" fill="currentColor" class="h-3.5 w-3.5">
              <circle cx="12" cy="5" r="1.6" />
              <circle cx="12" cy="12" r="1.6" />
              <circle cx="12" cy="19" r="1.6" />
            </svg>
          </button>

          <div v-if="menuOpen" class="fixed inset-0 z-10" @click="menuOpen = false" />

          <div
            v-if="menuOpen"
            class="glass-strong absolute right-0 z-20 mt-2 w-64 overflow-hidden rounded-xl"
          >
            <button
              type="button"
              role="menuitemcheckbox"
              :aria-checked="startsOnLaunch"
              class="flex w-full items-start gap-2.5 px-3.5 py-2.5 text-left transition hover:bg-white/50 dark:hover:bg-white/5"
              @click="toggleStartOnLaunch"
            >
              <span
                class="mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center rounded border"
                :class="
                  startsOnLaunch
                    ? 'border-accent-500 bg-accent-500 text-white'
                    : 'border-neutral-300 dark:border-neutral-600'
                "
                aria-hidden="true"
              >
                <svg
                  v-if="startsOnLaunch"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="3"
                  class="h-3 w-3"
                >
                  <path stroke-linecap="round" stroke-linejoin="round" d="m5 12 5 5L20 7" />
                </svg>
              </span>
              <span>
                <span class="block text-sm font-semibold text-neutral-800 dark:text-neutral-100">
                  Start when Rezure opens
                </span>
                <span class="block text-xs text-neutral-500">
                  For apps that expect it running - pair with Start with Windows
                </span>
              </span>
            </button>
            <button
              v-if="isRunning"
              type="button"
              class="glass-divider flex w-full items-start gap-2.5 border-t px-3.5 py-2.5 text-left transition hover:bg-white/50 disabled:opacity-50 dark:hover:bg-white/5"
              :disabled="isPending"
              @click="requestForceStop"
            >
              <svg
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                stroke-width="2"
                class="mt-0.5 h-4 w-4 shrink-0 text-red-600 dark:text-red-400"
              >
                <path stroke-linecap="round" d="M18.4 5.6 5.6 18.4M5.6 5.6l12.8 12.8" />
              </svg>
              <span>
                <span class="block text-sm font-semibold text-red-600 dark:text-red-400">
                  Force stop
                </span>
                <span class="block text-xs text-neutral-500">
                  {{
                    losesStateOnKill
                      ? 'Kills it immediately - needs crash recovery'
                      : 'Kills the process immediately'
                  }}
                </span>
              </span>
            </button>
          </div>
        </div>

        <button
          type="button"
          title="Toggle logs"
          :class="[ICON_BUTTON_CLASS, expanded ? 'glass-raised' : 'glass-ghost']"
          @click="toggleExpanded"
        >
          <svg
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            class="h-3.5 w-3.5 transition-transform"
            :class="expanded ? 'rotate-180' : ''"
          >
            <path stroke-linecap="round" stroke-linejoin="round" d="m19.5 8.25-7.5 7.5-7.5-7.5" />
          </svg>
        </button>
      </div>
    </div>

    <!-- The way out of a port conflict. Shown only after a start actually
         failed on one, so it never invites killing something pre-emptively. -->
    <div
      v-if="blocker"
      class="mx-3.5 mb-3.5 rounded-xl border p-3.5"
      :class="
        blocker.kind === 'system'
          ? 'glass-inset'
          : 'border-amber-300/60 bg-amber-100/50 dark:border-amber-500/25 dark:bg-amber-500/10'
      "
    >
      <p class="text-sm font-semibold text-neutral-900 dark:text-neutral-100">
        {{ blocker.description }}
      </p>
      <p v-if="moreBlocked > 0" class="mt-0.5 text-xs text-neutral-600 dark:text-neutral-300">
        Port{{ moreBlocked > 1 ? 's' : '' }}
        {{
          blockers
            .filter((b) => b !== blocker)
            .map((b) => b.port)
            .join(', ')
        }}
        {{ moreBlocked > 1 ? 'are' : 'is' }} held too - all of them are freed together.
      </p>
      <p
        v-if="blocker.path"
        class="mt-1 truncate font-mono text-xs text-neutral-500"
        :title="blocker.path"
      >
        {{ blocker.path }}
      </p>

      <!-- A system process can't be killed, so it gets an explanation and no
           button — offering one that always fails would be worse than none. -->
      <p
        v-if="blocker.kind === 'system'"
        class="mt-2 text-xs text-neutral-600 dark:text-neutral-300"
      >
        This one has to be stopped as a Windows service; Rezure can't end it.
      </p>

      <template v-else>
        <!-- A Windows service runs under another account, so stopping it
             takes admin rights — said before the click, so the UAC prompt
             that follows isn't a surprise. -->
        <template v-if="blocker.service">
          <p class="mt-2 text-xs text-neutral-600 dark:text-neutral-300">
            Rezure can stop this service for you - Windows asks for administrator permission first.
            Whatever installed it won't work until the service is started again.
          </p>
          <label v-if="blocker.service.startsWithWindows" class="mt-2 flex items-center gap-2.5">
            <input v-model="disableAutostart" type="checkbox" class="accent-accent-600" />
            <span class="text-xs text-neutral-700 dark:text-neutral-200">
              Don't start it with Windows - otherwise it takes the port back after a restart
            </span>
          </label>
        </template>

        <div class="mt-3 flex flex-wrap items-center gap-2">
          <button
            type="button"
            class="glass-accent rounded-full px-4 py-1.5 text-sm font-semibold text-red-600 transition disabled:opacity-50 dark:text-red-400"
            :disabled="freeing || isPending"
            @click="freePortAndStart"
          >
            {{
              freeing
                ? blocker.service
                  ? 'Stopping the service…'
                  : 'Stopping…'
                : blocker.service
                  ? `Stop the service and start ${service.name}`
                  : `Stop it and start ${service.name}`
            }}
          </button>
          <button
            type="button"
            class="rounded-full px-4 py-1.5 text-sm font-semibold text-neutral-600 dark:text-neutral-300"
            @click="blockers = []"
          >
            Cancel
          </button>
          <!-- Killing someone else's server is a different decision from
               reclaiming our own leftover, so it's labelled as one. -->
          <span
            v-if="blocker.kind === 'foreign'"
            class="text-xs text-amber-700 dark:text-amber-300"
          >
            This isn't Rezure's - make sure you don't need it running.
          </span>
        </div>
      </template>
    </div>

    <!-- Stated plainly rather than as a generic "are you sure": the cost of
         killing a database is specific, and the safe alternative is one
         button away. -->
    <div
      v-if="confirmingForceStop"
      class="mx-3.5 mb-3.5 rounded-xl border border-amber-300/60 bg-amber-100/50 p-3.5 dark:border-amber-500/25 dark:bg-amber-500/10"
    >
      <p class="text-sm font-semibold text-amber-900 dark:text-amber-200">
        Force stop {{ service.name }}?
      </p>
      <p class="mt-1 text-xs text-amber-800 dark:text-amber-300">
        <template v-if="isRedis">
          It won't be given the chance to save, so whatever changed since its last snapshot (queued
          jobs, cached values) is lost.
        </template>
        <template v-else>
          It won't be given the chance to close its data directory, so the next start has to run
          crash recovery.
        </template>
        Use <strong>Stop</strong> instead unless it's unresponsive.
      </p>
      <div class="mt-3 flex gap-2">
        <button
          type="button"
          class="glass-accent rounded-full px-4 py-1.5 text-sm font-semibold text-red-600 transition disabled:opacity-50 dark:text-red-400"
          :disabled="isPending"
          @click="onForceStop"
        >
          Force stop
        </button>
        <button
          type="button"
          class="rounded-full px-4 py-1.5 text-sm font-semibold text-amber-900 dark:text-amber-200"
          @click="confirmingForceStop = false"
        >
          Cancel
        </button>
      </div>
    </div>

    <LocalDbHealthPanel
      v-if="isLocalDb && service.installed"
      :start-failed="localDbStartFailed"
      @recovered="onLocalDbRecovered"
    />

    <ServiceLogPanel v-if="expanded" :service-id="service.id" />

    <LicenseConsentModal
      v-if="licensed.pending.value"
      :pkg="licensed.pending.value"
      @confirm="onConsent"
      @close="licensed.cancel"
    />
  </div>
</template>
