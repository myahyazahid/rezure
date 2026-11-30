<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useProjectsStore } from '@/stores/projects'
import { useDevServersStore } from '@/stores/devServers'
import { useSettingsStore } from '@/stores/settings'
import { servedFolderLabel } from '@/composables/servedFolder'
import { useResizableColumns } from '@/composables/useResizableColumns'
import SearchInput from '@/components/common/SearchInput.vue'
import ColumnResizeHandle from '@/components/common/ColumnResizeHandle.vue'
import BasePill from '@/components/common/BasePill.vue'
import ProjectActionButtons from '@/components/projects/ProjectActionButtons.vue'
import NewProjectModal from '@/components/projects/NewProjectModal.vue'
import LinkProjectModal from '@/components/projects/LinkProjectModal.vue'
import ProjectDoctorModal from '@/components/projects/ProjectDoctorModal.vue'
import ProjectShareModal from '@/components/projects/ProjectShareModal.vue'
import ProjectPhpVersionModal from '@/components/projects/ProjectPhpVersionModal.vue'
import ProjectStackIcon from '@/components/projects/ProjectStackIcon.vue'
import ProjectStackModal from '@/components/projects/ProjectStackModal.vue'
import ProjectNodeVersionModal from '@/components/projects/ProjectNodeVersionModal.vue'
import ProjectFrameworkModal from '@/components/projects/ProjectFrameworkModal.vue'
import DevServersModal from '@/components/projects/DevServersModal.vue'
import DevServerFailureCard from '@/components/projects/DevServerFailureCard.vue'
import DeleteProjectModal from '@/components/projects/DeleteProjectModal.vue'
import BusyOverlay from '@/components/common/BusyOverlay.vue'
import type { ProjectInfo } from '@/types/project'
import ModalCloseButton from '@/components/common/ModalCloseButton.vue'

const store = useProjectsStore()
const devServers = useDevServersStore()
const settings = useSettingsStore()

/** The dev server whose start just failed an Open, when its row says why. */
const failedDevServer = computed(() =>
  store.openErrorFor
    ? (devServers.rows.find((row) => row.projectId === store.openErrorFor) ?? null)
    : null,
)

// For the framework pickers, and for the problems banner below: a mistake in
// the user's own frameworks.json should be visible without opening a picker.
// The dev servers' status is polled while the page is open, so one that
// exits on its own doesn't keep its green dot. The editor list gives each
// row's "Open in editor" button the chosen editor's name and icon.
onMounted(() => {
  store.fetchFrameworks()
  devServers.startPolling()
  if (!settings.loaded) settings.fetchAll()
  settings.fetchEditors()
})
onUnmounted(() => devServers.stopPolling())

/** Whether this project runs as a dev server Rezure can start. */
function isDevServer(project: ProjectInfo) {
  return project.serve === 'proxy' && !project.missing && !project.domainInvalid
}

/** The framework badge's text: a `proxy` project's port goes with it, since
 *  that's where its domain is sent. */
function frameworkBadge(project: ProjectInfo) {
  return project.serve === 'proxy' && project.devPort
    ? `${project.stack} · :${project.devPort}`
    : project.stack
}

function frameworkTitle(project: ProjectInfo) {
  if (project.missing) return "The folder isn't there, so its framework can't be checked"
  const served =
    project.serve === 'proxy'
      ? `served through its dev server${project.devPort ? ` on port ${project.devPort}` : ''}`
      : `served from ${servedFolderLabel(project.path, project.docroot)}`
  return project.frameworkOverridden
    ? `Set manually (detected: ${store.frameworkLabel(project.detectedFramework)}), ${served} - click to change`
    : `Detected from the project's files, ${served} - click to change`
}

/**
 * The three slow paths on this page, most disruptive first.
 *
 * Scaffolding is by far the longest — Composer resolves and downloads a whole
 * dependency tree over the network — so it leads. The hosts sync is last
 * because Windows puts its own consent dialog on top anyway; the overlay is
 * there for the stretch before and after that prompt.
 */
const busy = computed(() => {
  if (store.creating) {
    return {
      label: 'Creating project…',
      detail: 'Composer is downloading dependencies - this can take a few minutes.',
    }
  }
  if (store.linking) {
    return { label: 'Adding project…', detail: 'Writing its vhost and reloading nginx.' }
  }
  if (store.settingFramework || store.reloadingFrameworks) {
    return { label: 'Applying framework…', detail: 'Rewriting vhosts and reloading nginx.' }
  }
  if (store.syncingHosts) {
    return {
      label: 'Waiting for admin approval…',
      detail: 'Windows is asking permission to edit the hosts file.',
    }
  }
  return null
})

