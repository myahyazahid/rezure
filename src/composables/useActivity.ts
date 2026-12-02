/**
 * Keeps the window in step with changes it didn't make: a service the
 * supervisor brought back after a crash, the vhosts and services startup
 * touched, and (v3.9) whatever an AI app does over MCP. TahapFND-13 in
 * `docs/v3/rezure-app-v3.8-phases-tasks.md`.
 *
 * Listens to `activity://new` and refetches the stores that show each
 * entry's domain. Which entries count, and how bursts are merged, is in
 * `activitySync.ts`. Call once, from `App.vue`: every store it refetches
 * lives as long as the window, so the listeners do too.
 *
 * `ops://held` comes through here as well: the backend sends it when someone
 * other than the user takes or releases a service's lock, and the Services
 * page row says "being restarted by the supervisor" in the meantime (the
 * activity stream only records an action once it's done). It updates the
 * row in place, without a refetch (`opsHeld.ts`, TahapMCP-14).
 */
import { onScopeDispose } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { useServicesStore } from '@/stores/services'
import { usePhpStore } from '@/stores/php'
import { useNodeStore } from '@/stores/node'
import { usePostgresStore } from '@/stores/postgres'
import { useComposerStore } from '@/stores/composer'
import { useProjectsStore } from '@/stores/projects'
import { useDevServersStore } from '@/stores/devServers'
import { useDbProfilesStore } from '@/stores/dbProfiles'
import { useDbConnectionsStore } from '@/stores/dbConnections'
import { useDatabasesStore } from '@/stores/databases'
import { useSettingsStore } from '@/stores/settings'
import { useAppearanceStore } from '@/stores/appearance'
import { useDecorationsStore } from '@/stores/decorations'
import { useMcpStore } from '@/stores/mcp'
import { createRefetchScheduler, type Refetchers } from '@/composables/activitySync'
import type { ActivityEntry } from '@/types/activity'
import type { OpsHeld } from '@/types/service'

// Keep in sync with `NEW_EVENT` in src-tauri/src/services/activity.rs
const ACTIVITY_EVENT = 'activity://new'
// Keep in sync with `HELD_EVENT` in src-tauri/src/services/ops_lock.rs
const HELD_EVENT = 'ops://held'

export function useActivity() {
  const services = useServicesStore()
  const php = usePhpStore()
  const node = useNodeStore()
  const postgres = usePostgresStore()
  const composer = useComposerStore()
  const projects = useProjectsStore()
  const devServers = useDevServersStore()
  const dbProfiles = useDbProfilesStore()
  const dbConnections = useDbConnectionsStore()
  const databases = useDatabasesStore()
  const settings = useSettingsStore()
  const appearance = useAppearanceStore()
  const decorations = useDecorationsStore()
  const mcp = useMcpStore()

  // One function per refetch, made once: the scheduler runs each at most
  // once per burst by identity, so a domain sharing one with another (the
  // services list after a LocalDB change, the databases list after a
  // profile switch) doesn't fetch it twice.
  const servicesList = () => services.fetchAll()
  // The lists below are only re-read once something has shown them: the
  // Manage services dialog, the dev servers dialog and the Settings page
  // each load their own when opened.
  const managedServices = () => (services.managed.length ? services.fetchManaged() : undefined)
  const devServerRows = () => (devServers.rows.length ? devServers.fetchRows() : undefined)
  const settingsPage = () => (settings.loaded ? settings.fetchAll() : undefined)
  const mcpLevel = () => (mcp.loaded ? mcp.fetchStatus() : undefined)
  // Switching versions re-points the global `php`/`node`/`composer` links.
  const pathStatus = () => php.refreshPathStatusIfOn()
  // `list_projects` also re-reads the services, for the pooled PHP ones.
  const projectList = () => projects.fetchAll()
  const databaseList = () => databases.fetchAll()

  const refetchers: Refetchers = {
    services: [servicesList, managedServices],
    localDb: [servicesList],
    php: [() => php.fetchAll(), pathStatus],
    node: [() => node.fetchVersions(), pathStatus],
    postgres: [() => postgres.fetchVersions()],
    composer: [() => composer.fetchStatus(), () => composer.fetchVersions(), pathStatus],
    projects: [projectList],
    hosts: [projectList],
    share: [() => projects.restoreShareStatus()],
    devServers: [() => devServers.fetchStatuses(), devServerRows],
    dbProfiles: [() => dbProfiles.fetchAll(), databaseList],
    connections: [() => dbConnections.fetchAll(), databaseList],
    databases: [databaseList],
    settings: [settingsPage, () => appearance.load(), () => decorations.load(), mcpLevel],
  }

  const scheduler = createRefetchScheduler(refetchers)

  const unlisten: Promise<UnlistenFn | null>[] = [
    listen<ActivityEntry>(ACTIVITY_EVENT, (event) => scheduler.receive(event.payload)),
    listen<OpsHeld>(HELD_EVENT, (event) => services.applyHeldEvent(event.payload)),
  ].map((listening) => listening.catch(() => null)) // not running inside Tauri

  onScopeDispose(() => {
    scheduler.dispose()
    for (const listening of unlisten) listening.then((stop) => stop?.())
  })
}
