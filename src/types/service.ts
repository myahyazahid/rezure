import type { Actor } from './activity'

export type ServiceStatus = 'running' | 'stopped' | 'starting' | 'stopping'

export interface ServiceInfo {
  id: string
  name: string
  category: string
  status: ServiceStatus
  version: string
  /** The port the service binds — for one with several workers, the first
   *  of them; worker `n` binds `port + n`. */
  port: number
  /** Current CPU usage; null while the service is stopped. */
  cpuPercent: number | null
  /** Recent CPU samples driving the sparkline; empty while stopped. */
  cpuHistory: number[]
  /** Set for a service that runs as several identical processes (PHP —
   *  see `services::php_pool`), null for a single-process one. */
  workers: WorkerCount | null
  /** Every port the service binds while running — each worker's, plus a
   *  web UI's. A "port in use" failure can be on any of them. */
  ports: number[]
  /** Whether the service's binary is on disk. One that isn't can't start. */
  installed: boolean
  /** The binary package that installs this service from its own card, or
   *  null where installing is chosen elsewhere (PHP, database versions). */
  installId: string | null
  /** A web UI to open in the browser while the service runs (Mailpit). */
  webUrl: string | null
  /** How to reach a service with no TCP port — SQL Server LocalDB's named
   *  pipe, `(localdb)\Rezure`. Shown in place of the port. */
  endpoint: string | null
  /** Who is starting, stopping or restarting it right now, if anyone. Only
   *  on rows from `list_services`; an action's own result leaves it out. */
  busy?: ServiceBusy | null
}

/** Who holds a service's lock — mirrors `services::ops_lock::Holder`. */
export interface ServiceBusy {
  /** What's being done, as a short verb: `start`, `restart`. */
  operation: string
  actor: Actor
  /** When it began, in milliseconds since the Unix epoch. */
  since: number
  /** The same in words: "being restarted by the supervisor (…)". */
  description: string
}

/** The payload of `ops://held` — mirrors `services::ops_lock::Held`. Sent
 *  when someone other than the user takes a key (with its holder) and when
 *  they release it (`holder: null`). */
export interface OpsHeld {
  /** The key: `service:mysql`, `localdb`, … */
  key: string
  holder: ServiceBusy | null
}

/** One row of the Manage services list — mirrors
 *  `services::service_visibility::ManagedService`. */
export interface ManagedService {
  id: string
  name: string
  category: string
  /** On the Services page. */
  shown: boolean
  installed: boolean
  /** Running, or for PHP any pooled version is. Removing it stops it. */
  running: boolean
  /** Project sites stop loading without it (Nginx, PHP). */
  servesSites: boolean
}

/** How many of a multi-process service's workers are up. */
export interface WorkerCount {
  running: number
  total: number
}

/** Who is listening on a port a service wants. */
export interface PortHolder {
  port: number
  pid: number
  name: string
  path: string | null
  /** `rezure` is a leftover of Rezure's own from a previous run — safe to
   *  reclaim. `service` is a Windows service, stopped through a UAC prompt.
   *  `system` can't be stopped at all. */
  kind: 'rezure' | 'foreign' | 'service' | 'system'
  /** The Windows service behind it; set exactly when `kind` is `service`. */
  service: WindowsService | null
  /** A ready-to-show sentence naming the holder. */
  description: string
}

/** A Windows service holding a port — mirrors
 *  `services::windows_services::WindowsService`. */
export interface WindowsService {
  /** The key name `Stop-Service` takes. */
  name: string
  /** What `services.msc` lists it as. */
  displayName: string
  /** Start type Automatic — stopping it only lasts until the next boot. */
  startsWithWindows: boolean
}

/** Whether the disk under SQL Server LocalDB is one SQL Server can run on —
 *  mirrors `services::localdb_health::SectorVerdict`. */
export type LocalDbSectorVerdict =
  'supported' | 'needsFix' | 'restartPending' | 'fixIneffective' | 'unknown'

/** Mirrors `services::localdb_health::LocalDbHealth`. */
export interface LocalDbHealth {
  verdict: LocalDbSectorVerdict
  /** The physical sector size Windows reports, in bytes; null when unread. */
  sectorBytes: number | null
  /** Microsoft's NVMe registry workaround is set. */
  fixApplied: boolean
}