const search = ref('')
const viewMode = ref<'grid' | 'list'>('list')
const showNewProjectModal = ref(false)
const showLinkProjectModal = ref(false)
/** Unlink asks first — it's a list the user curated, and an accidental
 *  click would otherwise silently drop an entry. */
const confirmingUnlink = ref<string | null>(null)
/** The www project the Delete dialog is open for. */
const deletingProject = ref<ProjectInfo | null>(null)

/** The "not in your hosts file" nudge. Dismissing it hides it for exactly
 *  the projects it named: another one turning up brings it back. */
const unresolvedCount = computed(() => store.unresolvedProjects.length)
const unresolvedKey = computed(() =>
  store.unresolvedProjects
    .map((p) => p.id)
    .sort()
    .join('|'),
)
const dismissedHostsKey = ref<string | null>(null)
const showHostsNudge = computed(
  () => unresolvedCount.value > 0 && unresolvedKey.value !== dismissedHostsKey.value,
)
/** Up to three domains, then a count — enough to recognise the project. */
const unresolvedPreview = computed(() => {
  const domains = store.unresolvedProjects.map((p) => p.domain)
  const shown = domains.slice(0, 3).join(', ')
  return domains.length > 3 ? `${shown} +${domains.length - 3} more` : shown
})

async function unlink(id: string) {
  confirmingUnlink.value = null
  await store.unlinkProject(id)
}

const filteredProjects = computed(() => {
  const query = search.value.trim().toLowerCase()
  if (!query) return store.projects
  return store.projects.filter(
    (project) =>
      project.name.toLowerCase().includes(query) || project.domain.toLowerCase().includes(query),
  )
})

/** List view columns the user can drag wider or narrower. Actions stays a
 *  fixed width — its buttons have to line up down the list. Until the first
 *  drag the other columns share the window's width, so the list fits it;
 *  after that the widths are the user's, and remembered. */
const {
  resizing: resizingColumn,
  styleFor: columnStyle,
  fitting: columnsFit,
  startResize: startColumnResize,
  reset: resetColumns,
} = useResizableColumns('rezure.projects.column-widths', {
  project: { initial: 240, min: 120 },
  domain: { initial: 144, min: 80 },
  framework: { initial: 128, min: 80 },
})
const RESIZABLE_COLUMNS = [
  { key: 'project', label: 'Project' },
  { key: 'domain', label: 'Domain' },
  { key: 'framework', label: 'Framework' },
] as const

/** The headings sit outside the rows' scroller so they stay put vertically;
 *  sideways they follow it. */
const listHeader = ref<HTMLElement | null>(null)
function syncHeaderScroll(event: Event) {
  if (listHeader.value) listHeader.value.scrollLeft = (event.target as HTMLElement).scrollLeft
}

/** For the list's totals row: the projects shown, not every one there is. */
const shownLinked = computed(
  () => filteredProjects.value.filter((project) => project.kind === 'linked').length,
)
/** The store decides what counts as unresolved; this only narrows it to the
 *  projects shown. */
const shownUnresolved = computed(() => {
  const unresolved = new Set(store.unresolvedProjects.map((project) => project.id))
  return filteredProjects.value.filter((project) => unresolved.has(project.id)).length
})

const TOGGLE_BUTTON_CLASS =
  'flex items-center gap-1.5 rounded-full px-3.5 py-1.5 text-sm font-semibold transition'

function toggleClass(mode: 'grid' | 'list') {
  return viewMode.value === mode
    ? 'glass-selected text-neutral-900 dark:text-neutral-50'
    : 'border border-transparent text-neutral-500 hover:text-neutral-800 dark:text-neutral-400 dark:hover:text-neutral-100'
}

/** An unresolved domain is shown muted rather than in the usual accent colour — the
 *  link colour is a promise that clicking it reaches the site, and until
 *  the hosts file has the entry, it doesn't. */
function domainClass(hasHostsEntry: boolean) {
  return hasHostsEntry
    ? 'text-accent-600 dark:text-accent-400'
    : 'text-neutral-400 dark:text-neutral-500'
}

function domainTitle(hasHostsEntry: boolean) {
  return hasHostsEntry
    ? 'Resolves in the browser'
    : "Not in the hosts file yet - it won't resolve until you sync"
}

/** `lastOpenedAt` is unix seconds from the backend; `null` until a project
 *  has been opened (site, folder, or terminal) at least once. */
function lastOpenedLabel(project: { lastOpenedAt: number | null; openCount: number }) {
  if (project.lastOpenedAt === null) return 'Not opened yet'
  const diffMs = Date.now() - project.lastOpenedAt * 1000
  const days = Math.floor(diffMs / 86_400_000)
  const when = days <= 0 ? 'today' : days === 1 ? '1 day ago' : `${days} days ago`
  return `Opened ${project.openCount}× · last ${when}`
}
</script>

