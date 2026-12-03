import type { LocalDbHealth } from '@/types/service'

export interface PhpVersion {
  id: string
  version: string
  installed: boolean
  active: boolean
  /** False for versions dropped into the user's own bin folder — Rezure
   *  never checksum-verified those. */
  managed: boolean
  /** Folder this version lives in. */
  path: string
}

/** A version php.net currently publishes for Windows. */
export interface PhpRelease {
  version: string
  branch: string
  downloadUrl: string
  sha256: string
  /** Archive size as php.net reports it, e.g. "33.46MB". */
  size: string
  /** YYYY-MM-DD. */
  released: string
  latest: boolean
  installed: boolean
}

/** Result of switching the active version — the switch also reloads the
 *  running PHP service, and says whether that worked. */
export interface PhpSwitchResult {
  versions: PhpVersion[]
  restarted: boolean
  restartError: string | null
}

/** State of the optional "make Rezure's PHP the system `php`" link. */
export interface PhpPathStatus {
  /** The single directory Rezure puts on PATH. */
  linkDir: string
  onPath: boolean
  /** Where the link currently points. */
  target: string | null
  /** Whether the link matches the active version. */
  inSync: boolean
  /** Other PHP installs already on PATH that enabling would override. */
  conflicts: string[]
  /** Where the `composer` link points; null while no Composer is installed. */
  composerTarget: string | null
  /** Where the `node` link points; null while no Node.js is installed. */
  nodeTarget: string | null
}

/** One `ext-*` requirement from a project's composer.json, checked against
 *  the active PHP. */
export interface ExtensionCheck {
  /** The name without the `ext-` prefix, as composer.json spells it. */
  name: string
  loaded: boolean
  /** Only `require-dev` asks for it — a served site doesn't break without it. */
  devOnly: boolean
}

/** What a requirements check found for one project. */
export interface ProjectDiagnosis {
  /** The PHP the answer is about — the active version. */
  phpVersion: string
  /** False when there's no composer.json, so nothing to check. */
  hasComposerJson: boolean
  /** Missing first, then dev-only, then satisfied. */
  extensions: ExtensionCheck[]
  /** The names that actually need acting on. */
  missing: string[]
  /** The project's `.env` mails a local SMTP server — what Mailpit is for.
   *  Null for `log`, a real provider, or no `.env`. */
  mail: MailSetup | null
  /** The project's `.env` says `DB_CONNECTION=sqlsrv`. Null otherwise. */
  sqlServer: SqlServerSetup | null
  /** The project's `.env` says `DB_CONNECTION=pgsql`. Null otherwise. */
  postgres: PostgresSetup | null
  /** The project queues, caches or keeps sessions in Redis on this machine,
   *  or requires Horizon. Null otherwise. */
  redis: RedisSetup | null
}

/** A project's Redis settings, checked against Rezure's own server —
 *  mirrors `services::doctor::RedisSetup`. */
export interface RedisSetup {
  /** What says it uses Redis: `.env` keys set to `redis`, and
   *  `laravel/horizon` when composer.json requires it. */
  usedBy: string[]
  /** `REDIS_HOST` as written, or Laravel's default. */
  host: string
  /** False for `redis`, Laravel Sail's Docker hostname. */
  hostReachable: boolean
  /** `REDIS_PORT`, or Laravel's default 6379. */
  port: number
  portMatches: boolean
  /** `REDIS_CLIENT`, or Laravel's default `phpredis`. */
  client: string
  /** PHP's `redis` extension is loaded (only `phpredis` needs it). */
  extensionLoaded: boolean
  redisInstalled: boolean
  redisRunning: boolean
}

/** A project's PostgreSQL settings, checked against Rezure's own server —
 *  mirrors `services::doctor::PostgresSetup`. */
export interface PostgresSetup {
  /** `DB_HOST` as written, or Laravel's default. */
  host: string
  /** `DB_HOST` is this machine, so Rezure's PostgreSQL is what it reaches. */
  usesLocal: boolean
  /** `DB_PORT`, or Laravel's default 5432. */
  port: number
  /** `DB_USERNAME`, or Laravel's default `root`. */
  username: string
  /** The username is `postgres` or `root`, the roles Rezure's server has. */
  knownRole: boolean
  /** `pdo_pgsql` is loaded in the serving PHP. */
  driverLoaded: boolean
  postgresInstalled: boolean
  postgresRunning: boolean
}