<template>
  <!-- Fills the main area exactly and scrolls the list inside itself, rather
       than growing and letting the whole page scroll. With enough projects
       the header, search and view toggle would otherwise scroll off the top
       just when they're most needed. -->
  <section class="flex h-full flex-col">
    <div class="flex flex-wrap items-start justify-between gap-x-4 gap-y-3">
      <div>
        <h1 class="text-[28px] leading-tight font-bold tracking-tight">Projects</h1>
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <!-- Next to Sync hosts file: both are about getting a project's
             domain to answer. The count is how many are running now. -->
        <button
          type="button"
          class="glass-btn flex items-center gap-2 rounded-full px-4 py-2 text-sm font-semibold text-neutral-700 transition dark:text-neutral-200"
          title="Ports and dev servers of JavaScript and Node projects"
          @click="devServers.openModal()"
        >
          <svg
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            class="h-4 w-4"
          >
            <rect x="3" y="4" width="18" height="7" rx="2" />
            <rect x="3" y="13" width="18" height="7" rx="2" />
            <path stroke-linecap="round" d="M7 7.5h.01M7 16.5h.01M11 7.5h6M11 16.5h6" />
          </svg>
          Dev servers
          <span
            v-if="devServers.runningCount > 0"
            class="rounded-full bg-emerald-500/15 px-1.5 text-xs font-semibold text-emerald-700 dark:text-emerald-300"
            >{{ devServers.runningCount }}</span
          >
        </button>

        <!-- The button and, while some domain is missing from the hosts
             file, a speech bubble pointing at it. A muted domain in a row is
             easy to miss, and "why won't my site open" is then the question,
             so the fix is pointed at rather than described somewhere else. -->
        <div class="relative">
          <span
            v-if="showHostsNudge"
            class="hosts-ring pointer-events-none absolute -inset-1 rounded-full border-2 border-accent-400"
            aria-hidden="true"
          ></span>
          <button
            type="button"
            class="glass-btn relative flex items-center gap-2 rounded-full px-4 py-2 text-sm font-semibold transition disabled:opacity-50"
            :class="
              showHostsNudge
                ? 'text-accent-700 dark:text-accent-300'
                : 'text-neutral-700 dark:text-neutral-200'
            "
            :disabled="store.syncingHosts || store.unresolvedProjects.length === 0"
            :title="
              store.unresolvedProjects.length === 0
                ? 'Every domain already resolves'
                : 'Add project domains to the hosts file (needs admin approval)'
            "
            @click="store.syncHosts"
          >
            <svg
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              class="h-4 w-4"
              :class="store.syncingHosts ? 'animate-spin' : ''"
            >
              <path
                stroke-linecap="round"
                stroke-linejoin="round"
                d="M4 4v5h.582m15.356 2A8.001 8.001 0 004.582 9m0 0H9m11 11v-5h-.581m0 0a8.003 8.003 0 01-15.357-2m15.357 2H15"
              />
            </svg>
            {{ store.syncingHosts ? 'Waiting for admin approval…' : 'Sync hosts file' }}
          </button>

          <Transition name="hosts-bubble">
            <div
              v-if="showHostsNudge"
              role="status"
              class="absolute top-full left-1/2 z-30 mt-4 w-80 -translate-x-1/2"
            >
              <div class="hosts-float relative">
                <!-- The tail: a square turned 45°, bordered on the two sides
                     that face the button. Solid like the bubble, so where it
                     overlaps the bubble's edge it reads as one shape. -->
                <span
                  class="absolute -top-2 left-1/2 h-4 w-4 -translate-x-1/2 rotate-45 rounded-tl-[5px] border-t-2 border-l-2 border-accent-300 bg-white dark:border-accent-500/50 dark:bg-neutral-900"
                  aria-hidden="true"
                ></span>
                <div
                  class="rounded-3xl border-2 border-accent-300 bg-white px-4 pt-3.5 pb-3 shadow-[0_18px_40px_-14px] shadow-accent-900/30 dark:border-accent-500/50 dark:bg-neutral-900 dark:shadow-black/60"
                >
                  <div class="flex items-start gap-3">
                    <span
                      class="flex h-9 w-9 shrink-0 items-center justify-center rounded-2xl bg-accent-500/15 text-accent-600 dark:text-accent-400"
                    >
                      <svg
                        viewBox="0 0 24 24"
                        fill="none"
                        stroke="currentColor"
                        stroke-width="2.2"
                        class="h-5 w-5"
                        aria-hidden="true"
                      >
                        <path
                          stroke-linecap="round"
                          stroke-linejoin="round"
                          d="M12 19V5m0 0-6 6m6-6 6 6"
                        />
                      </svg>
                    </span>
                    <div class="min-w-0 flex-1">
                      <p class="text-sm font-bold text-neutral-900 dark:text-neutral-50">
                        Psst!
                        {{
                          unresolvedCount === 1
                            ? 'One site won’t open yet'
                            : `${unresolvedCount} sites won’t open yet`
                        }}
                      </p>
                      <p
                        class="mt-0.5 truncate font-mono text-xs text-accent-600 dark:text-accent-400"
                      >
                        {{ unresolvedPreview }}
                      </p>
                      <p
                        class="mt-1.5 text-xs leading-relaxed text-neutral-600 dark:text-neutral-300"
                      >
                        {{ unresolvedCount === 1 ? 'Its domain isn’t' : 'Their domains aren’t' }}
                        in your hosts file. Hit
                        <strong class="text-neutral-900 dark:text-neutral-50"
                          >Sync hosts file</strong
                        >
                        - Windows asks for admin approval once.
                      </p>
                    </div>
                    <button
                      type="button"
                      class="glass-ghost -mt-1 -mr-1.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-full transition"
                      title="Hide until another project needs syncing"
                      aria-label="Dismiss"
                      @click="dismissedHostsKey = unresolvedKey"
                    >
                      <svg
                        viewBox="0 0 24 24"
                        fill="none"
                        stroke="currentColor"
                        stroke-width="2"
                        class="h-3.5 w-3.5"
                      >
                        <path stroke-linecap="round" d="M18 6 6 18M6 6l12 12" />
                      </svg>
                    </button>
                  </div>
                  <div class="mt-3 flex justify-end gap-2">
                    <button
                      type="button"
                      class="glass-ghost rounded-full px-3 py-1.5 text-xs font-semibold transition"
                      @click="dismissedHostsKey = unresolvedKey"
                    >
                      Later
                    </button>
                    <button
                      type="button"
                      class="flex items-center gap-1.5 rounded-full bg-accent-600 px-3.5 py-1.5 text-xs font-semibold text-white shadow-sm transition hover:bg-accent-700 disabled:opacity-60"
                      :disabled="store.syncingHosts"
                      @click="store.syncHosts"
                    >
                      {{ store.syncingHosts ? 'Waiting for approval…' : 'Sync now' }}
                    </button>
                  </div>
                </div>
              </div>
            </div>
          </Transition>
        </div>

        <button
          type="button"
          class="glass-btn flex items-center gap-2 rounded-full px-4 py-2 text-sm font-semibold text-neutral-700 transition dark:text-neutral-200"
          title="Serve a project from a folder outside your www directory"
          @click="showLinkProjectModal = true"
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
              d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"
            />
          </svg>
          Add folder
        </button>

        <button
          type="button"
          class="glass-accent flex items-center gap-2 rounded-full px-4 py-2 text-sm font-semibold transition"
          @click="showNewProjectModal = true"
        >
          <svg
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2.5"
            class="h-4 w-4"
          >
            <path stroke-linecap="round" d="M12 5v14M5 12h14" />
          </svg>
          New project
        </button>
      </div>
    </div>

    <p v-if="store.hostsError" class="mt-3 text-sm text-red-600 dark:text-red-400">
      {{ store.hostsError }}
    </p>
    <!-- A dev server that didn't come up gets its cause, the fix as a
         button and its output, instead of one long line of red text. -->
    <DevServerFailureCard
      v-if="failedDevServer?.lastFailure"
      class="mt-3"
      :row="failedDevServer"
      :failure="failedDevServer.lastFailure"
      retry-label="open"
      @retry="store.openSite(failedDevServer.projectId)"
      @dismiss="store.dismissOpenError()"
      @open-dev-servers="devServers.openModal(failedDevServer.projectId)"
    />
    <p v-else-if="store.openError" class="mt-3 text-sm text-red-600 dark:text-red-400">
      {{ store.openError }}
      <!-- The dialog has the fix (stop the copy running elsewhere, Install)
           and the dev server's full output, opened on this project. -->
      <button
        v-if="store.openErrorFor"
        type="button"
        class="ml-1 font-semibold underline underline-offset-2"
        @click="devServers.openModal(store.openErrorFor)"
      >
        Fix in Dev servers
      </button>
    </p>

    <!-- Skipped definitions in the user's own frameworks.json, or projects
         set to a framework that no longer exists. Nothing is broken by
         these — the projects fall back to detection — but the user meant
         something that isn't happening. -->
    <div
      v-if="store.frameworkCatalog.problems.length > 0"
      class="mt-3 flex items-start justify-between gap-3 rounded-xl bg-amber-100/50 px-3.5 py-2.5 text-sm text-amber-900 dark:bg-amber-500/10 dark:text-amber-200"
    >
      <div class="min-w-0">
        <p class="font-semibold">Some framework settings aren't being used</p>
        <ul class="mt-1 list-disc space-y-0.5 pl-5 text-xs">
          <li v-for="problem in store.frameworkCatalog.problems" :key="problem">{{ problem }}</li>
        </ul>
      </div>
      <button
        type="button"
        class="glass-btn shrink-0 rounded-full px-3 py-1 text-xs font-semibold transition disabled:opacity-50"
        :disabled="store.reloadingFrameworks"
        title="Re-read etc\frameworks.json after fixing it"
        @click="store.reloadFrameworks()"
      >
        {{ store.reloadingFrameworks ? 'Reloading…' : 'Reload' }}
      </button>
    </div>

    <NewProjectModal v-if="showNewProjectModal" @close="showNewProjectModal = false" />
    <LinkProjectModal v-if="showLinkProjectModal" @close="showLinkProjectModal = false" />

    <!-- Rendered once, outside both the card grid and the list: the result
         is about one project at a time, and the store already says which. -->
    <ProjectDoctorModal />
    <ProjectShareModal />
    <ProjectPhpVersionModal />
    <ProjectStackModal />
    <ProjectNodeVersionModal />
    <ProjectFrameworkModal />
    <DevServersModal v-if="devServers.modalOpen" />
    <DeleteProjectModal
      v-if="deletingProject"
      :project="deletingProject"
      @close="deletingProject = null"
    />

    <BusyOverlay :show="busy !== null" :label="busy?.label ?? ''" :detail="busy?.detail ?? ''" />

    <!-- Says plainly that nothing is deleted. "Remove" next to a folder path
         reads as destructive unless the opposite is stated. -->
    <div
      v-if="confirmingUnlink"
      class="glass-scrim fixed inset-0 z-50 flex items-center justify-center p-4"
    >
      <div class="glass-strong relative w-full max-w-md rounded-2xl p-6">
        <ModalCloseButton @click="confirmingUnlink = null" />
        <h2 class="pr-8 text-lg font-bold text-neutral-900 dark:text-neutral-100">
          Remove this project from Rezure?
        </h2>
        <p class="mt-2 text-sm text-neutral-500">
          Rezure stops serving it and drops its virtual host.
          <strong class="text-neutral-700 dark:text-neutral-200">
            The folder and everything in it stays exactly where it is
          </strong>
          - you can add it again any time.
        </p>
        <div class="mt-6 flex justify-end gap-2">
          <button
            type="button"
            class="rounded-full px-4 py-2 text-sm font-semibold text-neutral-600 dark:text-neutral-300"
            @click="confirmingUnlink = null"
          >
            Cancel
          </button>
          <button
            type="button"
            class="glass-accent rounded-full px-4 py-2 text-sm font-semibold text-red-600 transition dark:text-red-400"
            @click="unlink(confirmingUnlink)"
          >
            Remove
          </button>
        </div>
      </div>
    </div>

    <p v-if="store.linkError" class="mt-3 text-sm text-red-600 dark:text-red-400">
      {{ store.linkError }}
    </p>

    <div class="mt-5 flex shrink-0 flex-wrap items-center gap-3">
      <SearchInput
        v-model="search"
        placeholder="Search projects or domains"
        class="min-w-0 flex-1"
      />

      <div class="glass flex shrink-0 items-center gap-0.5 rounded-full p-1">
        <button
          type="button"
          :class="[TOGGLE_BUTTON_CLASS, toggleClass('list')]"
          @click="viewMode = 'list'"
        >
          <svg
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            class="h-3.5 w-3.5"
          >
            <path stroke-linecap="round" d="M4 6h16M4 12h16M4 18h16" />
          </svg>
          List
        </button>
        <button
          type="button"
          :class="[TOGGLE_BUTTON_CLASS, toggleClass('grid')]"
          @click="viewMode = 'grid'"
        >
          <svg
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            class="h-3.5 w-3.5"
          >
            <rect x="3.5" y="3.5" width="7" height="7" rx="1.5" />
            <rect x="13.5" y="3.5" width="7" height="7" rx="1.5" />
            <rect x="3.5" y="13.5" width="7" height="7" rx="1.5" />
            <rect x="13.5" y="13.5" width="7" height="7" rx="1.5" />
          </svg>
          Grid
        </button>
      </div>
    </div>

    <div
      v-if="filteredProjects.length === 0"
      class="mt-8 shrink-0 text-center text-sm text-neutral-500"
    >
      <template v-if="store.projects.length === 0">
        No projects yet - create one, or drop a folder into your www directory.
      </template>
      <template v-else>No projects match "{{ search }}".</template>
    </div>

    <div
      v-else-if="viewMode === 'grid'"
      class="mt-5 grid min-h-0 flex-1 grid-cols-1 content-start gap-3 overflow-y-auto pr-1 sm:grid-cols-2 xl:grid-cols-3"
    >
      <div
        v-for="project in filteredProjects"
        :key="project.id"
        class="glass glass-hover rounded-2xl p-4 transition"
      >
        <div class="flex items-start justify-between gap-2">
          <p
            class="flex min-w-0 items-center gap-2 truncate font-semibold text-neutral-900 dark:text-neutral-100"
          >
            <span class="truncate">{{ project.name }}</span>
            <span
              v-if="project.kind === 'linked'"
              class="glass-inset shrink-0 rounded-full px-2 py-0.5 text-[10px] font-semibold tracking-wide text-neutral-500 uppercase dark:text-neutral-400"
              title="Served from a folder outside your www directory"
            >
              Linked
            </span>
            <ProjectStackIcon :project-id="project.id" :stack="project.stackInfo" />
          </p>
          <button
            type="button"
            class="shrink-0 rounded-full transition hover:opacity-80 disabled:cursor-default disabled:hover:opacity-100"
            :disabled="project.missing"
            :title="frameworkTitle(project)"
            @click="store.openFrameworkModal(project.id)"
          >
            <BasePill>
              {{ frameworkBadge(project) }}
              <span
                v-if="project.frameworkOverridden"
                class="ml-1.5 h-1.5 w-1.5 rounded-full bg-accent-500"
                aria-label="set manually"
              ></span>
            </BasePill>
          </button>
        </div>
        <p class="mt-1 truncate font-mono text-xs text-neutral-500">{{ project.path }}</p>
        <p
          v-if="project.missing"
          class="mt-0.5 truncate text-xs text-amber-600 dark:text-amber-400"
        >
          Folder not found - it may have moved, or be on a drive that isn't connected.
        </p>
        <p
          v-else-if="project.domainInvalid"
          class="mt-0.5 truncate text-xs text-amber-600 dark:text-amber-400"
          title="Rename the folder using letters, digits and hyphens only"
        >
          Not served - rename the folder using letters, digits and hyphens only.
        </p>
        <p v-else-if="lastOpenedLabel(project)" class="mt-0.5 truncate text-xs text-neutral-400">
          {{ lastOpenedLabel(project) }}
        </p>

        <div
          class="glass-divider mt-3 flex flex-wrap items-center justify-between gap-2 border-t pt-3"
        >
          <span
            class="min-w-0 truncate rounded-full px-3 py-1.5 font-mono text-xs"
            :class="
              project.hasHostsEntry
                ? 'glass-selected text-accent-600 dark:text-accent-400'
                : 'glass-inset text-neutral-400 dark:text-neutral-500'
            "
            :title="domainTitle(project.hasHostsEntry)"
          >
            {{ project.domain }}
          </span>
          <ProjectActionButtons
            v-if="!project.missing && !project.domainInvalid"
            :project-id="project.id"
            :domain="project.domain"
            :path="project.path"
            :php-version="project.phpVersion"
            :node-version="project.nodeVersion"
            :dev-server="isDevServer(project)"
          />
          <button
            v-if="project.kind === 'linked'"
            type="button"
            title="Remove from Rezure (the folder is left alone)"
            class="glass-ghost flex h-9 w-9 shrink-0 items-center justify-center rounded-full transition hover:text-red-600 dark:hover:text-red-400"
            @click="confirmingUnlink = project.id"
          >
            <svg
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              class="h-4 w-4"
            >
              <path stroke-linecap="round" d="M18.4 5.6 5.6 18.4M5.6 5.6l12.8 12.8" />
            </svg>
          </button>
          <button
            v-else
            type="button"
            :title="`Delete ${project.name} (the folder goes to the Recycle Bin)`"
            :aria-label="`Delete ${project.name}`"
            class="glass-ghost flex h-9 w-9 shrink-0 items-center justify-center rounded-full transition hover:text-red-600 dark:hover:text-red-400"
            @click="deletingProject = project"
          >
            <svg
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              class="h-4 w-4"
              aria-hidden="true"
            >
              <path
                stroke-linecap="round"
                stroke-linejoin="round"
                d="M4 7h16M10 11v6M14 11v6M5 7l1 12a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2l1-12M9 7V4h6v3"
              />
            </svg>
          </button>
        </div>
      </div>
    </div>

    <div v-else class="glass mt-5 flex min-h-0 flex-1 flex-col overflow-hidden rounded-2xl">
      <!-- Column headings stay put; only the rows below them move. Both
           reserve the scrollbar's gutter, so they are the same width and
           scroll sideways in step. -->
      <div
        ref="listHeader"
        class="glass-divider shrink-0 overflow-hidden border-b bg-white/40 scrollbar-gutter-stable dark:bg-white/4"
      >
        <div
          class="group/cols flex min-w-max items-center gap-3 px-4 py-3 text-[11px] font-semibold tracking-wide text-neutral-400 uppercase"
        >
          <span
            v-for="column in RESIZABLE_COLUMNS"
            :key="column.key"
            class="relative"
            :data-column="column.key"
            :style="columnStyle(column.key)"
          >
            <!-- Truncated on its own: clipping the cell would clip the handle. -->
            <span class="block truncate">{{ column.label }}</span>
            <ColumnResizeHandle
              :active="resizingColumn === column.key"
              @pointerdown="startColumnResize(column.key, $event)"
              @dblclick="resetColumns()"
            />
          </span>
          <span v-if="!columnsFit" class="flex-1"></span>
          <span class="w-88 shrink-0 text-right">Actions</span>
        </div>
      </div>

      <div class="min-h-0 flex-1 overflow-auto scrollbar-gutter-stable" @scroll="syncHeaderScroll">
        <div class="min-w-max">
          <div
            v-for="project in filteredProjects"
            :key="project.id"
            class="glass-divider flex items-center gap-3 border-b px-4 py-3.5 transition last:border-b-0 hover:bg-white/50 dark:hover:bg-white/5"
          >
            <div class="min-w-0" :style="columnStyle('project')">
              <!-- No path line: it's in the tooltip, and Open folder is one
                   click away in the actions. -->
              <p
                class="flex items-center gap-2 font-semibold text-neutral-900 dark:text-neutral-100"
                :title="project.path"
              >
                <span class="truncate">{{ project.name }}</span>
                <!-- Only linked projects carry a badge: a project in www is the
                 norm and doesn't need labelling. -->
                <span
                  v-if="project.kind === 'linked'"
                  class="glass-inset shrink-0 rounded-full px-2 py-0.5 text-[10px] font-semibold tracking-wide text-neutral-500 uppercase dark:text-neutral-400"
                  title="Served from a folder outside your www directory"
                >
                  Linked
                </span>
                <ProjectStackIcon :project-id="project.id" :stack="project.stackInfo" />
              </p>
              <!-- Always two lines, so every row is the same height. Leaving
                   this one out for never-opened projects made the list ragged,
                   and rows changed height the first time you opened one. -->
              <p v-if="project.missing" class="truncate text-xs text-amber-600 dark:text-amber-400">
                Folder not found - it may have moved, or be on a drive that isn't connected.
              </p>
              <p
                v-else-if="project.domainInvalid"
                class="truncate text-xs text-amber-600 dark:text-amber-400"
                title="Rename the folder using letters, digits and hyphens only"
              >
                Not served - rename the folder using letters, digits and hyphens only.
              </p>
              <p v-else class="truncate text-xs text-neutral-400">
                {{ lastOpenedLabel(project) }}
              </p>
            </div>
            <span
              class="truncate font-mono text-xs"
              :style="columnStyle('domain')"
              :class="domainClass(project.hasHostsEntry)"
              :title="domainTitle(project.hasHostsEntry)"
            >
              {{ project.domain }}
            </span>
            <span :style="columnStyle('framework')">
              <!-- The badge is the way in to correcting it: detection reads
                 marker files, and a project can always fool it. -->
              <button
                type="button"
                class="max-w-full rounded-full transition hover:opacity-80 disabled:cursor-default disabled:hover:opacity-100"
                :disabled="project.missing"
                :title="frameworkTitle(project)"
                @click="store.openFrameworkModal(project.id)"
              >
                <BasePill class="max-w-full">
                  <span class="truncate">{{ frameworkBadge(project) }}</span>
                  <span
                    v-if="project.frameworkOverridden"
                    class="ml-1.5 h-1.5 w-1.5 shrink-0 rounded-full bg-accent-500"
                    aria-label="set manually"
                  ></span>
                </BasePill>
              </button>
            </span>
            <!-- Every control keeps its column across all rows. The buttons used
               to be dropped rather than hidden, so a row without an unlink
               button pushed Open to the right and the actions never lined up
               down the list. The spacer takes whatever width the columns
               leave, keeping the actions against the right edge. -->
            <span v-if="!columnsFit" class="flex-1"></span>
            <div class="flex w-88 shrink-0 items-center justify-end gap-1">
              <ProjectActionButtons
                :class="project.missing || project.domainInvalid ? 'invisible' : ''"
                :project-id="project.id"
                :domain="project.domain"
                :path="project.path"
                :php-version="project.phpVersion"
                :node-version="project.nodeVersion"
                :dev-server="isDevServer(project)"
              />
              <!-- One slot, two meanings: a linked project is unlinked (X, the
               folder is left alone); a project in www is deleted (trash, the
               folder goes to the Recycle Bin, behind a typed confirmation).
               `h-9 w-9` matches the height of the actions toolbar beside it. -->
              <button
                v-if="project.kind === 'linked'"
                type="button"
                title="Remove from Rezure (the folder is left alone)"
                class="glass-ghost flex h-9 w-9 shrink-0 items-center justify-center rounded-full transition hover:text-red-600 dark:hover:text-red-400"
                @click="confirmingUnlink = project.id"
              >
                <svg
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="2"
                  class="h-4 w-4"
                >
                  <path stroke-linecap="round" d="M18.4 5.6 5.6 18.4M5.6 5.6l12.8 12.8" />
                </svg>
              </button>
              <button
                v-else
                type="button"
                :title="`Delete ${project.name} (the folder goes to the Recycle Bin)`"
                :aria-label="`Delete ${project.name}`"
                class="glass-ghost flex h-9 w-9 shrink-0 items-center justify-center rounded-full transition hover:text-red-600 dark:hover:text-red-400"
                @click="deletingProject = project"
              >
                <svg
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="2"
                  class="h-4 w-4"
                  aria-hidden="true"
                >
                  <path
                    stroke-linecap="round"
                    stroke-linejoin="round"
                    d="M4 7h16M10 11v6M14 11v6M5 7l1 12a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2l1-12M9 7V4h6v3"
                  />
                </svg>
              </button>
            </div>
          </div>
        </div>
      </div>

      <!-- Totals for what's listed, as on the Databases page: the table's
           footer, spelled out in words. Counts that are zero are left out. -->
      <div
        class="glass-divider flex shrink-0 flex-wrap items-center gap-x-2 border-t bg-white/40 px-4 py-2.5 text-xs text-neutral-500 dark:bg-white/4"
      >
        <span>
          <strong class="font-semibold text-neutral-700 dark:text-neutral-200">{{
            filteredProjects.length
          }}</strong>
          <template v-if="search.trim()"> of {{ store.projects.length }}</template>
          {{ store.projects.length === 1 ? 'project' : 'projects' }}
        </span>
        <template v-if="shownLinked > 0">
          <span aria-hidden="true">·</span>
          <span>
            <strong class="font-semibold text-neutral-700 dark:text-neutral-200">{{
              shownLinked
            }}</strong>
            linked
          </span>
        </template>
        <template v-if="shownUnresolved > 0">
          <span aria-hidden="true">·</span>
          <span>
            <strong class="font-semibold text-neutral-700 dark:text-neutral-200">{{
              shownUnresolved
            }}</strong>
            not in the hosts file
          </span>
        </template>
        <template v-if="devServers.runningCount > 0">
          <span aria-hidden="true">·</span>
          <span>
            <strong class="font-semibold text-emerald-700 dark:text-emerald-300">{{
              devServers.runningCount
            }}</strong>
            {{ devServers.runningCount === 1 ? 'dev server' : 'dev servers' }} running
          </span>
        </template>
      </div>
    </div>
  </section>
</template>

<style scoped>
/* The ring around Sync hosts file while the bubble points at it: grows and
   fades, like a ripple, to pull the eye to the button. */
.hosts-ring {
  animation: hosts-ring 1.8s ease-out infinite;
}

@keyframes hosts-ring {
  from {
    opacity: 0.8;
    transform: scale(1);
  }
  to {
    opacity: 0;
    transform: scale(1.18, 1.45);
  }
}

/* The bubble bobs gently, so it reads as something saying hello rather than
   a fixed panel. On an inner element: the outer one carries the entry
   transition, and both would otherwise fight over `transform`. */
.hosts-float {
  animation: hosts-float 2.6s ease-in-out infinite;
}

@keyframes hosts-float {
  0%,
  100% {
    transform: translateY(0);
  }
  50% {
    transform: translateY(-4px);
  }
}

/* Pops out of the button. `transform`, not `translate`: Tailwind's
   -translate-x-1/2 centres the bubble through the `translate` property. */
.hosts-bubble-enter-active {
  transition:
    opacity 0.25s ease,
    transform 0.35s cubic-bezier(0.34, 1.56, 0.64, 1);
}

.hosts-bubble-leave-active {
  transition:
    opacity 0.15s ease,
    transform 0.15s ease;
}

.hosts-bubble-enter-from,
.hosts-bubble-leave-to {
  opacity: 0;
  transform: translateY(-6px) scale(0.92);
}

.hosts-bubble-enter-active,
.hosts-bubble-leave-active {
  transform-origin: top center;
}
</style>