/** A project's SQL Server settings, checked against this machine. */
export interface SqlServerSetup {
  /** `DB_HOST` as written. */
  host: string
  /** `DB_HOST` is Rezure's LocalDB, `(localdb)\Rezure`. */
  usesLocaldb: boolean
  /** LocalDB has no TCP port, but Laravel appends `DB_PORT` (or 1433) unless
   *  it's set to nothing. */
  portConflicts: boolean
  /** Both the config line and the env var turn on trust_server_certificate. */
  trustConfigured: boolean
  /** `pdo_sqlsrv` is loaded in the serving PHP. */
  driverLoaded: boolean
  /** The ODBC driver Windows has registered, if any. */
  odbcDriver: string | null
  /** That driver is 18+, which encrypts by default. */
  encryptsByDefault: boolean
  localdbInstalled: boolean
  localdbRunning: boolean
  /** The LocalDB disk check, when the project uses Rezure's LocalDB and it's
   *  installed. */
  localdbHealth: LocalDbHealth | null
}

/** A project's local-SMTP mail settings, checked against Mailpit. */
export interface MailSetup {
  /** `MAIL_HOST` as written. */
  host: string
  port: number | null
  /** False for `mailpit`, Laravel Sail's Docker hostname. */
  hostReachable: boolean
  /** Whether `MAIL_PORT` is Mailpit's SMTP port. */
  portMatches: boolean
  mailpitInstalled: boolean
  mailpitRunning: boolean
}

/** What an HTTPS request from the active PHP ran into. `untrusted` is the
 *  cURL error 60 case; `unreachable` never got as far as a certificate, so
 *  it says nothing about the bundle. */
export type TlsOutcome = 'verified' | 'untrusted' | 'unreachable' | 'unavailable'

/** The requirements check's HTTPS half — about the PHP, not the project. */
export interface TlsCheck {
  /** Whether Rezure's CA bundle is on disk — the fix, when one is needed. */
  bundleInstalled: boolean
  outcome: TlsOutcome
  /** cURL's own message, for anything but `verified`. */
  detail: string | null
}

/** The CA bundle PHP verifies HTTPS against. */
export interface CaBundleStatus {
  installed: boolean
  path: string
  /** `YYYY-MM-DD` of the Mozilla data inside; null for a bundle that isn't
   *  from curl.se. */
  mozillaDate: string | null
}

/** A PECL extension Rezure can install into a PHP version. */
export interface ExtensionStatus {
  id: string
  name: string
  version: string
  summary: string
  /** Already in this version's ext/ folder. */
  installed: boolean
  /** A verified build exists for this PHP branch. */
  available: boolean
  /** Needs the Microsoft ODBC Driver for SQL Server to connect (sqlsrv,
   *  pdo_sqlsrv). PHP loads the DLL without it; only connecting fails. */
  requiresOdbc: boolean
}

/** One extension the official PHP zip already ships in `ext/`, and whether
 *  it's turned on for one specific PHP version. Distinct from
 *  {@link ExtensionStatus}, which is about PECL extensions the zip doesn't
 *  ship at all. */
export interface BundledExtension {
  id: string
  label: string
  category: string
  description: string
  /** Whether Rezure will write `extension=<id>` for this version right now. */
  enabled: boolean
  /** Whether `enabled` is Rezure's own default rather than a user choice. */
  defaultOn: boolean
  /** Environment-dependent or debug-only — shown with a warning instead of
   *  as an ordinary toggle. */
  debugOnly: boolean
  /** The DLL isn't in this version's ext/ build at all. */
  available: boolean
  /** What turning it on doesn't do, shown in full under the row (`redis`:
   *  only the client, no server). `null` for almost every extension. */
  note: string | null
}

/** What `set_bundled_php_extension` left behind. */
export interface BundledExtensionToggleOutcome {
  /** The version the choice was saved for, as installed. */
  version: string
  extensions: BundledExtension[]
  /** A running PHP serves this version on its old setting until restarted. */
  restartNeeded: boolean
}
